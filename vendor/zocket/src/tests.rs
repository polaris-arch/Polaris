//! The unit tests, on sockets of the test process.

#[cfg(unix)]
use std::{
    io,
    os::fd::{AsFd, AsRawFd},
};

mod tcp;
#[cfg(unix)]
mod unix;

/// Whether `fd` is close-on-exec.
#[cfg(unix)]
fn is_cloexec(fd: &impl AsFd) -> bool {
    // SAFETY: `fd` is open, and the call only reads its flags.
    let flags = unsafe { libc::fcntl(fd.as_fd().as_raw_fd(), libc::F_GETFD) };
    assert!(flags >= 0, "{}", io::Error::last_os_error());

    flags & libc::FD_CLOEXEC != 0
}

/// Whether `fd` has `SO_NOSIGPIPE` set.
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
fn has_nosigpipe(fd: &impl AsFd) -> bool {
    // SAFETY: The option is an `int`, which any bytes make a valid value of.
    let nosigpipe = unsafe {
        crate::options::getsockopt::<libc::c_int>(fd.as_fd(), libc::SOL_SOCKET, libc::SO_NOSIGPIPE)
    };

    nosigpipe.unwrap() != 0
}
