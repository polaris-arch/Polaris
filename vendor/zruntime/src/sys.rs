//! What the runtime's calls to the C library share on unix and on WASI: the outcome of a call as
//! an `io::Result`, the switch of a descriptor to non-blocking mode, which a source has to be in
//! for the reactor to watch it, and, where there is kqueue, the making of a queue.

use std::{
    io,
    os::fd::{AsRawFd, BorrowedFd},
};

/// Switches `fd` to non-blocking mode, or out of it.
///
/// The mode belongs to the open file description, so every descriptor of it shares the switch.
pub(crate) fn set_nonblocking(fd: BorrowedFd<'_>, nonblocking: bool) -> io::Result<()> {
    let mut value = libc::c_int::from(nonblocking);
    // SAFETY: `FIONBIO` reads the `int` that its argument points to, which lives across the call,
    // and `fd` is open across it.
    cvt(unsafe { libc::ioctl(fd.as_raw_fd(), libc::FIONBIO, &raw mut value) })?;

    Ok(())
}

/// A new kqueue, close-on-exec, as every descriptor that the runtime makes is.
///
/// It is made with `kqueue()`, which every platform of kqueue has, unlike the calls that take
/// flags, and which leaves close-on-exec unset.
#[cfg(any(
    // The poller of the BSDs, and of Apple's platforms where it is asked for.
    all(
        any(
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly",
            all(target_vendor = "apple", zruntime_kqueue),
        ),
        not(zruntime_poll),
    ),
    // The wait for a child to exit on Apple's platforms and the BSDs.
    all(
        feature = "process",
        any(
            target_vendor = "apple",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly",
        ),
    ),
))]
pub(crate) fn kqueue() -> io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{FromRawFd, OwnedFd};

    // SAFETY: the call takes no pointer.
    let queue = cvt(unsafe { libc::kqueue() })?;
    // SAFETY: the call succeeded, so the descriptor is a new one that nothing else owns.
    let queue = unsafe { OwnedFd::from_raw_fd(queue) };
    // SAFETY: the call takes no pointer.
    cvt(unsafe { libc::fcntl(queue.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;

    Ok(queue)
}

/// The outcome of a call that fails with -1 and says why in `errno`, as an `io::Result`.
pub(crate) fn cvt<T>(result: T) -> io::Result<T>
where
    T: PartialEq + From<i8>,
{
    if result == T::from(-1) {
        return Err(io::Error::last_os_error());
    }

    Ok(result)
}
