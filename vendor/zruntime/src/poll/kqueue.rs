//! The wait on the BSDs: kqueue, over the sources' descriptors and a pipe that breaks the wait.
//!
//! The queue keeps what it watches in the kernel and is told of each change as it is made, so a
//! wait hands it nothing and costs what the sources it finds ready cost. It watches each direction
//! of a descriptor as a filter of its own, `EVFILT_READ` and `EVFILT_WRITE`, which a source gains
//! as somebody first waits in that direction and loses once nobody does, or once the kernel drops
//! it, which a wait reports. Both are edge-triggered (`EV_CLEAR`): a wait reports a filter as its
//! direction turns ready, or as more comes in there, and not again while it only stays ready. The
//! queue looks at a filter as the descriptor's state changes, and also as the filter is added,
//! even where it is there already, which is how [`Poller::recheck`] has it look afresh. The read
//! end of a pipe is watched beside them, level-triggered, which no source can lend while the
//! poller owns it, and a `notify` writes to the other end to break the wait.
//!
//! This is not the poller of Apple's platforms, although they have kqueue as well: theirs turns a
//! terminal device away (`EINVAL`), which is why those wait with `select(2)`. A build there with
//! `--cfg zruntime_kqueue` waits on this one all the same, which is how CI runs the tests on it.

use std::{
    io,
    mem::{self, MaybeUninit},
    os::fd::{AsRawFd, OwnedFd},
    ptr, slice,
    time::Duration,
};

use libc::c_int;

use super::{Directions, RawSource, Ready, pipe::Pipe};
use crate::sys::{self, cvt};

pub(crate) struct Poller {
    /// The queue, declared ahead of the pipe so that it closes first: the pipe's read end, which
    /// it watches, stays open for as long as the queue lives.
    queue: OwnedFd,
    /// The pipe a `notify` writes to, whose read end the queue watches.
    wake: Pipe,
}

impl Poller {
    /// Whether a change reaches a wait under way: it does, as the queue keeps what it watches in
    /// the kernel, and a descriptor deleted from it can close at once.
    pub(crate) const LIVE: bool = true;

    /// Whether a wait reports a source only as it turns ready, or as more comes in: it does, as
    /// every filter of a source is added with `EV_CLEAR`.
    pub(crate) const EDGE: bool = true;

    pub(crate) fn new() -> io::Result<Self> {
        let poller = Self {
            queue: sys::kqueue()?,
            wake: Pipe::new()?,
        };
        let read_end = poller.wake.read_end().as_raw_fd();
        // Level-triggered, unlike the sources: a wake-up is reported by each wait until one
        // drains it.
        let mut wake = event(read_end, Filter::Read, WAKE);
        wake.flags = libc::EV_ADD | libc::EV_RECEIPT;
        poller.apply([wake])?;

        Ok(poller)
    }

    /// Breaks a `wait` in progress or the next one; callable from any thread.
    pub(crate) fn notify(&self) -> io::Result<()> {
        self.wake.notify()
    }

    /// Takes the source `key` in, watched for nothing yet.
    ///
    /// The queue is told nothing: it watches each direction of a descriptor as a filter of its
    /// own, which `modify` adds as that direction is first wanted, and a descriptor watched for
    /// nothing is one it has no filter of.
    pub(crate) fn add(&self, _key: usize, _descriptor: RawSource) -> io::Result<()> {
        Ok(())
    }

    /// Watches the source `key` for `to` rather than for `from`, at once, a wait under way
    /// included.
    ///
    /// Each direction gained is a filter added to the queue, reported under `key`, and each one
    /// lost is a filter deleted from it, all in one call. A filter the kernel dropped by itself,
    /// as `wait` reports, may be deleted before the reactor hears of that, on a thread other than
    /// the waiting one: such a delete finds nothing (`ENOENT`), which is not an error.
    ///
    /// A change that fails leaves its direction as it was, and the other change of the call, if
    /// any, stands. The reactor gains no more than one direction a call, so a gain that fails
    /// leaves the source watched in `from`.
    pub(crate) fn modify(
        &self,
        key: usize,
        descriptor: RawSource,
        from: Directions,
        to: Directions,
    ) -> io::Result<()> {
        let read = (from.readable != to.readable)
            .then(|| change(descriptor, Filter::Read, to.readable, key));
        let write = (from.writable != to.writable)
            .then(|| change(descriptor, Filter::Write, to.writable, key));
        match (read, write) {
            (Some(read), Some(write)) => self.apply([read, write]),
            (Some(only), None) | (None, Some(only)) => self.apply([only]),
            (None, None) => Ok(()),
        }
    }

