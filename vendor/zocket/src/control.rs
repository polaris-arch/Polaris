//! Control messages, as `recvmsg(2)` and `sendmsg(2)` take them: the room for them, and the reading
//! and writing of them.

use std::{
    mem::MaybeUninit,
    os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
    ptr,
};

use libc::{c_int, c_uint, cmsghdr};

use crate::MAX_FDS;
#[cfg(any(target_os = "linux", target_os = "android"))]
use crate::{Gid, Pid, Uid, credentials::Credentials};

/// Writes the control messages of a send, of `fds` and of the credentials, to the start of
/// `buffer`: how many bytes of it they take, which is 0 for none.
///
/// The credentials are `credentials` on Linux and Android, which the caller checks to have a
/// process ID, and those of the process on FreeBSD and DragonFly if `own_credentials` is set.
///
/// # Panics
///
/// If `fds` are more than [`MAX_FDS`], which the caller checks.
pub(crate) fn write<const N: usize>(
    buffer: &mut Buffer<N>,
    fds: &[BorrowedFd<'_>],
    #[cfg(any(target_os = "linux", target_os = "android"))] credentials: Option<&Credentials>,
    #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))] own_credentials: bool,
) -> usize {
    const { assert!(N >= SEND_SPACE) };
    assert!(fds.len() <= MAX_FDS);

    let rights = (!fds.is_empty()).then(|| {
        (
            libc::SOL_SOCKET,
            libc::SCM_RIGHTS,
            fds.len() * size_of::<c_int>(),
        )
    });
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let credentials_message = credentials.map(|_| {
        (
            libc::SOL_SOCKET,
            libc::SCM_CREDENTIALS,
            size_of::<libc::ucred>(),
        )
    });
    // FreeBSD ignores the payload and makes one of its own, but DragonFly writes the credentials
    // over it, so it has to have room for them, as libdbus gives it.
    #[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
    let credentials_message = own_credentials.then_some((
        libc::SOL_SOCKET,
        libc::SCM_CREDS,
        size_of::<libc::cmsgcred>(),
    ));
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "freebsd",
        target_os = "dragonfly"
    )))]
    let credentials_message: Option<(c_int, c_int, usize)> = None;
    let len = rights.map_or(0, |(_, _, payload)| space(payload))
        + credentials_message.map_or(0, |(_, _, payload)| space(payload));
    let start = buffer.as_mut_ptr();
    // SAFETY: `len` is at most `SEND_SPACE`, which `buffer` has room for. The zeroes are the
    // padding of the messages, and the payload of those whose payload the kernel fills in.
    unsafe { ptr::write_bytes(start, 0, len) };

    let mut offset = 0;
    if let Some((level, kind, payload)) = rights {
        // SAFETY: The message takes `space(payload)` bytes from `offset` on, which `buffer` has
        // room for, as checked above.
        let data = unsafe { write_header(start.add(offset), level, kind, payload) };
        for (i, fd) in fds.iter().enumerate() {
            // SAFETY: The payload has room for a `c_int` for each of `fds`.
            unsafe { data.cast::<c_int>().add(i).write_unaligned(fd.as_raw_fd()) };
        }
        offset += space(payload);
    }
    if let Some((level, kind, payload)) = credentials_message {
        // SAFETY: As above, for the message after the file descriptors, which `len` counts.
        let data = unsafe { write_header(start.add(offset), level, kind, payload) };
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if let Some(credentials) = credentials {
            let ucred = libc::ucred {
                // The caller checks that the credentials have a process ID, and a `pid_t` holds any
                // `Pid`.
                pid: credentials.pid.map_or(0, |pid| pid.as_raw() as libc::pid_t),
                uid: credentials.uid.as_raw(),
                gid: credentials.gid.as_raw(),
            };
            // SAFETY: The payload has room for a `ucred`.
            unsafe { data.cast::<libc::ucred>().write_unaligned(ucred) };
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let _ = data;
        offset += space(payload);
    }
    debug_assert_eq!(offset, len);

    len
}

/// Writes the header of a control message with `payload` bytes at `at`, in zeroed memory with room
/// for the message, and aligned as a header: where its payload goes.
///
/// # Safety
///
/// `at` has to point to `space(payload)` writable, zeroed bytes, aligned as a [`cmsghdr`].
unsafe fn write_header(at: *mut u8, level: c_int, kind: c_int, payload: usize) -> *mut u8 {
    let header = at.cast::<cmsghdr>();
    // SAFETY: The caller makes sure that `header` points to room for a header, aligned as one. The
    // fields are written one by one, as some platforms pad the header with private fields.
    unsafe {
        (*header).cmsg_len = libc::CMSG_LEN(payload as c_uint) as _;
        (*header).cmsg_level = level;
        (*header).cmsg_type = kind;

        libc::CMSG_DATA(header)
    }
}

