//! The credentials of the peer of a socket.

#[cfg(target_os = "linux")]
use std::os::fd::{FromRawFd, OwnedFd};
use std::{io, os::fd::AsFd};

use crate::{Gid, Pid, Uid};

/// The credentials of the peer of the unix socket `socket`: those that the process at the other end
/// had as it connected, or as it made the pair of sockets.
///
/// | Platform | User and group | Process ID | Others |
/// |---|---|---|---|
/// | Linux | `SO_PEERCRED` | `SO_PEERCRED` | `SO_PEERPIDFD`, `SO_PEERGROUPS` |
/// | Android | `SO_PEERCRED` | `SO_PEERCRED` | |
/// | Apple's platforms | `getpeereid(3)` | `LOCAL_PEERPID`, until the peer closes its end | |
/// | FreeBSD | `getpeereid(3)` | `LOCAL_PEERCRED`, from FreeBSD 13 on | |
/// | DragonFly | `getpeereid(3)` | | |
/// | NetBSD | `getpeereid(3)` | `LOCAL_PEEREID` | |
/// | OpenBSD | `getpeereid(3)` | `SO_PEERCRED` | |
///
/// # Errors
///
/// The error of the calls, such as when `socket` is not a socket, or holds no credentials of a
/// peer: one that isn't connected, or a socket of datagrams that `connect(2)` connected, which
/// keeps none of its peer. That error is `ENOTCONN` ([`io::ErrorKind::NotConnected`]) or `EINVAL`,
/// depending on the platform and on the type of the socket, as `getpeereid(3)` has it. An
/// [`io::ErrorKind::Unsupported`] error on a platform that the table above doesn't list.
///
/// # Example
///
/// ```
/// use std::os::unix::net::UnixStream;
///
/// let (socket, _peer) = UnixStream::pair()?;
///
/// # // The platforms that the table above lists: the others fail the call.
/// # #[cfg(any(
/// #     target_os = "linux",
/// #     target_os = "android",
/// #     target_vendor = "apple",
/// #     target_os = "freebsd",
/// #     target_os = "dragonfly",
/// #     target_os = "netbsd",
/// #     target_os = "openbsd",
/// # ))]
/// # {
/// let credentials = zocket::peer_credentials(&socket)?;
/// // The peer is this process, which made the pair.
/// if let Some(pid) = credentials.pid {
///     assert_eq!(pid.as_raw(), std::process::id());
/// }
/// # }
/// # Ok::<(), std::io::Error>(())
/// ```
pub fn peer_credentials(socket: impl AsFd) -> io::Result<PeerCredentials> {
    imp::peer_credentials(socket.as_fd())
}

/// The credentials of the peer of a unix socket: see [`peer_credentials`].
#[derive(Debug)]
#[non_exhaustive]
pub struct PeerCredentials {
    /// The effective ID of the user.
    pub uid: Uid,
    /// The effective ID of the group.
    pub gid: Gid,
    /// The ID of the process, where the platform tells it, and the process has one in the PID
    /// namespace of the caller. Apple's platforms tell it only until the peer closes its end.
    pub pid: Option<Pid>,
    /// A file descriptor of the process (a pidfd), from Linux 6.5 on, where the kernel has one to
    /// give: before Linux 6.16, it has none for a process that has exited.
    ///
    /// It refers to the process for as long as it is open, whereas its ID may name another process
    /// once it has exited.
    ///
    /// This field is only available on Linux.
    #[cfg(target_os = "linux")]
    pub pidfd: Option<OwnedFd>,
    /// The supplementary groups of the process, from Linux 4.13 on.
    ///
    /// This field is only available on Linux.
    #[cfg(target_os = "linux")]
    pub groups: Option<Vec<Gid>>,
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    use std::{io, os::fd::BorrowedFd};

    #[cfg(target_os = "linux")]
    use super::{FromRawFd, OwnedFd};
    use super::{Gid, PeerCredentials, Uid, pid};
    use crate::{SocketType, options::getsockopt};

