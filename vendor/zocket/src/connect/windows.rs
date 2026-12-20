//! Connecting a TCP socket through Winsock.

use std::{
    io,
    net::{self, Ipv4Addr, TcpStream, UdpSocket},
    os::windows::io::{AsRawSocket, FromRawSocket, OwnedSocket, RawSocket},
    ptr,
    sync::Once,
};

use windows_sys::Win32::Networking::WinSock;

use super::Connection;

pub(super) fn connect_tcp_nonblocking(
    address: &net::SocketAddr,
) -> io::Result<Connection<TcpStream>> {
    match address {
        net::SocketAddr::V4(address) => connect_tcp(WinSock::AF_INET, &sockaddr_in(address)),
        net::SocketAddr::V6(address) => connect_tcp(WinSock::AF_INET6, &sockaddr_in6(address)),
    }
}

/// Connects a new TCP socket of `family` to `addr`, an address of that family.
fn connect_tcp<A>(family: WinSock::ADDRESS_FAMILY, addr: &A) -> io::Result<Connection<TcpStream>> {
    let socket = socket(family)?;
    // SAFETY: `addr` holds the whole of the address that the call reads, and `socket` stays open
    // for as long as the call lasts.
    let ret = unsafe {
        WinSock::connect(
            socket.as_raw_socket() as WinSock::SOCKET,
            ptr::from_ref(addr).cast(),
            size_of::<A>() as i32,
        )
    };
    let under_way = ret != 0;
    if under_way {
        let error = last_error();
        // A call that failed with `WSAEWOULDBLOCK` left the connection under way, for the caller
        // to wait out on the socket.
        if error.raw_os_error() != Some(WinSock::WSAEWOULDBLOCK) {
            return Err(error);
        }
    }

    Ok(Connection {
        stream: TcpStream::from(socket),
        under_way,
    })
}

/// A new stream socket of `family`, non-blocking, which no child process inherits.
fn socket(family: WinSock::ADDRESS_FAMILY) -> io::Result<OwnedSocket> {
    start();
    // SAFETY: The call needs Winsock started, which `start` saw to.
    let socket = unsafe {
        WinSock::WSASocketW(
            i32::from(family),
            WinSock::SOCK_STREAM,
            0,
            ptr::null(),
            0,
            WinSock::WSA_FLAG_OVERLAPPED | WinSock::WSA_FLAG_NO_HANDLE_INHERIT,
        )
    };
    if socket == WinSock::INVALID_SOCKET {
        return Err(last_error());
    }
    // SAFETY: The call opened `socket` for this process, and nothing else owns it.
    let socket = unsafe { OwnedSocket::from_raw_socket(socket as RawSocket) };
    let mut nonblocking: u32 = 1;
    // SAFETY: `FIONBIO` reads a `u32` from where the call points, which `nonblocking` is, and
    // `socket` stays open for as long as the call lasts.
    let ret = unsafe {
        WinSock::ioctlsocket(
            socket.as_raw_socket() as WinSock::SOCKET,
            WinSock::FIONBIO,
            &mut nonblocking,
        )
    };
    if ret != 0 {
        return Err(last_error());
    }

    Ok(socket)
}

/// Has std start Winsock, once, before the first socket of this crate is made.
///
/// Only std may start it: it does so once, as it makes its first socket, for calls to start it
/// that race each other are unsafe on Wine. A socket of std's own, made and dropped, has it started
/// for the sockets of this crate as well.
fn start() {
    static START: Once = Once::new();

    START.call_once(|| {
        // std starts Winsock before it makes the socket, so it is started even if the bind fails.
        let _ = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0));
    });
}

/// The `SOCKADDR_IN` of `address`, as std builds it.
fn sockaddr_in(address: &net::SocketAddrV4) -> WinSock::SOCKADDR_IN {
    WinSock::SOCKADDR_IN {
        sin_family: WinSock::AF_INET,
        sin_port: address.port().to_be(),
        sin_addr: WinSock::IN_ADDR {
            // The octets are in the order of the network, as the address is held, so they are
            // taken as they are.
            S_un: WinSock::IN_ADDR_0 {
                S_addr: u32::from_ne_bytes(address.ip().octets()),
            },
        },
        sin_zero: [0; 8],
    }
}

/// The `SOCKADDR_IN6` of `address`, as std builds it.
fn sockaddr_in6(address: &net::SocketAddrV6) -> WinSock::SOCKADDR_IN6 {
    WinSock::SOCKADDR_IN6 {
        sin6_family: WinSock::AF_INET6,
        sin6_port: address.port().to_be(),
        sin6_flowinfo: address.flowinfo(),
        sin6_addr: WinSock::IN6_ADDR {
            u: WinSock::IN6_ADDR_0 {
                Byte: address.ip().octets(),
            },
        },
        Anonymous: WinSock::SOCKADDR_IN6_0 {
            sin6_scope_id: address.scope_id(),
        },
    }
}

/// The error of the last call to Winsock that failed on this thread.
fn last_error() -> io::Error {
    // SAFETY: The call has no preconditions.
    io::Error::from_raw_os_error(unsafe { WinSock::WSAGetLastError() })
}