/// Reads the control messages that a read wrote to the buffer that `msg` points to, and takes
/// ownership of the file descriptors among them.
///
/// The file descriptors that come after one that the kernel dropped are closed, as are those of
/// the process of the sender, so that [`Read::fds`] are those that were sent, up to the first that
/// is missing.
///
/// # Safety
///
/// `msg` has to be what `recvmsg(2)` returned, with `msg_control` pointing to the control messages
/// that it wrote, `msg_controllen` bytes, and the file descriptors in them owned by nothing else.
pub(crate) unsafe fn read(msg: &libc::msghdr) -> Read {
    let mut read = Read::default();
    let start = msg.msg_control.cast::<u8>();
    // The length is a `usize` on some platforms, and a `socklen_t` on others.
    #[allow(clippy::unnecessary_cast)]
    let end = start.wrapping_add(msg.msg_controllen as usize);

    // SAFETY: The caller makes sure that `msg` holds what the kernel wrote.
    let mut header = unsafe { libc::CMSG_FIRSTHDR(msg) };
    while !header.is_null() {
        // SAFETY: `CMSG_FIRSTHDR` and `CMSG_NXTHDR` return headers that lie within
        // `msg_controllen` bytes from `start`, which the kernel wrote.
        let (level, kind, len) = unsafe {
            (
                (*header).cmsg_level,
                (*header).cmsg_type,
                (*header).cmsg_len as usize,
            )
        };
        // SAFETY: As above.
        let data = unsafe { libc::CMSG_DATA(header) }.cast_const();
        // The payload ends with the message, or with what the kernel wrote, if that ends before:
        // illumos and Solaris leave the length of a message as it was when they cut it short.
        let message_end = header.cast::<u8>().wrapping_add(len);
        let payload_end = if (message_end as usize) < (end as usize) {
            message_end
        } else {
            end
        };
        let payload = (payload_end as usize).saturating_sub(data as usize);

        match (level, kind) {
            (libc::SOL_SOCKET, libc::SCM_RIGHTS) => {
                for i in 0..payload / size_of::<c_int>() {
                    // SAFETY: The slot lies within the payload, which the kernel wrote.
                    let fd = unsafe { data.cast::<c_int>().add(i).read_unaligned() };
                    // SAFETY: The caller makes sure that the file descriptors that the kernel
                    // passed are owned by nothing else.
                    unsafe { read.take_fd(fd) };
                }
            }
            #[cfg(any(target_os = "linux", target_os = "android"))]
            (libc::SOL_SOCKET, libc::SCM_CREDENTIALS) if payload >= size_of::<libc::ucred>() => {
                // SAFETY: The payload holds a `ucred`, which the kernel wrote.
                let ucred = unsafe { data.cast::<libc::ucred>().read_unaligned() };
                read.credentials = Some(Credentials {
                    // The kernel gives 0 for a process that has no ID in the PID namespace of
                    // the receiver, which `Pid::from_raw` takes for none.
                    pid: u32::try_from(ucred.pid).ok().and_then(Pid::from_raw),
                    uid: Uid::from_raw(ucred.uid),
                    gid: Gid::from_raw(ucred.gid),
                });
            }
            // A file descriptor of the process, or of the thread, of the sender, which the kernel
            // passes along to a socket that asks for it, and which the crate hands out no more
            // than the rest of what it doesn't know.
            #[cfg(any(target_os = "linux", target_os = "android"))]
            (libc::SOL_SOCKET, SCM_PIDFD | SCM_PIDFD_THREAD) if payload >= size_of::<c_int>() => {
                // SAFETY: The payload holds a `c_int`, which the kernel wrote.
                let fd = unsafe { data.cast::<c_int>().read_unaligned() };
                // The kernel puts an error, as a negative number, in place of a file descriptor
                // that it can't make.
                if fd >= 0 {
                    // SAFETY: The kernel opened `fd` for this process, and nothing else owns it.
                    let _ = unsafe { OwnedFd::from_raw_fd(fd) };
                }
            }
            _ => (),
        }

        // SAFETY: As for `CMSG_FIRSTHDR` above.
        header = unsafe { libc::CMSG_NXTHDR(msg, header) };
    }

    read
}

/// What the control messages of a read held.
#[derive(Debug, Default)]
pub(crate) struct Read {
    /// The file descriptors, in the order that they were sent.
    pub(crate) fds: Vec<OwnedFd>,
    /// Whether the kernel dropped some of the file descriptors, as it tells in a slot of one.
    pub(crate) dropped: bool,
    /// The credentials of the sender.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(crate) credentials: Option<Credentials>,
}

impl Read {
    /// Takes ownership of `fd`, the next file descriptor that the kernel passed in a slot.
    ///
    /// # Safety
    ///
    /// `fd` has to be open for this process and owned by nothing else, unless it is negative.
    unsafe fn take_fd(&mut self, fd: c_int) {
        // The kernel puts an error, as a negative number, in place of a file descriptor that a
        // security module refuses the process, for a socket that asks for that
        // (`SO_RIGHTS_NOTRUNC`), and passes on the rest.
        if fd < 0 {
            self.dropped = true;

            return;
        }
        // SAFETY: The caller makes sure that nothing else owns `fd`.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        if self.dropped {
            // Those after one that is missing would take its place.
            return;
        }
        if RECV_FLAGS == 0 {
            set_cloexec(&fd);
        }