    pub(super) fn peer_credentials(socket: BorrowedFd<'_>) -> io::Result<PeerCredentials> {
        // SAFETY: The option is a `ucred`, a struct of integers.
        let ucred: libc::ucred =
            unsafe { getsockopt(socket, libc::SOL_SOCKET, libc::SO_PEERCRED) }?;
        // Where the socket holds no credentials of a peer, the kernel tells a user ID of -1, which
        // no process has, rather than fail.
        if ucred.uid == libc::uid_t::MAX {
            return Err(no_peer(socket));
        }

        Ok(PeerCredentials {
            uid: Uid::from_raw(ucred.uid),
            gid: Gid::from_raw(ucred.gid),
            pid: pid(ucred.pid),
            #[cfg(target_os = "linux")]
            pidfd: peer_pidfd(socket)?,
            #[cfg(target_os = "linux")]
            groups: peer_groups(socket)?,
        })
    }

    /// The error for `socket`, which holds no credentials of a peer, as FreeBSD's `getpeereid(3)`
    /// has it: `ENOTCONN` for a socket that connects to its peer, such as a stream socket, which
    /// isn't connected then, and `EINVAL` for a socket of datagrams.
    fn no_peer(socket: BorrowedFd<'_>) -> io::Error {
        let errno = match crate::socket_type(socket).ok() {
            Some(SocketType::STREAM | SocketType::SEQPACKET) => libc::ENOTCONN,
            _ => libc::EINVAL,
        };

        io::Error::from_raw_os_error(errno)
    }