    /// Has the queue look afresh at the source `key`, watched for `armed`, which it does as each
    /// of its filters is added again: the next wait reports the source in each direction of
    /// `armed` it is ready in, as though it had just turned ready there, though an earlier wait
    /// reported that already.
    pub(crate) fn recheck(
        &self,
        key: usize,
        descriptor: RawSource,
        armed: Directions,
    ) -> io::Result<()> {
        let read = armed
            .readable
            .then(|| change(descriptor, Filter::Read, true, key));
        let write = armed
            .writable
            .then(|| change(descriptor, Filter::Write, true, key));
        match (read, write) {
            (Some(read), Some(write)) => self.apply([read, write]),
            (Some(only), None) | (None, Some(only)) => self.apply([only]),
            (None, None) => Ok(()),
        }
    }

    /// Lets go of the source `key`, watched for `from`, at once: the queue drops each filter of
    /// it there and then, so its descriptor can close as soon as this returns.
    pub(crate) fn delete(
        &self,
        key: usize,
        descriptor: RawSource,
        from: Directions,
    ) -> io::Result<()> {
        // A source watched for nothing has no filter in the queue to delete.
        if from.is_empty() {
            return Ok(());
        }

        self.modify(key, descriptor, from, Directions::NONE)
    }

    /// Waits until a watched source is ready, `notify` is called or `timeout` passes; `None`
    /// waits without limit.
    ///
    /// A source found ready in both directions comes back twice, once for each filter. One whose
    /// filter reports the end of its descriptor (`EV_EOF`) comes back as ready like any other:
    /// its reader or writer retries its operation, and sees the end or the error for itself.
    ///
    /// A filter the kernel drops as it reports it comes back as dropped as well, so that the
    /// next wait in its direction adds it again. FreeBSD does that to the write filter of a pipe,
    /// which it hangs on the pipe's other end: once that end closes, the filter is reported one
    /// last time, with `EV_EOF` and `EV_ONESHOT`, and is gone. Adding it again fails (`EPIPE`),
    /// which the next wait in that direction ends with, rather than wait on a filter that is no
    /// longer there.
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> io::Result<Vec<Ready>> {
        let mut events = [MaybeUninit::<libc::kevent>::uninit(); EVENTS];
        // The reactor bounds every timeout to `MAX_TIMEOUT`, which a `timespec` holds.
        let timeout = timeout.map(timespec).transpose()?;
        // SAFETY: the call makes no change, and writes no more events than the count it is
        // handed, which is the length of the array that it writes them to; the timeout, if any,
        // lives across the call. What the queue watches, it was told of by `apply`, which argues
        // that each descriptor a change names is open for as long as the queue watches it. The
        // events come back as plain values, and the udata of each is read for its address alone,
        // as a key.
        let filled = unsafe {
            libc::kevent(
                self.queue.as_raw_fd(),
                ptr::null(),
                0,
                events.as_mut_ptr().cast(),
                EVENTS as _,
                timeout.as_ref().map_or(ptr::null(), ptr::from_ref),
            )
        };
        let filled = match cvt(filled) {
            // Never negative where the call succeeded.
            Ok(filled) => filled as usize,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        // SAFETY: the call succeeded, and so wrote the first `filled` events of the array.
        let events: &[libc::kevent] =
            unsafe { slice::from_raw_parts(events.as_ptr().cast(), filled) };

        let wake = self.wake.read_end().as_raw_fd() as libc::uintptr_t;
        let mut ready = Vec::with_capacity(events.len());
        for event in events {
            let directions = match event.filter {
                // Told apart by its descriptor, which no source can lend while the poller owns it,
                // rather than by its key, which a source's key may come to equal on a target
                // whose `usize` is narrow.
                libc::EVFILT_READ if event.ident == wake => {
                    self.wake.drain();
                    continue;
                }
                libc::EVFILT_READ => Directions {
                    readable: true,
                    writable: false,
                },
                libc::EVFILT_WRITE => Directions {
                    readable: false,
                    writable: true,
                },
                // No other filter is ever added under a source's key.
                _ => continue,
            };
            let key = event.udata.addr();
            // `change` never asks for `EV_ONESHOT`, so a filter reported with it is one the
            // kernel made one-shot, and has dropped as it reported it.
            let dropped = if event.flags & libc::EV_ONESHOT != 0 {
                directions
            } else {
                Directions::NONE
            };
            ready.push(Ready {
                key,
                directions,
                dropped,
            });
        }

        Ok(ready)
    }

    /// Makes `changes` to the queue in one call, and reads back how each of them went.
    ///
    /// Each change asks for a receipt (`EV_RECEIPT`), which the queue answers with an event in
    /// the place the change has in the list: `EV_ERROR` set, and the error number of the change
    /// in its data, zero where it was made. A call that hands back receipts reports no readiness
    /// beside them, and this one has room for one receipt a change and a timeout of zero, so it
    /// never waits.
    fn apply<const N: usize>(&self, changes: [libc::kevent; N]) -> io::Result<()> {
        let mut receipts = [MaybeUninit::<libc::kevent>::uninit(); N];
        let timeout = timespec(Duration::ZERO)?;
        // SAFETY: the call reads the `N` changes, and writes no more than `N` receipts, which the
        // array it writes them to has room for. Every descriptor a change names is open across the
        // call, and for as long as the queue watches it after: a change names either the read end
        // of the wake pipe, which the poller owns and closes after the queue, or the descriptor a
        // source lent when it was registered. The reactor tells the poller of a change to a source
        // only while it holds that source, which keeps its descriptor open across the call; and
        // it has every filter of the source deleted, through `delete`, before it lets go of the
        // source, so before the descriptor can close. The queue drops a deleted filter there and
        // then, and a filter it still has when its descriptor closes, as one whose delete failed
        // would be, goes with that close, which deletes every filter of the descriptor: the queue
        // never refers to a closed descriptor. The udata of each change is a key carried in a
        // pointer's place, which neither the kernel nor this module dereferences.
        let filled = unsafe {
            libc::kevent(
                self.queue.as_raw_fd(),
                changes.as_ptr(),
                N as _,
                receipts.as_mut_ptr().cast(),
                N as _,
                &timeout,
            )
        };
        // Never negative where the call succeeded.
        let filled = cvt(filled)? as usize;
        debug_assert_eq!(filled, N, "every change comes back as a receipt");
        // SAFETY: the call succeeded, and so wrote the first `filled` receipts of the array.
        let receipts: &[libc::kevent] =
            unsafe { slice::from_raw_parts(receipts.as_ptr().cast(), filled) };
        for (change, receipt) in changes.iter().zip(receipts) {
            // The data of an event is an error number only where `EV_ERROR` is set, as it is on
            // every receipt.
            if receipt.flags & libc::EV_ERROR == 0 {
                continue;
            }
            let errno = match receipt.data {
                0 => continue,
                // The kernel writes an `int` there, which a `c_int` holds whole.
                errno => errno as c_int,
            };
            let gone = errno == libc::ENOENT && change.flags & libc::EV_DELETE != 0;
            if !gone {
                return Err(io::Error::from_raw_os_error(errno));
            }
        }

        Ok(())
    }
}

/// The filter that watches a direction of a descriptor.
#[derive(Clone, Copy)]
enum Filter {
    /// `EVFILT_READ`, of the readable direction.
    Read,
    /// `EVFILT_WRITE`, of the writable direction.
    Write,
}

/// The change that has the queue watch `filter`, reported under `key`, where `watched`, and that
/// deletes it from the queue otherwise, with a receipt asked for either way.
///
/// A filter is added with `EV_CLEAR`, which makes it edge-triggered: the queue clears the state
/// of the filter as a wait reports it, so that no later wait reports it until its direction turns
/// ready again, or more comes in there. `EV_ONESHOT` is not set, so that the filter stays.
fn change(descriptor: RawSource, filter: Filter, watched: bool, key: usize) -> libc::kevent {
    let mut change = event(descriptor, filter, key);
    let action = if watched {
        libc::EV_ADD | libc::EV_CLEAR
    } else {
        libc::EV_DELETE
    };
    change.flags = action | libc::EV_RECEIPT;

    change
}

/// The event of `filter` of `descriptor`, reported under `key`, with no flags set yet.
///
/// The fields are set one by one, as their types are not the same on every BSD.
fn event(descriptor: RawSource, filter: Filter, key: usize) -> libc::kevent {
    // SAFETY: all zeroes are a valid `kevent`: its fields are integers and a pointer, for which
    // they are null, and on some platforms an array of integers.
    let mut event: libc::kevent = unsafe { mem::zeroed() };
    event.ident = descriptor as libc::uintptr_t;
    event.filter = match filter {
        Filter::Read => libc::EVFILT_READ,
        Filter::Write => libc::EVFILT_WRITE,
    };
    // The key is a bare address, with no provenance, as nothing is ever reached through it.
    event.udata = ptr::without_provenance_mut(key);

    event
}

/// `duration` as a `timespec`, which the queue takes its timeout as.
fn timespec(duration: Duration) -> io::Result<libc::timespec> {
    // SAFETY: all zeroes are a valid `timespec`: its fields are integers, and padding on some
    // platforms.
    let mut timespec: libc::timespec = unsafe { mem::zeroed() };
    timespec.tv_sec = duration
        .as_secs()
        .try_into()
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    // Below a billion, which every platform's `long` holds.
    timespec.tv_nsec = duration.subsec_nanos() as _;

    Ok(timespec)
}

/// The key the wake pipe's read end is added under, which nothing reads: a wait tells the pipe
/// apart by its descriptor.
const WAKE: usize = usize::MAX;

/// The most events one wait reads.
///
/// Those past it stay in the queue, which keeps each filter it found ready until a wait reads it,
/// and the next wait reports them.
const EVENTS: usize = 256;
