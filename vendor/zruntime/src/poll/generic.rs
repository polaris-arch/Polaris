//! The wait on any unix the other pollers do not serve, and on WASI: `poll(2)` over the sources'
//! descriptors and, on unix, a pipe that breaks the wait.
//!
//! `poll(2)` takes the whole set of descriptors on every call, so this poller keeps the list it is
//! told about and hands it over afresh on each wait.
//!
//! WASI has no pipe to break a wait with, so a `notify` there raises a flag that ends the next wait
//! at once instead. A wait under way is not broken: on a WASI target without threads, there is no
//! other thread to call `notify` while it runs, and the thread that waits looks at its ready tasks,
//! its sources and its timers before every wait. A program built for `wasm32-wasip1-threads` that
//! wakes the runtime's tasks from a thread of its own has each such wake looked at once the wait
//! under way ends, which may be as late as that wait's timeout.

#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(target_os = "wasi")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{io, time::Duration};

use libc::c_int;

#[cfg(target_os = "wasi")]
use super::MAX_TIMEOUT;
#[cfg(unix)]
use super::pipe::Pipe;
use super::{Directions, RawSource, Ready, list::List};
use crate::sys::cvt;

pub(crate) struct Poller {
    #[cfg(unix)]
    wake: Pipe,
    /// Whether a `notify` came since the last wait started.
    #[cfg(target_os = "wasi")]
    woken: AtomicBool,
    list: List,
}

impl Poller {
    /// Whether a change reaches a wait under way: it does not, as each wait copies the list as it
    /// starts.
    pub(crate) const LIVE: bool = false;

