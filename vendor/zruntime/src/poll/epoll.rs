//! The wait on Linux and Android: epoll, which keeps what it watches in the kernel, and a pipe that
//! breaks the wait.
//!
//! The kernel holds every source watched in a direction, in the directions it was last told to
//! watch it in, and sees each change as it is made. A wait hands nothing over and asks only for
//! the sources the kernel found ready, so that it costs what those cost, however many more are
//! watched. The read end of the pipe is watched beside them, under a token of its own.
//!
//! The sources are watched edge-triggered (`EPOLLET`): a wait reports a source as the kernel finds
//! it turn ready in a direction it is watched in, or finds more come in there, and not again while
//! it only stays ready. The kernel looks as the source's own state changes, and also as the source
//! is added or its directions are changed, which is how [`Poller::recheck`] has it look afresh.
//! The pipe and the timer are level-triggered, and reported by every wait until one drains them.
//!
//! A source is added to the epoll instance as it gains its first direction, and deleted from it as
//! it loses its last. epoll reports an error or a hang-up of a descriptor whatever it watches it
//! for, so a source watched for nothing would still end a wait as it hung up if it were in there;
//! and a source nobody ever waits on costs no system call.
//!
//! epoll takes its own timeout in whole milliseconds, rounded up, which would have a timer fire up
//! to a millisecond late. A wait with a timeout sets a timerfd, which takes nanoseconds and which
//! the instance watches as well, and has epoll wait without one.

