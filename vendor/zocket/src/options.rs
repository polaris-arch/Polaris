//! Socket options: the type of a socket, and on Linux and Android its domain and whether it is
//! listening.

use std::{
    fmt, io,
    mem::MaybeUninit,
    os::fd::{AsFd, AsRawFd, BorrowedFd},
};

/// The type of `socket` (`SO_TYPE`).
///
/// # Errors
///
/// The error of the call, which fails if the file descriptor is not a socket.
///
/// # Example
///
/// ```
/// use std::os::unix::net::{UnixDatagram, UnixStream};
///
/// use zocket::SocketType;
///
/// let (stream, _) = UnixStream::pair()?;
/// assert_eq!(zocket::socket_type(&stream)?, SocketType::STREAM);
///
/// let (datagrams, _) = UnixDatagram::pair()?;
/// assert_eq!(zocket::socket_type(&datagrams)?, SocketType::DGRAM);
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn socket_type(socket: impl AsFd) -> io::Result<SocketType> {
    // SAFETY: The option is a `c_int`.
    unsafe { getsockopt::<libc::c_int>(socket.as_fd(), libc::SOL_SOCKET, libc::SO_TYPE) }
        .map(SocketType)
}

/// The domain of `socket` (`SO_DOMAIN`): the family of its addresses.
///
/// # Errors
///
/// The error of the call, which fails if the file descriptor is not a socket.
///
/// # Example
///
/// ```
/// use std::{
///     net::{Ipv4Addr, TcpListener},
///     os::unix::net::UnixStream,
/// };
///
/// use zocket::Domain;
///
/// let (stream, _) = UnixStream::pair()?;
/// assert_eq!(zocket::socket_domain(&stream)?, Domain::UNIX);
///
/// let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
/// assert_eq!(zocket::socket_domain(&listener)?, Domain::INET);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn socket_domain(socket: impl AsFd) -> io::Result<Domain> {
    // SAFETY: The option is a `c_int`.
    unsafe { getsockopt::<libc::c_int>(socket.as_fd(), libc::SOL_SOCKET, libc::SO_DOMAIN) }
        .map(Domain)
}

/// Whether `socket` is listening for connections (`SO_ACCEPTCONN`), as `listen(2)` makes it.
///
/// # Errors
///
/// The error of the call, which fails if the file descriptor is not a socket.
///
/// # Example
///
/// ```
/// use std::net::{Ipv4Addr, TcpListener, TcpStream};
///
/// let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
/// assert!(zocket::is_listening(&listener)?);
///
/// let stream = TcpStream::connect(listener.local_addr()?)?;
/// assert!(!zocket::is_listening(&stream)?);
/// # Ok::<(), std::io::Error>(())
/// ```
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn is_listening(socket: impl AsFd) -> io::Result<bool> {
    // SAFETY: The option is a `c_int`.
    unsafe { getsockopt::<libc::c_int>(socket.as_fd(), libc::SOL_SOCKET, libc::SO_ACCEPTCONN) }
        .map(|listening| listening != 0)
}

/// The type of a socket, such as [`SocketType::STREAM`]: how the bytes go over it.
///
/// Its [`Debug`](fmt::Debug) output is the name that the C library gives it, such as
/// `SOCK_STREAM`, or its number for a type that has no constant here.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SocketType(i32);

impl SocketType {
    /// A stream of bytes, over a connection (`SOCK_STREAM`).
    pub const STREAM: Self = Self(libc::SOCK_STREAM);
    /// Datagrams, each on its own (`SOCK_DGRAM`).
    pub const DGRAM: Self = Self(libc::SOCK_DGRAM);
    /// Datagrams in order, over a connection (`SOCK_SEQPACKET`).
    pub const SEQPACKET: Self = Self(libc::SOCK_SEQPACKET);

    /// The socket type `raw`, as the C library numbers it.
    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }

    /// The type, as the C library numbers it.
    pub const fn as_raw(self) -> i32 {
        self.0
    }
}

impl fmt::Debug for SocketType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match *self {
            Self::STREAM => "SOCK_STREAM",
            Self::DGRAM => "SOCK_DGRAM",
            Self::SEQPACKET => "SOCK_SEQPACKET",
            Self(raw) => return write!(f, "{raw}"),
        };

        f.write_str(name)
    }
}

/// The domain of a socket, such as [`Domain::UNIX`]: the family of its addresses.
///
/// Its [`Debug`](fmt::Debug) output is the name that the C library gives it, such as `AF_UNIX`, or
/// its number for a domain that has no constant here.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Domain(i32);

#[cfg(any(target_os = "linux", target_os = "android"))]
impl Domain {
    /// Unix sockets, addressed by a path or an abstract name (`AF_UNIX`).
    pub const UNIX: Self = Self(libc::AF_UNIX);
    /// IPv4 (`AF_INET`).
    pub const INET: Self = Self(libc::AF_INET);
    /// IPv6 (`AF_INET6`).
    pub const INET6: Self = Self(libc::AF_INET6);

    /// The domain `raw`, as the C library numbers it.
    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }

    /// The domain, as the C library numbers it.
    pub const fn as_raw(self) -> i32 {
        self.0
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
impl fmt::Debug for Domain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match *self {
            Self::UNIX => "AF_UNIX",
            Self::INET => "AF_INET",
            Self::INET6 => "AF_INET6",
            Self(raw) => return write!(f, "{raw}"),
        };

        f.write_str(name)
    }
}

/// The value of the option `name` at `level` of `socket`.
///
/// # Safety
///
/// `T` has to be the type of the option, or one that holds more of it than the kernel writes, of
/// which any bytes, zeroes included, are a valid value.
pub(crate) unsafe fn getsockopt<T>(
    socket: BorrowedFd<'_>,
    level: libc::c_int,
    name: libc::c_int,
) -> io::Result<T> {
    let mut value = MaybeUninit::<T>::zeroed();
    let mut len = size_of::<T>() as libc::socklen_t;
    // SAFETY: `value` has room for the `len` bytes that the call writes at most, and `socket` stays
    // open for as long as the call lasts.
    let ret = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            level,
            name,
            value.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if ret < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `value` was zeroed, the kernel wrote a `T` over it, or part of one, and the caller
    // makes sure that any bytes make a valid `T`.
    Ok(unsafe { value.assume_init() })
}
