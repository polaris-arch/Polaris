//! The channel a unix poller's wait is broken through: a pipe, whose read end the wait watches.

use std::{
    io::{self, PipeReader, PipeWriter, Read, Write},
    os::fd::{AsFd, BorrowedFd},
};

/// A pipe whose two ends are both non-blocking and neither of which a child process inherits.
///
/// Both ends have to be non-blocking: a `notify` that finds the pipe full is to be turned away
/// rather than left waiting for room, and the drain after a wait is to stop at the last byte
/// rather than wait for one more.
pub(super) struct Pipe {
    read: PipeReader,
    write: PipeWriter,
}

impl Pipe {
    pub(super) fn new() -> io::Result<Self> {
        let (read, write) = pipe()?;

        Ok(Self { read, write })
    }

    /// Writes a wake-up for the wait watching the read end; callable from any thread.
    pub(super) fn notify(&self) -> io::Result<()> {
        match (&self.write).write(&[1]) {
            // A full pipe holds a wake-up already.
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => Err(e),
            _ => Ok(()),
        }
    }

    /// Takes every wake-up out, so that the next wait is not ended by one this wait answered.
    pub(super) fn drain(&self) {
        let mut buf = [0u8; 64];
        while (&self.read).read(&mut buf).is_ok_and(|n| n == buf.len()) {}
    }

    /// The end a wait watches.
    pub(super) fn read_end(&self) -> BorrowedFd<'_> {
        self.read.as_fd()
    }
}

/// The two ends of a new pipe, both non-blocking and close-on-exec, as [`Pipe`] wants them, and as
/// the pipe that the signals of the `signal` module come through wants them too.
#[cfg(not(target_vendor = "apple"))]
pub(crate) fn pipe() -> io::Result<(PipeReader, PipeWriter)> {
    use std::os::fd::{FromRawFd, OwnedFd};

    let mut ends = [-1; 2];
    // SAFETY: `pipe2` writes the descriptors of the two ends of the new pipe to the array it is
    // handed, which has room for both.
    crate::sys::cvt(unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) })?;
    // SAFETY: the call succeeded, so both are open descriptors, new ones that nothing else owns.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };

    Ok((read.into(), write.into()))
}

/// The two ends of a new pipe, both non-blocking and close-on-exec, as [`Pipe`] wants them, and as
/// the pipe that the signals of the `signal` module come through wants them too.
///
/// Darwin has no `pipe2`, so the ends are switched to non-blocking mode once the pipe exists. std
/// makes them close-on-exec.
#[cfg(target_vendor = "apple")]
pub(crate) fn pipe() -> io::Result<(PipeReader, PipeWriter)> {
    let (read, write) = io::pipe()?;
    crate::sys::set_nonblocking(read.as_fd(), true)?;
    crate::sys::set_nonblocking(write.as_fd(), true)?;

    Ok((read, write))
}