use std::{
    fs::File,
    io::{self, Read},
    mem::{self, MaybeUninit},
    os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    ptr, slice,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use libc::c_int;

use super::{Directions, RawSource, Ready, pipe::Pipe};
use crate::sys::cvt;

pub(crate) struct Poller {
    /// The epoll instance, which holds what each source is watched for.
    epoll: OwnedFd,
    /// The channel a `notify` writes to, whose read end the instance watches under [`WAKE`].
    wake: Pipe,
    /// The timer a wait with a timeout sets, which the instance watches under [`TIMER`]: a file of
    /// the timer, which a read takes its expirations out of.
    timer: File,
    /// Whether the timer is set and has not been seen to go off: a wait that ended sooner for
    /// something else leaves it so, and the next wait without a timeout disarms it.
    armed: AtomicBool,
}

impl Poller {
    /// Whether a change reaches a wait under way: it does, as epoll keeps what it watches in the
    /// kernel, and a descriptor deleted from it can close at once.
    pub(crate) const LIVE: bool = true;

    /// Whether a wait reports a source only as it turns ready, or as more comes in: it does, as
    /// every source is watched edge-triggered.
    pub(crate) const EDGE: bool = true;

    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: the call takes no pointer.
        let epoll = cvt(unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) })?;
        // SAFETY: the call succeeded, so the descriptor is a new one that nothing else owns.
        let epoll = unsafe { OwnedFd::from_raw_fd(epoll) };
        let wake = Pipe::new()?;
        // Level-triggered, unlike the sources: a wake-up is reported by each wait until one
        // drains it.
        ctl(
            &epoll,
            libc::EPOLL_CTL_ADD,
            wake.read_end(),
            WAKE,
            libc::EPOLLIN,
        )?;
        // On the clock `Instant` reads, as the reactor's deadlines do. Level-triggered as well: a
        // timer that went off is reported until a wait reads it, or a timed wait sets it again.
        let flags = libc::TFD_CLOEXEC | libc::TFD_NONBLOCK;
        // SAFETY: the call takes no pointer.
        let timer = cvt(unsafe { libc::timerfd_create(libc::CLOCK_MONOTONIC, flags) })?;
        // SAFETY: the call succeeded, so the descriptor is a new one that nothing else owns.
        let timer = File::from(unsafe { OwnedFd::from_raw_fd(timer) });
        ctl(
            &epoll,
            libc::EPOLL_CTL_ADD,
            timer.as_fd(),
            TIMER,
            libc::EPOLLIN,
        )?;

        Ok(Self {
            epoll,
            wake,
            timer,
            armed: AtomicBool::new(false),
        })
    }

    /// Breaks a `wait` in progress or the next one; callable from any thread.
    pub(crate) fn notify(&self) -> io::Result<()> {
        self.wake.notify()
    }

    /// Takes the source `key` in, watched for nothing yet.
    ///
    /// epoll is told nothing: a source watched for nothing is not in the instance. The source is
    /// added as it is first watched in a direction, which is where a descriptor epoll cannot watch
    /// at all, such as a regular file, a directory or `/dev/null`, is turned away (`EPERM`).
    pub(crate) fn add(&self, _key: usize, _descriptor: RawSource) -> io::Result<()> {
        Ok(())
    }

    /// Watches the source `key` for `to` rather than for `from`, at once: a wait under way sees
    /// the change.
    ///
    /// A source that gains its first direction is added to the instance, and one that loses its
    /// last is deleted from it. Edge-triggered: a wait reports the source as it turns ready in a
    /// direction of `to`, and as it is found ready in one by the look the kernel takes at it as
    /// it is added or modified.
    pub(crate) fn modify(
        &self,
        key: usize,
        descriptor: RawSource,
        from: Directions,
        to: Directions,
    ) -> io::Result<()> {
        if from == to {
            return Ok(());
        }
        // SAFETY: the descriptor is the one the source `key` lent when it was registered, which
        // the source keeps open for as long as it lives, as `Source` says and as nothing done
        // through a shared reference to it can undo in safe code. The reactor calls this under the
        // lock of its map of sources, with the source in its entry there, which holds the source
        // across the call: the borrow, which lives no longer than this call, is of an open
        // descriptor throughout.
        let fd = unsafe { BorrowedFd::borrow_raw(descriptor) };
        if to.is_empty() {
            return ctl(&self.epoll, libc::EPOLL_CTL_DEL, fd, 0, 0);
        }

        let op = if from.is_empty() {
            libc::EPOLL_CTL_ADD
        } else {
            libc::EPOLL_CTL_MOD
        };

        ctl(&self.epoll, op, fd, key as u64, events(to))
    }

    /// Has the kernel look afresh at the source `key`, watched for `armed`, which it does as the
    /// source is modified, even to what it is watched for already: the next wait reports the
    /// source in each direction of `armed` it is ready in, as though it had just turned ready
    /// there, though an earlier wait reported that already.
    pub(crate) fn recheck(
        &self,
        key: usize,
        descriptor: RawSource,
        armed: Directions,
    ) -> io::Result<()> {
        // A source watched for nothing is not in the instance, and is reported by nothing.
        if armed.is_empty() {
            return Ok(());
        }
        // SAFETY: the descriptor is the one the source `key` lent when it was registered, which
        // the source keeps open for as long as it lives, as `Source` says and as nothing done
        // through a shared reference to it can undo in safe code. The reactor calls this under the
        // lock of its map of sources, with the source in its entry there, which holds the source
        // across the call: the borrow, which lives no longer than this call, is of an open
        // descriptor throughout.
        let fd = unsafe { BorrowedFd::borrow_raw(descriptor) };

        ctl(
            &self.epoll,
            libc::EPOLL_CTL_MOD,
            fd,
            key as u64,
            events(armed),
        )
    }

    /// Lets go of the source `key`, watched for `from`, at once, for a wait under way as well: its
    /// descriptor may close as soon as this returns.
    pub(crate) fn delete(
        &self,
        _key: usize,
        descriptor: RawSource,
        from: Directions,
    ) -> io::Result<()> {
        // A source watched for nothing is not in the instance.
        if from.is_empty() {
            return Ok(());
        }
        // SAFETY: the descriptor is the one the source lent when it was registered, which the
        // source keeps open for as long as it lives, as `Source` says and as nothing done through
        // a shared reference to it can undo in safe code. The reactor calls this under the lock of
        // its map of sources, as the source's registration goes, from the entry it has just taken
        // out of the map and which still holds the source, and lets go of that entry only after
        // this returns: the borrow, which lives no longer than this call, is of an open descriptor
        // throughout.
        let fd = unsafe { BorrowedFd::borrow_raw(descriptor) };

        ctl(&self.epoll, libc::EPOLL_CTL_DEL, fd, 0, 0)
    }

    /// Waits until a watched source is ready, `notify` is called or `timeout` passes; `None`
    /// waits without limit.
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> io::Result<Vec<Ready>> {
        // On the stack, so that a wait allocates nothing for it. A wait that finds more sources
        // ready than it holds leaves the rest to the next, as `EVENTS` says.
        let mut events = [MaybeUninit::<libc::epoll_event>::uninit(); EVENTS];
        // A timeout other than zero is the timer's to keep, which ends the wait on time: epoll's
        // own would round it up to whole milliseconds. A zero one needs no timer, and leaves it as
        // it is. The timer is left set where the wait ends sooner for something else: a later wait
        // with a timeout sets it afresh, and one without disarms it, or it would return once, with
        // nothing due, at a deadline that may have gone with the timer that set it. Only such a
        // wait pays the call, which costs less than the wake-up it saves.
        // In milliseconds, as epoll takes it: zero, or -1 for a wait without limit.
        let timeout = match timeout {
            Some(Duration::ZERO) => 0,
            Some(timeout) => {
                self.set_timer(timeout)?;
                self.armed.store(true, Ordering::Relaxed);

                -1
            }
            None => {
                // A load, then a store only where the timer is armed, rather than a swap: only
                // the driving thread waits, and on the common path, with the timer not armed,
                // this costs a plain load and no atomic read-modify-write.
                if self.armed.load(Ordering::Relaxed) {
                    self.armed.store(false, Ordering::Relaxed);
                    self.set_timer(Duration::ZERO)?;
                }

                -1
            }
        };
        // SAFETY: the call writes no more events than the count it is handed, which is the length
        // of the array that it writes them to.
        let filled = unsafe {
            libc::epoll_wait(
                self.epoll.as_raw_fd(),
                events.as_mut_ptr().cast(),
                EVENTS as c_int,
                timeout,
            )
        };
        let filled = match cvt(filled) {
            // Never negative where the call succeeded.
            Ok(filled) => filled as usize,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        // SAFETY: the call succeeded, and so wrote the first `filled` events of the array.
        let events: &[libc::epoll_event] =
            unsafe { slice::from_raw_parts(events.as_ptr().cast(), filled) };

        let mut ready = Vec::new();
        for event in events {
            // Read out rather than borrowed: `epoll_event` is packed on some platforms, and a field
            // of a packed struct cannot be borrowed.
            let (flags, data) = (event.events, event.u64);
            if data == WAKE {
                self.wake.drain();

                continue;
            }
            if data == TIMER {
                // Read, so that the timer stops being reported; it can only have gone off.
                let _ = (&self.timer).read(&mut [0u8; 8]);
                self.armed.store(false, Ordering::Relaxed);

                continue;
            }
            // epoll reports an error or a hang-up whatever a source is watched for, and either is
            // reported in both directions, as the `poll(2)` poller reports them: whichever a
            // waiter waits in, it retries its operation and reads the outcome off that.
            let hung_up = flags & (libc::EPOLLERR | libc::EPOLLHUP) as u32 != 0;
            let directions = Directions {
                readable: flags & libc::EPOLLIN as u32 != 0 || hung_up,
                writable: flags & libc::EPOLLOUT as u32 != 0 || hung_up,
            };
            if !directions.is_empty() {
                // The key `modify` added the source under, which came from a `usize`.
                let key = data as usize;
                ready.push(Ready {
                    key,
                    directions,
                    dropped: Directions::NONE,
                });
            }
        }

        Ok(ready)
    }

    /// Sets the timer to go off once, `timeout` from now, or disarms it, with whatever it has
    /// counted gone off since, where `timeout` is zero.
    fn set_timer(&self, timeout: Duration) -> io::Result<()> {
        // SAFETY: all zeroes are a valid `itimerspec`: its fields are integers, and padding on
        // some platforms. Zero for its interval has the timer go off once.
        let mut value: libc::itimerspec = unsafe { mem::zeroed() };
        // The reactor bounds every timeout to `MAX_TIMEOUT`, which a `timespec` holds.
        value.it_value.tv_sec = timeout
            .as_secs()
            .try_into()
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        // Below a billion, which every platform's `long` holds.
        value.it_value.tv_nsec = timeout.subsec_nanos() as _;
        // SAFETY: the call reads the setting it is handed, and writes no old one, for which it is
        // handed no room.
        let set =
            unsafe { libc::timerfd_settime(self.timer.as_raw_fd(), 0, &value, ptr::null_mut()) };
        cvt(set)?;

        Ok(())
    }
}

