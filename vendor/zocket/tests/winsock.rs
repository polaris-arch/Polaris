//! The first socket that zocket makes in a process has Winsock started for it.

#![cfg(windows)]

use std::net::{Ipv4Addr, SocketAddr};

use windows_sys::Win32::Networking::WinSock::WSANOTINITIALISED;

/// A connect makes the first socket of the process, through Winsock, which nothing in the process
/// started before: this is the only test of its file, and makes no socket of its own.
#[test]
fn the_first_socket_of_the_process_has_winsock_started() {
    // Whether anyone listens on the port is of no matter: a connection fails, if at all, once it
    // is under way, whereas Winsock would refuse to make the socket at all.
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 1));
    if let Err(e) = zocket::connect_tcp_nonblocking(&address) {
        assert_ne!(e.raw_os_error(), Some(WSANOTINITIALISED), "{e}");
    }
}