    /// A file descriptor of the process of the peer of `socket`, from `SO_PEERPIDFD`.
    #[cfg(target_os = "linux")]
    fn peer_pidfd(socket: BorrowedFd<'_>) -> io::Result<Option<OwnedFd>> {
        // SAFETY: The option is a `c_int`.
        match unsafe { getsockopt::<libc::c_int>(socket, libc::SOL_SOCKET, libc::SO_PEERPIDFD) } {
            // SAFETY: The kernel opened `pidfd` for this process, close-on-exec, and nothing else
            // owns it.
            Ok(pidfd) if pidfd >= 0 => Ok(Some(unsafe { OwnedFd::from_raw_fd(pidfd) })),
            Ok(_) => Ok(None),
            // The kernel may have no file descriptor to give, which leaves it out: one older than
            // 6.5 has no such option (ENOPROTOOPT), and one older than 6.16 has none for a process
            // that has exited (EINVAL or ESRCH).
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(libc::ENOPROTOOPT | libc::EINVAL | libc::ESRCH)
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// The supplementary groups of the process of the peer of `socket`, from `SO_PEERGROUPS`: none
    /// if the kernel is older than 4.13, which has no such option.
    ///
    /// The kernel writes them to a buffer on the stack, from where they are copied to a vector of
    /// their size: the lookup allocates once, and not at all for a peer with no supplementary
    /// groups. Only a peer with more groups than the buffer holds gets a buffer on the heap.
    #[cfg(target_os = "linux")]
    fn peer_groups(socket: BorrowedFd<'_>) -> io::Result<Option<Vec<Gid>>> {
        let mut buffer = [0; STACK_GROUPS];
        let count = match read_peer_groups(socket, &mut buffer) {
            Ok(count) => count,
            Err(e) if e.raw_os_error() == Some(libc::ENOPROTOOPT) => return Ok(None),
            Err(e) => return Err(e),
        };
        if count > buffer.len() {
            return peer_groups_on_heap(socket, count).map(Some);
        }

        Ok(Some(
            buffer[..count].iter().copied().map(Gid::from_raw).collect(),
        ))
    }

    /// The supplementary groups of the process of the peer of `socket`, read into a buffer on the
    /// heap with room for `count` groups, which grows until they all fit.
    #[cfg(target_os = "linux")]
    fn peer_groups_on_heap(socket: BorrowedFd<'_>, count: usize) -> io::Result<Vec<Gid>> {
        let mut groups = vec![0; count];
        loop {
            let count = read_peer_groups(socket, &mut groups)?;
            if count <= groups.len() {
                groups.truncate(count);

                return Ok(groups.into_iter().map(Gid::from_raw).collect());
            }
            groups.resize(count, 0);
        }
    }

    /// Reads the supplementary groups of the peer of `socket` into `groups`: how many groups the
    /// peer has. If `groups` has no room for them all, it reads none of them, and the count is
    /// larger than the room.
    #[cfg(target_os = "linux")]
    fn read_peer_groups(socket: BorrowedFd<'_>, groups: &mut [libc::gid_t]) -> io::Result<usize> {
        use std::os::fd::AsRawFd;

        let room = size_of_val(groups);
        let mut len = libc::socklen_t::try_from(room).unwrap_or(libc::socklen_t::MAX);
        // SAFETY: `groups` has room for the `len` bytes that the call writes at most, and `socket`
        // stays open for as long as the call lasts.
        let ret = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERGROUPS,
                groups.as_mut_ptr().cast(),
                &mut len,
            )
        };
        // The kernel tells the size of the groups, whether they fit or not.
        let count = usize::try_from(len).unwrap_or(usize::MAX) / size_of::<libc::gid_t>();
        if ret == 0 {
            return Ok(count);
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::ERANGE) if count > groups.len() => Ok(count),
            _ => Err(e),
        }
    }

    /// How many groups the buffer on the stack that [`peer_groups`] reads them into has room for.
    ///
    /// Linux allows a process up to `NGROUPS_MAX` groups, 65536, but most users are in a few, and a
    /// buffer for 128 takes 512 bytes.
    #[cfg(target_os = "linux")]
    const STACK_GROUPS: usize = 128;

    #[cfg(all(test, target_os = "linux"))]
    mod tests {
        use std::{
            os::{fd::AsFd, unix::net::UnixStream},
            sync::mpsc,
            thread,
            time::Duration,
        };

        use super::{peer_groups, peer_groups_on_heap};

        /// The lookup of the groups of a peer on the heap reads them all, as the one on the stack
        /// does, whatever room its buffer has at first: with too little, it grows the buffer to fit
        /// them, rather than ask for them again and again with the same buffer.
        ///
        /// The lookup starts with room for each number of groups from none to one more than the
        /// peer has. The peer of a socket of a pair is this process, which made the pair, so where
        /// this process has two groups or more, as the user that CI runs the tests as has, some of
        /// the lookups grow their buffer.
        #[test]
        fn the_buffer_of_the_groups_grows_to_fit_them_all() {
            let (socket, _peer) = UnixStream::pair().unwrap();
            let groups = peer_groups(socket.as_fd()).unwrap().unwrap();
            let rooms = 0..=groups.len() + 1;
            let (sender, receiver) = mpsc::channel();
            // The lookups run on a thread of their own, so that one that never ends fails the test.
            thread::spawn({
                let rooms = rooms.clone();
                move || {
                    for room in rooms {
                        let found = peer_groups_on_heap(socket.as_fd(), room).unwrap();
                        sender.send(found).unwrap();
                    }
                }
            });

            for room in rooms {
                let found = receiver
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap_or_else(|_| panic!("the lookup with room for {room} never ended"));
                assert_eq!(
                    found, groups,
                    "the groups found with room for {room} at first"
                );
            }
        }
    }
}

#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
))]
mod imp {
    use std::{io, os::fd::BorrowedFd};

    use super::{PeerCredentials, Pid, getpeereid};

    pub(super) fn peer_credentials(socket: BorrowedFd<'_>) -> io::Result<PeerCredentials> {
        let (uid, gid) = getpeereid(socket)?;

        Ok(PeerCredentials {
            uid,
            gid,
            pid: peer_pid(socket)?,
        })
    }

    #[cfg(target_vendor = "apple")]
    fn peer_pid(socket: BorrowedFd<'_>) -> io::Result<Option<Pid>> {
        // SAFETY: The option is a `pid_t`.
        match unsafe { crate::options::getsockopt(socket, libc::SOL_LOCAL, libc::LOCAL_PEERPID) } {
            Ok(pid) => Ok(super::pid(pid)),
            // The socket tells the process of its peer only while it is connected to it, whereas
            // `getpeereid(3)` tells the user and the group from what the socket kept of them.
            Err(e) if e.raw_os_error() == Some(libc::ENOTCONN) => Ok(None),
            Err(e) => Err(e),
        }
    }