/// Adds `fd` to the instance `epoll`, changes what the instance watches it for, or deletes it from
/// the instance, as `op` says, to be reported under `data` for `events`.
fn ctl(epoll: &OwnedFd, op: c_int, fd: BorrowedFd<'_>, data: u64, events: c_int) -> io::Result<()> {
    let mut event = libc::epoll_event {
        events: events as u32,
        u64: data,
    };
    // SAFETY: the call reads the event that it is handed, which is a valid one, and ignores it
    // for a delete.
    let done = unsafe { libc::epoll_ctl(epoll.as_raw_fd(), op, fd.as_raw_fd(), &raw mut event) };
    cvt(done)?;

    Ok(())
}

/// The token the wake pipe's read end is watched under.
///
/// A source's key is a `usize` counted up from zero that never comes near `usize::MAX`, so no
/// source takes this one or [`TIMER`], however wide a `usize` is.
const WAKE: u64 = u64::MAX;

/// The token the timer is watched under.
const TIMER: u64 = u64::MAX - 1;

/// How many ready sources one wait reports at most.
///
/// Those ready beyond this many are left for the next wait, which reports them: the kernel keeps
/// each source it found ready on a list until a wait takes it off, which a wait with no room left
/// does not.
const EVENTS: usize = 256;

/// What epoll is told to watch a source for, to watch it in `directions`, edge-triggered.
fn events(directions: Directions) -> c_int {
    let mut events = libc::EPOLLET;
    if directions.readable {
        events |= libc::EPOLLIN;
    }
    if directions.writable {
        events |= libc::EPOLLOUT;
    }

    events
}
