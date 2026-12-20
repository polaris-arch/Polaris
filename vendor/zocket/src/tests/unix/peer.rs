//! The credentials of the peer of a socket, on the platforms that tell them.
#![cfg(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
))]

use std::{
    io,
    os::{
        fd::OwnedFd,
        unix::net::{UnixDatagram, UnixStream},
    },
};

use super::{TempDir, pipe};
use crate::peer_credentials;

/// The credentials of the peer of a socket that this process made a pair of are its own.
#[test]
fn credentials_of_a_peer() {
    let (socket, _peer) = UnixStream::pair().unwrap();

    let credentials = peer_credentials(&socket).unwrap();

    // SAFETY: The calls have no preconditions.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    assert_eq!(credentials.uid.as_raw(), uid);
    assert_eq!(credentials.gid.as_raw(), gid);
    #[cfg(not(target_os = "dragonfly"))]
    assert_eq!(
        credentials.pid.map(|pid| pid.as_raw()),
        Some(std::process::id())
    );
    #[cfg(target_os = "linux")]
    {
        let groups = credentials.groups.unwrap().into_iter();
        let mut groups: Vec<_> = groups.map(|gid| gid.as_raw()).collect();
        groups.sort_unstable();
        assert_eq!(groups, own_groups());
    }
}

/// The credentials of the peer of a socket outlast the peer's end of it, but for the ID of its
/// process on Apple's platforms, which tell it only while the peer is connected.
#[test]
fn credentials_of_a_peer_that_closed_its_end() {
    let socket = {
        let (socket, _peer) = UnixStream::pair().unwrap();

        socket
    };

    let credentials = peer_credentials(&socket).unwrap();

    // SAFETY: The calls have no preconditions.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    assert_eq!(credentials.uid.as_raw(), uid);
    assert_eq!(credentials.gid.as_raw(), gid);
    #[cfg(not(any(target_vendor = "apple", target_os = "dragonfly")))]
    assert_eq!(
        credentials.pid.map(|pid| pid.as_raw()),
        Some(std::process::id())
    );
    #[cfg(target_vendor = "apple")]
    assert_eq!(credentials.pid, None);
}

/// On Linux, the file descriptor of the process of the peer refers to that process.
#[cfg(target_os = "linux")]
#[test]
fn the_pidfd_of_a_peer_is_its_process() {
    use std::os::fd::AsRawFd;

    use super::is_cloexec;

    let (socket, _peer) = UnixStream::pair().unwrap();

    let credentials = peer_credentials(&socket).unwrap();

    // Linux before 6.5 has no file descriptor to give.
    let Some(pidfd) = credentials.pidfd else {
        return;
    };
    let status = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd()));
    let pid = status
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .map(|pid| pid.trim().to_owned());
    assert_eq!(pid, Some(std::process::id().to_string()));
    assert!(is_cloexec(&pidfd));
}

/// A file descriptor that is not a socket has no peer to tell the credentials of.
#[test]
fn a_descriptor_that_is_no_socket_has_no_peer() {
    let fd = pipe();

    let e = peer_credentials(&fd).unwrap_err();

    assert_eq!(e.raw_os_error(), Some(libc::ENOTSOCK), "{e}");
}

/// A socket that isn't connected holds no credentials of a peer, nor does a socket of datagrams
/// that `connect(2)` connected, which keeps none of its peer: there are none to tell, where Linux
/// tells a user and a group of -1.
#[test]
fn a_socket_with_no_peer_has_no_credentials() {
    let e = peer_credentials(unconnected_stream()).unwrap_err();
    // NetBSD fails with EINVAL whatever the type of the socket.
    #[cfg(not(target_os = "netbsd"))]
    assert_eq!(e.raw_os_error(), Some(libc::ENOTCONN), "{e}");
    #[cfg(target_os = "netbsd")]
    assert_eq!(e.raw_os_error(), Some(libc::EINVAL), "{e}");

    let dir = TempDir::new();
    let path = dir.0.join("socket");
    let _server = UnixDatagram::bind(&path).unwrap();
    let client = UnixDatagram::unbound().unwrap();
    client.connect(&path).unwrap();
    let e = peer_credentials(&client).unwrap_err();
    // OpenBSD fails with ENOTCONN whatever the type of the socket.
    #[cfg(not(target_os = "openbsd"))]
    assert_eq!(e.raw_os_error(), Some(libc::EINVAL), "{e}");
    #[cfg(target_os = "openbsd")]
    assert_eq!(e.raw_os_error(), Some(libc::ENOTCONN), "{e}");
}

/// On Linux, the supplementary groups of this process, in ascending order.
#[cfg(target_os = "linux")]
fn own_groups() -> Vec<u32> {
    // SAFETY: A count of 0 asks for the count of the groups alone.
    let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    let mut groups = vec![0; usize::try_from(count).unwrap()];
    // SAFETY: `groups` has room for `count` groups.
    let count = unsafe { libc::getgroups(count, groups.as_mut_ptr()) };
    groups.truncate(usize::try_from(count).unwrap());
    groups.sort_unstable();

    groups
}

/// A stream socket that isn't connected, which std doesn't make.
fn unconnected_stream() -> OwnedFd {
    use std::os::fd::FromRawFd;

    // SAFETY: The call has no preconditions.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    assert!(fd >= 0, "{}", io::Error::last_os_error());

    // SAFETY: The call opened `fd` for this process, and nothing else owns it.
    unsafe { OwnedFd::from_raw_fd(fd) }
}
