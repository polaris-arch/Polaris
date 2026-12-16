//! Connecting a socket without waiting for the connection to be made.

#[cfg(windows)]
mod windows;

#[cfg(unix)]
use std::os::unix::net::{SocketAddr, UnixStream};
use std::{
    io,
    net::{self, TcpStream},
};
#[cfg(not(windows))]
use std::{
    mem,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    ptr,
};

#[cfg(unix)]
use crate::address;

/// Connects a new non-blocking unix stream socket to `address`, without waiting for the listener
/// to accept the connection.
///
/// Like the sockets that std makes, the socket is close-on-exec, and on Apple's platforms, FreeBSD,
/// NetBSD and DragonFly it has `SO_NOSIGPIPE` set, so that a write to it once its peer has gone
/// fails rather than raise `SIGPIPE`. The returned stream stays non-blocking;
/// [`UnixStream::set_nonblocking`] changes that.
///
/// This makes one attempt to connect the socket. On Linux and Android, if the listener's accept
/// queue is full, this fails at once with [`io::ErrorKind::WouldBlock`], where
/// [`UnixStream::connect_addr`] would wait. So a listener that no longer accepts connections, such
/// as a hung one, can't block the caller. The BSDs and Apple's platforms refuse a connection to a
/// listener whose queue is full, blocking or not.
///
/// A connection that the platform can't make at once, which `connect(2)` leaves under way on a
/// non-blocking socket (`EINPROGRESS`), is under way when this returns, as
/// [`Connection::under_way`] tells. Linux, Android, FreeBSD and Apple's platforms make a
/// connection to a unix socket at once, or fail it.
///
/// # Errors
///
/// The error of the call, such as one of these kinds:
///
/// * [`io::ErrorKind::WouldBlock`] if the listener's accept queue is full, on Linux and Android.
/// * [`io::ErrorKind::ConnectionRefused`] if no one listens on the socket at `address`, or no
///   socket has its abstract name, or, on the BSDs and Apple's platforms, the listener's accept
///   queue is full.
/// * [`io::ErrorKind::NotFound`] if no file exists at its path.
///
/// Or an [`io::ErrorKind::InvalidInput`] error if `address` is unnamed, or its path is too long to
/// end with a nul byte.
///
/// # Example
///
/// ```
/// use std::{
///     io,
///     os::unix::net::{SocketAddr, UnixListener},
/// };
///
/// let path = std::env::temp_dir().join(format!("zocket-example-{}", std::process::id()));
/// let address = SocketAddr::from_pathname(&path)?;
/// {
///     let _listener = UnixListener::bind_addr(&address)?;
///     let _connection = zocket::connect_nonblocking(&address)?;
/// }
///
/// // The socket file stays, but no one listens on it anymore.
/// let error = zocket::connect_nonblocking(&address).unwrap_err();
/// assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
/// std::fs::remove_file(&path)?;
/// # Ok::<(), io::Error>(())
/// ```
#[cfg(unix)]
pub fn connect_nonblocking(address: &SocketAddr) -> io::Result<Connection<UnixStream>> {
    let (addr, len) = address::sockaddr_un(address)?;
    let socket = socket(libc::AF_UNIX)?;
    let under_way = connect_to(&socket, &addr, len)?;

    Ok(Connection {
        stream: UnixStream::from(socket),
        under_way,
    })
}

/// Connects a new non-blocking TCP socket to `address`, without waiting for the connection to be
/// made.
///
/// Like the sockets that std makes, the socket is close-on-exec on unix platforms, and on Apple's
/// platforms, FreeBSD, NetBSD and DragonFly it has `SO_NOSIGPIPE` set, so that a write to it once
/// its peer has gone fails rather than raise `SIGPIPE`. On Windows, no child process inherits it.
/// The returned stream stays non-blocking; [`TcpStream::set_nonblocking`] changes that.
///
/// This makes one attempt to connect the socket, and the connection is usually still under way
/// when this returns, as [`Connection::under_way`] tells: making it takes a round trip to the
/// peer.
///
/// # Errors
///
/// The error of the call that makes the socket or of the one that connects it, such as
/// [`io::ErrorKind::ConnectionRefused`] where the platform finds at once that no one listens at
/// `address`. A connection that fails once it is under way fails later, and
/// [`TcpStream::take_error`] then tells how.
///
/// # Example
///
/// ```
/// use std::net::{Ipv4Addr, TcpListener};
///
/// let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
/// let connection = zocket::connect_tcp_nonblocking(&listener.local_addr()?)?;
///
/// // The listener takes the connection once it is made, whether or not it was under way when the
/// // connect returned.
/// let (_server, peer) = listener.accept()?;
/// // Where the connection was under way, the stream is used once it has turned writable, which the
/// // caller waits for with the async runtime that it runs on, say.
/// if !connection.under_way {
///     assert_eq!(connection.stream.local_addr()?, peer);
/// }
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn connect_tcp_nonblocking(address: &net::SocketAddr) -> io::Result<Connection<TcpStream>> {
    #[cfg(windows)]
    {
        windows::connect_tcp_nonblocking(address)
    }
    #[cfg(not(windows))]
    match address {
        net::SocketAddr::V4(address) => connect_tcp(libc::AF_INET, &sockaddr_in(address)),
        net::SocketAddr::V6(address) => connect_tcp(libc::AF_INET6, &sockaddr_in6(address)),
    }
}

