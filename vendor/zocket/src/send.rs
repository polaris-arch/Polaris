//! Writes to a socket, with the file descriptors and credentials that go along with the bytes.

use std::{
    io::{self, IoSlice},
    mem,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd},
        unix::net::SocketAddr,
    },
    ptr,
};

#[cfg(any(target_os = "linux", target_os = "android"))]
use crate::Credentials;
use crate::{MAX_FDS, address, control};

/// Sends the bytes of `buffers`, in order, over `socket`, with the file descriptors `fds` along
/// with them.
///
/// Returns the number of bytes sent.
///
/// Passing file descriptors requires a unix socket. With an empty `fds` slice, other socket
/// domains, including TCP, are supported.
///
/// This is one write of the socket. It waits only as long as `socket` does: on a non-blocking
/// socket, it fails with [`io::ErrorKind::WouldBlock`] if the socket has no room for any of the
/// bytes, and it is for the caller to wait until the socket is writable and to call it again. It
/// fails with [`io::ErrorKind::Interrupted`] if a signal interrupts it, having sent nothing.
///
/// A stream socket may take only some of the bytes. Once it took any, the file descriptors went
/// along with them, so the rest goes without them.
///
/// File descriptors go only along with bytes, so a send of them with no bytes fails, on a socket of
/// any type: a stream socket would drop them on Linux, and on FreeBSD pass them along with no
/// bytes, which a read takes for the end of the input. A send of no bytes alone sends nothing over
/// a stream socket, and a datagram of no bytes over a socket of datagrams.
///
/// A write to a peer that closed its end fails, rather than raise `SIGPIPE`, as it goes with
/// `MSG_NOSIGNAL`. Apple's platforms have that flag from macOS 11 and iOS 14 on, and some others,
/// such as Redox, have none, so there it raises `SIGPIPE`, unless the socket has `SO_NOSIGPIPE` set
/// or the process ignores the signal, as a Rust program does by default.
///
/// # Errors
///
/// The error of the write, an [`io::ErrorKind::InvalidInput`] error if `fds` are more than
/// [`MAX_FDS`](crate::MAX_FDS), or if `buffers` hold no bytes for them to go along with, or an
/// [`io::ErrorKind::WriteZero`] error if `buffers` hold bytes and the socket took none of them.
///
/// # Example
///
/// ```
/// use std::{
///     io::IoSlice,
///     os::{fd::AsFd, unix::net::UnixStream},
/// };
///
/// let (client, server) = UnixStream::pair()?;
/// let (pipe, _) = std::io::pipe()?;
///
/// let bufs = [IoSlice::new(b"he"), IoSlice::new(b"llo")];
/// let sent = zocket::sendmsg(&client, &bufs, &[pipe.as_fd()])?;
/// assert_eq!(sent, 5);
///
/// let mut buffer = [0; 16];
/// let received = zocket::recvmsg(&server, &mut buffer)?;
/// assert_eq!(&buffer[..received.len], b"hello");
/// assert_eq!(received.fds.len(), 1);
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn sendmsg(
    socket: impl AsFd,
    buffers: &[IoSlice<'_>],
    fds: &[BorrowedFd<'_>],
) -> io::Result<usize> {
    // Bytes alone, of one buffer at most, go with `send(2)`, which costs the kernel less than
    // `sendmsg(2)`: it copies in no message header and no array of buffers.
    if fds.is_empty() && buffers.len() <= 1 {
        let bytes = buffers.first().map_or(&[][..], |buffer| &buffer[..]);

        return send_bytes(socket.as_fd(), bytes);
    }

    send(
        socket.as_fd(),
        buffers,
        fds,
        None,
        #[cfg(any(target_os = "linux", target_os = "android"))]
        None,
        #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
        false,
    )
}

/// Sends the bytes of `buffers` to the unix socket at `address`, over the unconnected socket
/// `socket`, with the file descriptors `fds` along with them, as [`sendmsg`] sends them over a
/// connected one.
///
/// Returns the number of bytes sent.
///
/// This is how a service sends a datagram to its service manager, such as a notification to
/// systemd (`sd_notify(3)`).
///
/// # Errors
///
/// As [`sendmsg`], or an [`io::ErrorKind::InvalidInput`] error if `address` is unnamed, which names
/// no socket to send to.
///
/// # Example
///
/// ```
/// use std::{io::IoSlice, os::unix::net::UnixDatagram};
///
/// let dir = std::env::temp_dir().join(format!("zocket-doc-{}", std::process::id()));
/// std::fs::create_dir_all(&dir)?;
/// let path = dir.join("socket");
/// # let _ = std::fs::remove_file(&path);
/// let server = UnixDatagram::bind(&path)?;
/// let client = UnixDatagram::unbound()?;
///
/// let address = server.local_addr()?;
/// zocket::sendmsg_to(&client, &[IoSlice::new(b"READY=1")], &[], &address)?;
///
/// let mut buffer = [0; 16];
/// let received = zocket::recvmsg(&server, &mut buffer)?;
/// assert_eq!(&buffer[..received.len], b"READY=1");
/// # std::fs::remove_dir_all(&dir)?;
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn sendmsg_to(
    socket: impl AsFd,
    buffers: &[IoSlice<'_>],
    fds: &[BorrowedFd<'_>],
    address: &SocketAddr,
) -> io::Result<usize> {
    send(
        socket.as_fd(),
        buffers,
        fds,
        Some(address),
        #[cfg(any(target_os = "linux", target_os = "android"))]
        None,
        #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
        false,
    )
}

/// Sends the bytes of `buffers` over the unix socket `socket`, with the file descriptors `fds` and
/// the credentials `credentials` along with them, as [`sendmsg`] does.
///
/// Returns the number of bytes sent.
///
/// The receiver gets the credentials only if its socket receives credentials (see
/// [`set_pass_credentials`](crate::set_pass_credentials)), and then gets those of the sender with
/// each message, whether the sender sent some or not: a process sends credentials to claim others
/// than its own, such as those of a process that it acts for, which the kernel lets it do if it is
/// privileged enough.
///
/// This function is only available on Linux and Android.
///
/// # Errors
///
/// As [`sendmsg`], whose [`io::ErrorKind::InvalidInput`] error for no bytes goes for the
/// credentials as for file descriptors, an [`io::ErrorKind::InvalidInput`] error if `credentials`
/// have no process ID, which the kernel passes on along with them, or an
/// [`io::ErrorKind::PermissionDenied`] error if the process may not claim them.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn sendmsg_with_credentials(
    socket: impl AsFd,
    buffers: &[IoSlice<'_>],
    fds: &[BorrowedFd<'_>],
    credentials: &Credentials,
) -> io::Result<usize> {
    if credentials.pid.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "credentials without a process ID can't go along with a message",
        ));
    }

    send(socket.as_fd(), buffers, fds, None, Some(credentials))
}

/// Sends the bytes of `buffers` over the unix socket `socket`, with the file descriptors `fds` and
/// the credentials of the process along with them, as [`sendmsg`] does.
///
/// Returns the number of bytes sent.
///
/// The kernel attaches the credentials of the process to the bytes (`SCM_CREDS`), for a receiver
/// that authenticates its peers by the credentials of their messages, such as the D-Bus daemon.
///
/// This function is only available on FreeBSD and DragonFly.
///
/// # Errors
///
/// As [`sendmsg`], whose [`io::ErrorKind::InvalidInput`] error for no bytes goes for the
/// credentials as for file descriptors.
#[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
pub fn sendmsg_with_own_credentials(
    socket: impl AsFd,
    buffers: &[IoSlice<'_>],
    fds: &[BorrowedFd<'_>],
) -> io::Result<usize> {
    send(socket.as_fd(), buffers, fds, None, true)
}

/// Sends the bytes of `buffers` over `socket`, to `address` if given, with `fds` and the
/// credentials along with them: see [`control::write`] for the credentials.
fn send(
    socket: BorrowedFd<'_>,
    buffers: &[IoSlice<'_>],
    fds: &[BorrowedFd<'_>],
    address: Option<&SocketAddr>,
    #[cfg(any(target_os = "linux", target_os = "android"))] credentials: Option<&Credentials>,
    #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))] own_credentials: bool,
) -> io::Result<usize> {
    if fds.len() > MAX_FDS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "more file descriptors than a read has room for",
        ));
    }
    let address = address.map(address::sockaddr_un).transpose()?;
    let mut control = control::Buffer::<{ control::SEND_SPACE }>::new();
    let control_len = control::write(
        &mut control,
        fds,
        #[cfg(any(target_os = "linux", target_os = "android"))]
        credentials,
        #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
        own_credentials,
    );
    let has_bytes = buffers.iter().any(|buffer| !buffer.is_empty());
    if control_len > 0 && !has_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no bytes for the control data to go along with",
        ));
    }

    // Apple's platforms fail a send of no buffers (`EMSGSIZE`), so one of no bytes goes as one of
    // an empty buffer, as it does elsewhere.
    let empty = [IoSlice::new(&[])];
    let buffers = if buffers.is_empty() {
        &empty[..]
    } else {
        buffers
    };

    // SAFETY: All zeros is a valid `msghdr`: null pointers, zero lengths, and the padding that some
    // platforms have.
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    if let Some((address, len)) = &address {
        msg.msg_name = ptr::from_ref(address).cast_mut().cast();
        msg.msg_namelen = *len;
    }
    // `IoSlice` has the layout of an `iovec` on unix.
    msg.msg_iov = buffers.as_ptr().cast_mut().cast();
    msg.msg_iovlen = buffers.len() as _;
    if control_len > 0 {
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = control_len as _;
    }

    // SAFETY: `msg` points to `address`, `buffers` and `control`, which hold as many bytes as it
    // says and outlive the call, which only reads them, and `socket` stays open for as long as the
    // call lasts.
    let sent = unsafe { libc::sendmsg(socket.as_raw_fd(), &msg, control::SEND_FLAGS) };

    outcome(sent, has_bytes)
}

/// Sends `bytes` over `socket`, with nothing along with them.
fn send_bytes(socket: BorrowedFd<'_>, bytes: &[u8]) -> io::Result<usize> {
    // SAFETY: `bytes` holds as many bytes as the call reads, and outlives the call, which only
    // reads them, and `socket` stays open for as long as the call lasts.
    let sent = unsafe {
        libc::send(
            socket.as_raw_fd(),
            bytes.as_ptr().cast(),
            bytes.len(),
            control::SEND_FLAGS,
        )
    };

    outcome(sent, !bytes.is_empty())
}

/// The number of bytes that a send sent, from `sent`, what its call returned, or the error of the
/// call, or a [`io::ErrorKind::WriteZero`] error if it sent none of the bytes, where it had any.
fn outcome(sent: libc::ssize_t, has_bytes: bool) -> io::Result<usize> {
    let Ok(sent) = usize::try_from(sent) else {
        return Err(io::Error::last_os_error());
    };
    if sent == 0 && has_bytes {
        return Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "the socket took none of the bytes",
        ));
    }

    Ok(sent)
}
