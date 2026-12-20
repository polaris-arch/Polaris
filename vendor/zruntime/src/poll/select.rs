//! The wait on Apple's platforms: `select(2)` over the sources' descriptors and a pipe that breaks
//! the wait.
//!
//! Neither `poll(2)` nor kqueue can watch a terminal device there: `poll(2)` reports a descriptor
//! of `/dev/tty` or `/dev/null` as invalid, which a wait would take for ready every time, and
//! kqueue turns one away, while `select(2)` watches it as it does any other. This poller calls the
//! variant of `select(2)` that Darwin has for sets of any length, so `FD_SETSIZE` bounds neither
//! how many descriptors a wait watches nor how high they go.
//!
//! `select(2)` takes the whole set of descriptors on every call, as `poll(2)` does, so this poller
//! keeps the list it is told about and hands it over afresh on each wait.

use std::{io, os::fd::AsRawFd, ptr, time::Duration};

use libc::c_int;

use super::{Directions, RawSource, Ready, list::List, pipe::Pipe};
use crate::sys::cvt;

pub(crate) struct Poller {
    wake: Pipe,
    list: List,
}

impl Poller {
    /// Whether a change reaches a wait under way: it does not, as each wait copies the list as it
    /// starts.
    pub(crate) const LIVE: bool = false;

    /// Whether a wait reports a source only as it turns ready, or as more comes in: it does not, as
    /// `select(2)` reports every source that is ready in a direction it is watched in, at every
    /// wait.
    pub(crate) const EDGE: bool = false;

    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self {
            wake: Pipe::new()?,
            list: List::new(),
        })
    }

    /// Breaks a `wait` in progress or the next one; callable from any thread.
    pub(crate) fn notify(&self) -> io::Result<()> {
        self.wake.notify()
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
    ///
    /// No except set is handed over. What Darwin reports there is out-of-band data, which nothing
    /// here reads, while a descriptor with an error on it, or whose peer hung up, is reported in
    /// the read and write sets, as a read or a write on it then returns at once with the error or
    /// the end.
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> io::Result<Vec<Ready>> {
        let watched = self.list.snapshot();
        let wake = self.wake.read_end().as_raw_fd();
        // `select` looks at the descriptors below `nfds` alone, so it is one past the highest of
        // them.
        let nfds = watched
            .iter()
            .map(|&(_key, descriptor, _directions)| descriptor)
            .fold(wake, RawSource::max)
            + 1;
        let mut readable = Set::new(nfds);
        let mut writable = Set::new(nfds);
        readable.insert(wake);
        for &(_key, descriptor, directions) in &watched {
            if directions.readable {
                readable.insert(descriptor);
            }
            if directions.writable {
                writable.insert(descriptor);
            }
        }
        // The reactor bounds every timeout to `MAX_TIMEOUT`, which a `timeval` holds and `select`
        // takes.
        let timeout = timeout.map(timeval).transpose()?;
        // SAFETY: every descriptor in the two sets is open across the call, which is what `select`
        // asks. The pipe's read end belongs to `self`, which outlives the call. Each of the others
        // is the one a source lent when it was registered, which the source keeps open for as long
        // as it lives, as `Source` says and as nothing done through a shared reference to it can
        // undo in safe code. The reactor holds the source while it is in the list, and keeps it
        // past its registration, until this wait returns, where the registration goes while this
        // wait runs. Each set holds a bit for every descriptor below `nfds`, as `Set::new` makes
        // it, and the kernel reads and writes no more of either than that. The timeout, if any,
        // lives across the call.
        let found = unsafe {
            select(
                nfds,
                readable.as_mut_ptr(),
                writable.as_mut_ptr(),
                ptr::null_mut(),
                timeout.as_ref().map_or(ptr::null(), ptr::from_ref),
            )
        };
        match cvt(found) {
            Ok(_) => {}
            // What the sets hold after an interrupted call is left open, so none of it is read.
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(Vec::new()),
            Err(e) => return Err(e),
        }
        if readable.contains(wake) {
            self.wake.drain();
        }

        Ok(watched
            .iter()
            .filter_map(|&(key, descriptor, _directions)| {
                let directions = Directions {
                    readable: readable.contains(descriptor),
                    writable: writable.contains(descriptor),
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

/// A set of descriptors, as Darwin's `select` takes it: a bit for each descriptor below the `nfds`
/// it is made for, in 32-bit words, as an `fd_set` holds them.
///
/// `select` rewrites each set it is given as the descriptors of that set its answer applies to.
struct Set(Vec<u32>);

impl Set {
    /// An empty set, with room for every descriptor below `nfds`.
    fn new(nfds: RawSource) -> Self {
        // A descriptor is never negative, and nor is one past the highest of them.
        Self(vec![0; (nfds as usize).div_ceil(WORD)])
    }

    /// Adds `descriptor`, which is below the `nfds` the set was made for.
    fn insert(&mut self, descriptor: RawSource) {
        let descriptor = descriptor as usize;
        self.0[descriptor / WORD] |= 1 << (descriptor % WORD);
    }

    /// Whether the set holds `descriptor`, which is below the `nfds` the set was made for.
    fn contains(&self, descriptor: RawSource) -> bool {
        let descriptor = descriptor as usize;

        self.0[descriptor / WORD] & (1 << (descriptor % WORD)) != 0
    }

    /// The set as `select` takes it.
    fn as_mut_ptr(&mut self) -> *mut u32 {
        self.0.as_mut_ptr()
    }
}

/// The bits of a word of a [`Set`].
const WORD: usize = u32::BITS as usize;

/// `timeout` as a `timeval`, which `select` takes it as: in whole microseconds, rounded up, so that
/// a deadline less than a microsecond ahead is waited for rather than turned into a wait of no
/// length at all.
fn timeval(timeout: Duration) -> io::Result<libc::timeval> {
    let micros = timeout.as_nanos().div_ceil(1_000);

    Ok(libc::timeval {
        tv_sec: (micros / 1_000_000)
            .try_into()
            .map_err(|_| io::ErrorKind::InvalidInput)?,
        // Below a million, which every platform's `suseconds_t` holds.
        tv_usec: (micros % 1_000_000) as _,
    })
}

unsafe extern "C" {
    /// Darwin's `select(2)` for sets of any length, which C code asks for with
    /// `_DARWIN_UNLIMITED_SELECT`: the plain one turns away a set that goes past `FD_SETSIZE`. It
    /// is the variant that is no cancellation point of a thread, which nothing here asks for.
    #[link_name = "select$DARWIN_EXTSN$NOCANCEL"]
    fn select(
        nfds: c_int,
        readfds: *mut u32,
        writefds: *mut u32,
        errorfds: *mut u32,
        timeout: *const libc::timeval,
    ) -> c_int;
}