/// A stream that [`connect_tcp_nonblocking`], or `connect_nonblocking` on unix platforms,
/// connected or started to connect.
#[derive(Debug)]
#[non_exhaustive]
pub struct Connection<S> {
    /// The stream, non-blocking.
    pub stream: S,
    /// Whether the connection is still under way: the caller then waits for it to be made, or to
    /// fail, before it uses the stream. Otherwise, the connection is made, and the stream can be
    /// used at once.
    ///
    /// The stream turns writable once the connection is made or has failed, and its `take_error`
    /// then tells if it failed. A connection that failed may be reported otherwise: on some
    /// platforms, Apple's among them, `poll(2)` reports the stream hung up (`POLLHUP`) rather than
    /// writable, and on Windows, `select` reports it in its set of exceptions.
    ///
    /// A TCP connection is usually under way, as making it takes a round trip to the peer. Linux,
    /// Android, FreeBSD and Apple's platforms make a connection to a unix socket at once, or fail
    /// it, so there that one is never under way.
    pub under_way: bool,
}

/// Connects a new TCP socket of `family` to `addr`, an address of that family.
#[cfg(not(windows))]
fn connect_tcp<A>(family: libc::c_int, addr: &A) -> io::Result<Connection<TcpStream>> {
    let socket = socket(family)?;
    let under_way = connect_to(&socket, addr, size_of::<A>() as libc::socklen_t)?;

    Ok(Connection {
        stream: TcpStream::from(socket),
        under_way,
    })
}

/// A new stream socket of `family`, non-blocking, and close-on-exec where the platform runs
/// programs, which has `SO_NOSIGPIPE` set where std sets it on the sockets that it makes.
#[cfg(not(windows))]
fn socket(family: libc::c_int) -> io::Result<OwnedFd> {
    // SAFETY: The call has no preconditions.
    let fd = unsafe { libc::socket(family, libc::SOCK_STREAM | TYPE_FLAGS, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The call opened `fd` for this process, and nothing else owns it.
    let socket = unsafe { OwnedFd::from_raw_fd(fd) };
    if TYPE_FLAGS == 0 {
        // WASI runs no programs, so nothing is to be closed on their start there.
        #[cfg(unix)]
        {
            // SAFETY: `socket` is open, and the call changes its flags alone, of which a new
            // socket has none to keep.
            let ret = unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
            if ret < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // SAFETY: `socket` is open, and the call only reads the flags of its status.
        let flags = unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `socket` is open, and the call sets the flags of its status that it had, and
        // `O_NONBLOCK`.
        let ret =
            unsafe { libc::fcntl(socket.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
    }

    #[cfg(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        let on: libc::c_int = 1;
        // SAFETY: `SO_NOSIGPIPE` reads an `int` from where the call points, which `on` is, and
        // `socket` stays open for as long as the call lasts.
        let ret = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                ptr::from_ref(&on).cast(),
                size_of_val(&on) as libc::socklen_t,
            )
        };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
    }

    Ok(socket)
}

/// Starts to connect `socket` to `addr`, of which the call reads `len` bytes, and tells whether the
/// connection is still under way.
#[cfg(not(windows))]
fn connect_to<A>(socket: &OwnedFd, addr: &A, len: libc::socklen_t) -> io::Result<bool> {
    assert!(len as usize <= size_of::<A>());
    // SAFETY: `addr` holds at least the `len` bytes that the call reads, and `socket` stays open
    // for as long as the call lasts.
    let ret = unsafe { libc::connect(socket.as_raw_fd(), ptr::from_ref(addr).cast(), len) };
    if ret == 0 {
        return Ok(false);
    }
    let error = io::Error::last_os_error();
    // A call that failed with `EINPROGRESS` left the connection under way, for the caller to wait
    // out on the socket.
    if error.raw_os_error() == Some(libc::EINPROGRESS) {
        return Ok(true);
    }

    Err(error)
}

/// The `sockaddr_in` of `address`, as std builds it.
#[cfg(not(windows))]
fn sockaddr_in(address: &net::SocketAddrV4) -> libc::sockaddr_in {
    // SAFETY: All zeros is a valid `sockaddr_in`.
    let mut addr: libc::sockaddr_in = unsafe { mem::zeroed() };
    addr.sin_family = libc::AF_INET as libc::sa_family_t;
    addr.sin_port = address.port().to_be();
    // The octets are in the order of the network, as the address is held, so they are taken as
    // they are.
    addr.sin_addr.s_addr = u32::from_ne_bytes(address.ip().octets());

    addr
}

/// The `sockaddr_in6` of `address`, as std builds it.
#[cfg(not(windows))]
fn sockaddr_in6(address: &net::SocketAddrV6) -> libc::sockaddr_in6 {
    // SAFETY: All zeros is a valid `sockaddr_in6`.
    let mut addr: libc::sockaddr_in6 = unsafe { mem::zeroed() };
    addr.sin6_family = libc::AF_INET6 as libc::sa_family_t;
    addr.sin6_port = address.port().to_be();
    addr.sin6_flowinfo = address.flowinfo();
    addr.sin6_addr.s6_addr = address.ip().octets();
    addr.sin6_scope_id = address.scope_id();

    addr
}

/// The flags of the type of a socket that make it non-blocking and close-on-exec as it is made, on
/// the platforms where std makes its sockets close-on-exec so and libc has both flags.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "illumos",
    target_os = "solaris",
    target_os = "hurd",
    target_os = "cygwin",
))]
const TYPE_FLAGS: libc::c_int = libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
/// None elsewhere, where the socket is made close-on-exec and non-blocking once it is made.
#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "illumos",
    target_os = "solaris",
    target_os = "hurd",
    target_os = "cygwin",
)))]
const TYPE_FLAGS: libc::c_int = 0;