    /// Whether a wait reports a source only as it turns ready, or as more comes in: it does not, as
    /// `poll(2)` reports every source that is ready in a direction it is watched in, at every wait.
    pub(crate) const EDGE: bool = false;

    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            wake: Pipe::new()?,
            #[cfg(target_os = "wasi")]
            woken: AtomicBool::new(false),
            list: List::new(),
        })
    }

    /// Breaks a `wait` in progress or the next one; callable from any thread.
    ///
    /// On WASI, only the next one: see the module documentation.
    pub(crate) fn notify(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            self.wake.notify()
        }
        #[cfg(target_os = "wasi")]
        {
            self.woken.store(true, Ordering::Release);

            Ok(())
        }
    }

    /// Takes the source `key` in, watched for nothing yet.
    pub(crate) fn add(&self, _key: usize, _descriptor: RawSource) -> io::Result<()> {
        self.list.add();

        Ok(())
    }

    /// Watches the source `key` for `to` rather than for `from`, from the next wait on.
    pub(crate) fn modify(
        &self,
        key: usize,
        descriptor: RawSource,
        _from: Directions,
        to: Directions,
    ) -> io::Result<()> {
        self.list.modify(key, descriptor, to);

        Ok(())
    }

    /// Has the source `key`, watched for `armed`, looked at afresh: there is nothing to do, as
    /// every wait looks at every source in the list.
    pub(crate) fn recheck(
        &self,
        _key: usize,
        _descriptor: RawSource,
        _armed: Directions,
    ) -> io::Result<()> {
        Ok(())
    }

    /// Lets go of the source `key`, watched for `from`, from the next wait on.
    pub(crate) fn delete(
        &self,
        key: usize,
        _descriptor: RawSource,
        _from: Directions,
    ) -> io::Result<()> {
        self.list.delete(key);

        Ok(())
    }

    /// Waits until a watched source is ready, `notify` is called or `timeout` passes; `None`
    /// waits without limit.
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> io::Result<Vec<Ready>> {
        let watched = self.list.snapshot();
        let mut fds = Vec::with_capacity(watched.len() + 1);
        for &(_key, descriptor, directions) in &watched {
            let mut events = 0;
            if directions.readable {
                events |= libc::POLLIN;
            }
            if directions.writable {
                events |= libc::POLLOUT;
            }
            fds.push(libc::pollfd {
                fd: descriptor,
                events,
                revents: 0,
            });
        }
        // After the sources, so that each of them has the same index here as in `watched`.
        #[cfg(unix)]
        fds.push(libc::pollfd {
            fd: self.wake.read_end().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        #[cfg(target_os = "wasi")]
        let timeout = Some(if self.woken.swap(false, Ordering::AcqRel) {
            Duration::ZERO
        } else {
            // WASI turns away a wait with no limit that watches nothing, which on one thread
            // could never end: preview 1 fails it and preview 2 traps. One bounded instead ends
            // after `MAX_TIMEOUT`, and the reactor's next wait goes on from there.
            timeout.unwrap_or(MAX_TIMEOUT)
        });
        // SAFETY: every descriptor in `fds` is open across the call. On unix, the pipe's read end
        // belongs to `self`, which outlives the call. Each of the others is the one a source lent
        // when it was registered, which the source keeps open for as long as it lives, as `Source`
        // says and as nothing done through a shared reference to it can undo in safe code. The
        // reactor holds the source while it is in the list, and keeps it past its registration,
        // until this wait returns, where the registration goes while this wait runs.
        match unsafe { poll(&mut fds, timeout) } {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(Vec::new()),
            Err(e) => return Err(e),
        }
        #[cfg(unix)]
        if fds[watched.len()].revents & libc::POLLIN != 0 {
            self.wake.drain();
        }

        Ok(watched
            .iter()
            .zip(&fds)
            .filter_map(|(&(key, _, _), fd)| {
                let revents = fd.revents;
                let hung_up = revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0;
                let directions = Directions {
                    readable: revents & libc::POLLIN != 0 || hung_up,
                    writable: revents & libc::POLLOUT != 0 || hung_up,
                };

                (!directions.is_empty()).then_some(Ready {
                    key,
                    directions,
                    dropped: Directions::NONE,
                })
            })
            .collect())
    }
}

/// Waits until a descriptor of `fds` is ready in a direction it is watched in, or `timeout` passes,
/// or without limit where it is `None`, and writes what it found to each: through `ppoll`, which
/// takes the timeout in nanoseconds, on the platforms that have it.
///
/// # Safety
///
/// Every descriptor in `fds` has to be open across the call.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "fuchsia",
    target_os = "haiku",
    target_os = "hurd",
))]
unsafe fn poll(fds: &mut [libc::pollfd], timeout: Option<Duration>) -> io::Result<c_int> {
    use std::{mem, ptr};

    let timeout = match timeout {
        Some(timeout) => {
            // SAFETY: all zeroes are a valid `timespec`: its fields are integers, and padding on
            // some platforms.
            let mut timespec: libc::timespec = unsafe { mem::zeroed() };
            // The reactor bounds every timeout to `MAX_TIMEOUT`, which a `timespec` holds.
            timespec.tv_sec = timeout
                .as_secs()
                .try_into()
                .map_err(|_| io::ErrorKind::InvalidInput)?;
            // Below a billion, which every platform's `long` holds.
            timespec.tv_nsec = timeout.subsec_nanos() as _;

            Some(timespec)
        }
        None => None,
    };
    let nfds = fds
        .len()
        .try_into()
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: the call reads and writes no more entries than `nfds`, the length of `fds`, and
    // reads the timeout, if any, which lives across the call; the caller vouches for the
    // descriptors.
    let found = unsafe {
        libc::ppoll(
            fds.as_mut_ptr(),
            nfds,
            timeout.as_ref().map_or(ptr::null(), ptr::from_ref),
            ptr::null(),
        )
    };

    cvt(found)
}

/// Waits until a descriptor of `fds` is ready in a direction it is watched in, or `timeout` passes,
/// or without limit where it is `None`, and writes what it found to each: through `poll`, which
/// takes the timeout in milliseconds, on the platforms that have no `ppoll`.
///
/// The timeout is rounded up to whole milliseconds, so that a deadline less than a millisecond
/// ahead is waited for rather than turned into a wait of no length at all.
///
/// # Safety
///
/// Every descriptor in `fds` has to be open across the call.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "fuchsia",
    target_os = "haiku",
    target_os = "hurd",
)))]
unsafe fn poll(fds: &mut [libc::pollfd], timeout: Option<Duration>) -> io::Result<c_int> {
    let timeout = match timeout {
        // The reactor bounds every timeout to `MAX_TIMEOUT`, which this holds.
        Some(timeout) => c_int::try_from(timeout.as_nanos().div_ceil(1_000_000))
            .map_err(|_| io::ErrorKind::InvalidInput)?,
        None => -1,
    };
    let nfds = fds
        .len()
        .try_into()
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: the call reads and writes no more entries than `nfds`, the length of `fds`; the
    // caller vouches for the descriptors.
    cvt(unsafe { libc::poll(fds.as_mut_ptr(), nfds, timeout) })
}