    #[cfg(target_os = "freebsd")]
    fn peer_pid(socket: BorrowedFd<'_>) -> io::Result<Option<Pid>> {
        // SAFETY: The option is an `xucred`, a struct of integers and of a union of an integer and
        // a pointer, which is never read as one.
        let xucred: libc::xucred =
            unsafe { crate::options::getsockopt(socket, libc::SOL_LOCAL, libc::LOCAL_PEERCRED) }?;
        if xucred.cr_version != libc::XUCRED_VERSION {
            return Ok(None);
        }
        // FreeBSD 13 holds the process ID where it held nothing before, which it zeroed.
        // SAFETY: Any bytes make a valid `pid_t`.
        let pid = unsafe { xucred.cr_pid__c_anonymous_union.cr_pid };

        Ok(super::pid(pid))
    }

    #[cfg(target_os = "dragonfly")]
    fn peer_pid(_socket: BorrowedFd<'_>) -> io::Result<Option<Pid>> {
        // DragonFly tells no process ID of the peer of a socket.
        Ok(None)
    }

    #[cfg(target_os = "netbsd")]
    fn peer_pid(socket: BorrowedFd<'_>) -> io::Result<Option<Pid>> {
        // NetBSD has no name for the level of the options of unix sockets, which is 0.
        // SAFETY: The option is an `unpcbid`, a struct of integers.
        let unpcbid: libc::unpcbid =
            unsafe { crate::options::getsockopt(socket, 0, libc::LOCAL_PEEREID) }?;

        Ok(super::pid(unpcbid.unp_pid))
    }

    #[cfg(target_os = "openbsd")]
    fn peer_pid(socket: BorrowedFd<'_>) -> io::Result<Option<Pid>> {
        // SAFETY: The option is a `sockpeercred`, a struct of integers.
        let cred: libc::sockpeercred =
            unsafe { crate::options::getsockopt(socket, libc::SOL_SOCKET, libc::SO_PEERCRED) }?;

        Ok(super::pid(cred.pid))
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
)))]
mod imp {
    use std::{io, os::fd::BorrowedFd};

    use super::PeerCredentials;

    pub(super) fn peer_credentials(_socket: BorrowedFd<'_>) -> io::Result<PeerCredentials> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the platform tells no credentials of the peer of a socket",
        ))
    }

    #[cfg(test)]
    mod tests {
        use std::{io, os::unix::net::UnixStream};

        /// Where the platform tells no credentials of the peer of a socket, the call fails, with
        /// an error that says so, even for a socket of a pair, which has a peer.
        #[test]
        fn credentials_of_a_peer_are_unsupported() {
            let (socket, _peer) = UnixStream::pair().unwrap();

            let e = crate::peer_credentials(&socket).unwrap_err();

            assert_eq!(e.kind(), io::ErrorKind::Unsupported, "{e}");
        }
    }
}

/// The ID of a process, as the kernel tells it: 0 for a process that has no ID in the PID namespace
/// of the caller, which names no process.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
))]
fn pid(pid: libc::pid_t) -> Option<Pid> {
    u32::try_from(pid).ok().and_then(Pid::from_raw)
}

/// The effective IDs of the user and of the group of the peer of `socket`, from `getpeereid(3)`.
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
))]
fn getpeereid(socket: std::os::fd::BorrowedFd<'_>) -> io::Result<(Uid, Gid)> {
    use std::os::fd::AsRawFd;

    let (mut uid, mut gid) = (0, 0);
    // SAFETY: `uid` and `gid` are valid for the writes of the call, and `socket` stays open for as
    // long as it lasts.
    let ret = unsafe { libc::getpeereid(socket.as_raw_fd(), &mut uid, &mut gid) };
    if ret < 0 {
        return Err(io::Error::last_os_error());
    }

    Ok((Uid::from_raw(uid), Gid::from_raw(gid)))
}