        self.fds.push(fd);
    }
}

/// Makes `fd` close-on-exec, on a platform that can't receive it so.
fn set_cloexec(fd: &OwnedFd) {
    // SAFETY: `fd` is open, and the call changes its flags alone. It fails only for a file
    // descriptor that is not open, so there is no error to tell.
    unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
}

/// Room for control messages, aligned as their headers are.
#[repr(C)]
pub(crate) union Buffer<const N: usize> {
    bytes: [MaybeUninit<u8>; N],
    _header: cmsghdr,
}

impl<const N: usize> Buffer<N> {
    pub(crate) fn new() -> Self {
        Self {
            bytes: [MaybeUninit::uninit(); N],
        }
    }

    /// The start of the room.
    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        ptr::from_mut(self).cast()
    }
}

/// The room for the control messages that a read takes: [`MAX_FDS`] file descriptors and, on Linux
/// and Android, the credentials of the sender and file descriptors of its process and of its
/// thread, which the kernel passes along to a socket that asks for them.
pub(crate) const RECV_SPACE: usize = space(MAX_FDS * size_of::<c_int>()) + RECV_EXTRA_SPACE;
#[cfg(any(target_os = "linux", target_os = "android"))]
const RECV_EXTRA_SPACE: usize = space(size_of::<libc::ucred>()) + 2 * space(size_of::<c_int>());
#[cfg(not(any(target_os = "linux", target_os = "android")))]
const RECV_EXTRA_SPACE: usize = 0;

/// The room for the control messages that a send writes: [`MAX_FDS`] file descriptors and the
/// credentials that go along on Linux, Android, FreeBSD and DragonFly.
pub(crate) const SEND_SPACE: usize = space(MAX_FDS * size_of::<c_int>()) + CREDENTIALS_SPACE;
#[cfg(any(target_os = "linux", target_os = "android"))]
const CREDENTIALS_SPACE: usize = space(size_of::<libc::ucred>());
#[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
const CREDENTIALS_SPACE: usize = space(size_of::<libc::cmsgcred>());
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "freebsd",
    target_os = "dragonfly"
)))]
const CREDENTIALS_SPACE: usize = 0;

/// The room that a control message with `payload` bytes takes, up to the next one.
pub(crate) const fn space(payload: usize) -> usize {
    // SAFETY: `CMSG_SPACE` only computes a size. The payloads of the crate fit in a `c_uint`.
    unsafe { libc::CMSG_SPACE(payload as c_uint) as usize }
}

/// The flags of every read: the file descriptors that come along are close-on-exec, where the
/// platform can receive them so.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "emscripten",
    target_os = "l4re",
    target_os = "fuchsia",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "illumos",
    target_os = "hurd",
    target_os = "cygwin",
))]
pub(crate) const RECV_FLAGS: c_int = libc::MSG_CMSG_CLOEXEC;
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "emscripten",
    target_os = "l4re",
    target_os = "fuchsia",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "illumos",
    target_os = "hurd",
    target_os = "cygwin",
)))]
pub(crate) const RECV_FLAGS: c_int = 0;

/// The flags of every send: a write to a peer that has gone away is an error rather than a signal,
/// where the platform has the flag for that.
#[cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "emscripten",
    target_os = "l4re",
    target_os = "fuchsia",
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "illumos",
    target_os = "solaris",
    target_os = "aix",
    target_os = "haiku",
    target_os = "hurd",
    target_os = "nto",
    target_os = "cygwin",
    target_os = "espidf",
    target_os = "horizon",
    target_os = "rtems",
))]
pub(crate) const SEND_FLAGS: c_int = libc::MSG_NOSIGNAL;
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "emscripten",
    target_os = "l4re",
    target_os = "fuchsia",
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "illumos",
    target_os = "solaris",
    target_os = "aix",
    target_os = "haiku",
    target_os = "hurd",
    target_os = "nto",
    target_os = "cygwin",
    target_os = "espidf",
    target_os = "horizon",
    target_os = "rtems",
)))]
pub(crate) const SEND_FLAGS: c_int = 0;

/// The type of the control message of a file descriptor of the process of the sender, which Linux
/// passes along to a socket with `SO_PASSPIDFD` set, from 6.5 on (`include/linux/socket.h` of the
/// kernel's sources), and which libc doesn't have.
#[cfg(any(target_os = "linux", target_os = "android"))]
const SCM_PIDFD: c_int = 4;
/// The type of the control message of a file descriptor of the thread of the sender, which Linux
/// passes along to a socket with `SO_PASSPIDFD_THREAD` set, from the release after 7.3 on
/// (`include/linux/socket.h` of the kernel's sources), and which libc doesn't have.
#[cfg(any(target_os = "linux", target_os = "android"))]
const SCM_PIDFD_THREAD: c_int = 5;
