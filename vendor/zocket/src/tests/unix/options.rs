//! What the options of a socket tell of it.

use std::{
    net::{Ipv4Addr, TcpListener},
    os::unix::net::{UnixDatagram, UnixStream},
};

use crate::{SocketType, socket_type};

/// A socket is of the type that it was made with, whatever its domain.
#[test]
fn a_socket_is_of_the_type_that_it_was_made_with() {
    let (stream, _) = UnixStream::pair().unwrap();
    assert_eq!(socket_type(&stream).unwrap(), SocketType::STREAM);
    let (datagrams, _) = UnixDatagram::pair().unwrap();
    assert_eq!(socket_type(&datagrams).unwrap(), SocketType::DGRAM);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let (seqpacket, _) = super::seqpacket_pair();
        assert_eq!(socket_type(&seqpacket).unwrap(), SocketType::SEQPACKET);
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    assert_eq!(socket_type(&listener).unwrap(), SocketType::STREAM);
}

/// A file descriptor of anything but a socket has no options of a socket.
#[test]
fn a_pipe_has_no_options_of_a_socket() {
    let error = socket_type(super::pipe()).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::ENOTSOCK));
}

/// A type prints as the C library names it, or as its number if it has no constant here.
#[test]
fn a_type_prints_as_the_c_library_names_it() {
    assert_eq!(format!("{:?}", SocketType::STREAM), "SOCK_STREAM");
    assert_eq!(format!("{:?}", SocketType::DGRAM), "SOCK_DGRAM");
    assert_eq!(format!("{:?}", SocketType::SEQPACKET), "SOCK_SEQPACKET");
    assert_eq!(format!("{:?}", SocketType::from_raw(4242)), "4242");
    assert_eq!(SocketType::from_raw(libc::SOCK_STREAM), SocketType::STREAM);
    assert_eq!(SocketType::STREAM.as_raw(), libc::SOCK_STREAM);
}

/// A socket is of the domain that it was made with.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_socket_is_of_the_domain_that_it_was_made_with() {
    use crate::{Domain, socket_domain};

    let (stream, _) = UnixStream::pair().unwrap();
    assert_eq!(socket_domain(&stream).unwrap(), Domain::UNIX);
    let (datagrams, _) = UnixDatagram::pair().unwrap();
    assert_eq!(socket_domain(&datagrams).unwrap(), Domain::UNIX);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    assert_eq!(socket_domain(&listener).unwrap(), Domain::INET);

    let error = socket_domain(super::pipe()).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::ENOTSOCK));
}

/// A domain prints as the C library names it, or as its number if it has no constant here.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_domain_prints_as_the_c_library_names_it() {
    use crate::Domain;

    assert_eq!(format!("{:?}", Domain::UNIX), "AF_UNIX");
    assert_eq!(format!("{:?}", Domain::INET), "AF_INET");
    assert_eq!(format!("{:?}", Domain::INET6), "AF_INET6");
    assert_eq!(format!("{:?}", Domain::from_raw(libc::AF_NETLINK)), "16");
    assert_eq!(Domain::from_raw(libc::AF_UNIX), Domain::UNIX);
    assert_eq!(Domain::UNIX.as_raw(), libc::AF_UNIX);
}

/// A socket listens once `listen(2)` has it do, and one that connects never does.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_socket_listens_once_it_is_told_to() {
    use std::{net::TcpStream, os::unix::net::UnixListener};

    use crate::is_listening;

    let dir = super::TempDir::new();
    let path = dir.0.join("socket");
    let listener = UnixListener::bind(&path).unwrap();
    assert!(is_listening(&listener).unwrap());
    let client = UnixStream::connect(&path).unwrap();
    assert!(!is_listening(&client).unwrap());
    let (server, _) = listener.accept().unwrap();
    assert!(!is_listening(&server).unwrap());
    let (stream, _) = UnixStream::pair().unwrap();
    assert!(!is_listening(&stream).unwrap());

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    assert!(is_listening(&listener).unwrap());
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    assert!(!is_listening(&client).unwrap());

    let error = is_listening(super::pipe()).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::ENOTSOCK));
}
