//! The address of a unix socket, as the kernel takes it.

use std::{
    io, mem,
    os::unix::{ffi::OsStrExt, net::SocketAddr},
};

/// The `sockaddr_un` of `address`, as std builds it, and its length, for `sendmsg(2)` and
/// `connect(2)`.
///
/// # Errors
///
/// An [`io::ErrorKind::InvalidInput`] error if `address` is unnamed, or names a path that leaves no
/// room for a nul byte after it.
pub(crate) fn sockaddr_un(
    address: &SocketAddr,
) -> io::Result<(libc::sockaddr_un, libc::socklen_t)> {
    // SAFETY: All zeros is a valid `sockaddr_un`.
    let mut addr: libc::sockaddr_un = unsafe { mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let offset = mem::offset_of!(libc::sockaddr_un, sun_path);

    if let Some(path) = address.as_pathname() {
        let path = path.as_os_str().as_bytes();
        // The path is nul-terminated, in zeroed memory.
        if path.len() >= addr.sun_path.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the path of the address leaves no room for a nul byte",
            ));
        }
        for (to, &from) in addr.sun_path.iter_mut().zip(path) {
            *to = from as libc::c_char;
        }
        // QNX counts no nul byte in the length, as std doesn't there.
        let nul = usize::from(cfg!(not(target_os = "nto")));

        return Ok((addr, (offset + path.len() + nul) as libc::socklen_t));
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        #[cfg(target_os = "android")]
        use std::os::android::net::SocketAddrExt;
        #[cfg(target_os = "linux")]
        use std::os::linux::net::SocketAddrExt;

        if let Some(name) = address.as_abstract_name() {
            // The name of an abstract address follows a nul byte, and has none after it.
            if name.len() >= addr.sun_path.len() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the abstract name of the address is too long",
                ));
            }
            for (to, &from) in addr.sun_path[1..].iter_mut().zip(name) {
                *to = from as libc::c_char;
            }

            return Ok((addr, (offset + 1 + name.len()) as libc::socklen_t));
        }
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "an unnamed address names no socket",
    ))
}
