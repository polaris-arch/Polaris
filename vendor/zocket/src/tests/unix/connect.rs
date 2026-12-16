//! Connections to unix sockets that wait for no listener.

use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::net::{SocketAddr, UnixDatagram, UnixListener},
    },
};

use super::{TempDir, is_cloexec};
use crate::connect_nonblocking;

/// A connection goes to the listener at its address, over a socket that is non-blocking and
/// close-on-exec, and that has `SO_NOSIGPIPE` set where std sets it on its sockets.
#[test]
fn a_connection_goes_to_the_listener() {
    let dir = TempDir::new();
    let path = dir.0.join("socket");
    let listener = UnixListener::bind(&path).unwrap();

    let connection = connect_nonblocking(&SocketAddr::from_pathname(&path).unwrap()).unwrap();
    // The platforms that make a connection to a unix socket at once, as the docs say they do.
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_vendor = "apple"
    ))]
    assert!(!connection.under_way);
    let mut client = connection.stream;
    assert!(is_nonblocking(&client));
    assert!(is_cloexec(&client));
    #[cfg(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    assert!(crate::tests::has_nosigpipe(&client));
    let (mut server, _) = listener.accept().unwrap();
    client.write_all(b"hello").unwrap();
    let mut buffer = [0; 5];
    server.read_exact(&mut buffer).unwrap();
    assert_eq!(&buffer, b"hello");
}

/// A connection to a path with no file isn't found, and one to a socket that no one listens on
/// anymore is refused.
#[test]
fn a_socket_that_no_one_listens_on_refuses_connections() {
    let dir = TempDir::new();
    let path = dir.0.join("socket");
    let address = SocketAddr::from_pathname(&path).unwrap();
    let error = connect_nonblocking(&address).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);

    // A listener that goes leaves its file behind.
    let _ = UnixListener::bind(&path).unwrap();
    let error = connect_nonblocking(&address).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
}

/// A connection fails at once while the queue of the listener is full, as one that would block on
/// Linux and Android and as a refused one on FreeBSD and Apple's platforms, and goes once the
/// listener takes one of those that wait.
// The platforms that make a connection to a unix socket at once, or fail it, as the docs say they
// do: elsewhere, a connection to a full queue may be left under way, to fail later.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_vendor = "apple"
))]
#[test]
fn a_connection_waits_for_no_listener() {
    let dir = TempDir::new();
    let path = dir.0.join("socket");
    let listener = UnixListener::bind(&path).unwrap();
    // SAFETY: `listener` is open, and the call shortens its queue alone, to a backlog of 1, which
    // lets a few connections wait: POSIX leaves what a backlog of 0 means to the platform.
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
    let address = SocketAddr::from_pathname(&path).unwrap();

    let mut waiting = Vec::new();
    let error = loop {
        match connect_nonblocking(&address) {
            Ok(client) => waiting.push(client),
            Err(e) => break e,
        }
        assert!(
            waiting.len() <= 16,
            "the queue of the listener never filled"
        );
    };
    #[cfg(any(target_os = "linux", target_os = "android"))]
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    #[cfg(any(target_os = "freebsd", target_vendor = "apple"))]
    assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
    assert!(!waiting.is_empty());

    listener.accept().unwrap();
    connect_nonblocking(&address).unwrap();
}

/// An unnamed address names no socket to connect to.
#[test]
fn a_connection_goes_to_no_unnamed_address() {
    let address = UnixDatagram::unbound().unwrap().local_addr().unwrap();
    assert!(address.is_unnamed());

    let error = connect_nonblocking(&address).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

/// Whether `fd` is non-blocking.
fn is_nonblocking(fd: &impl AsFd) -> bool {
    // SAFETY: `fd` is open, and the call only reads its flags.
    let flags = unsafe { libc::fcntl(fd.as_fd().as_raw_fd(), libc::F_GETFL) };
    assert!(flags >= 0, "{}", io::Error::last_os_error());

    flags & libc::O_NONBLOCK != 0
}
