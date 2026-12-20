//! Reads and writes of sockets, with what goes along with their bytes, end to end.

use std::{
    io::{self, IoSlice},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{
            fs::MetadataExt,
            net::{UnixDatagram, UnixStream},
        },
    },
};

use super::is_cloexec;
use crate::{MAX_FDS, recvmsg, sendmsg, sendmsg_to};

mod connect;
mod options;
mod peer;

/// The bytes of all the buffers of a send come out in order, with the file descriptors that went
/// along, in the order that they were sent.
#[test]
fn file_descriptors_go_along_with_the_bytes() {
    let (client, server) = UnixStream::pair().unwrap();
    let (first, second) = (pipe(), pipe());

    let bufs = [IoSlice::new(b"he"), IoSlice::new(b"llo")];
    let sent = sendmsg(&client, &bufs, &[first.as_fd(), second.as_fd()]).unwrap();
    assert_eq!(sent, 5);
    let sent = sendmsg(&client, &[IoSlice::new(b", world")], &[]).unwrap();
    assert_eq!(sent, 7);

    let mut buffer = [0; 5];
    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"hello");
    let inodes: Vec<_> = received.fds.iter().map(inode).collect();
    assert_eq!(inodes, [inode(&first), inode(&second)]);
    assert!(!received.truncated);
    assert!(!received.control_truncated);
    let mut buffer = [0; 16];
    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b", world");
    assert!(received.fds.is_empty());
}

/// The file descriptors that a read receives are close-on-exec, whatever they were in the sender.
#[test]
fn received_file_descriptors_are_close_on_exec() {
    let (client, server) = UnixStream::pair().unwrap();
    let fd = pipe();
    set_cloexec(&fd, false);

    sendmsg(&client, &[IoSlice::new(b"x")], &[fd.as_fd()]).unwrap();
    let received = recvmsg(&server, &mut [0; 1]).unwrap();

    assert_eq!(received.fds.len(), 1);
    assert!(is_cloexec(&received.fds[0]));
}

/// A datagram longer than the buffer of a read is truncated, and the rest of it lost, whereas the
/// bytes of a stream that don't fit wait for the next read.
#[test]
fn a_read_truncates_datagrams_alone() {
    let (client, server) = UnixDatagram::pair().unwrap();
    sendmsg(&client, &[IoSlice::new(b"hello")], &[]).unwrap();
    sendmsg(&client, &[IoSlice::new(b"words")], &[]).unwrap();

    let mut buffer = [0; 4];
    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"hell");
    assert!(received.truncated);
    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"word");
    assert!(received.truncated);

    let (client, server) = UnixStream::pair().unwrap();
    sendmsg(&client, &[IoSlice::new(b"hello")], &[]).unwrap();

    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"hell");
    assert!(!received.truncated);
    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"o");
    assert!(!received.truncated);
}

/// A read fails with `WouldBlock` on a non-blocking socket that has nothing to read, and is 0
/// bytes once the peer closed its end.
#[test]
fn a_read_waits_only_as_the_socket_does() {
    let server = {
        let (_client, server) = UnixStream::pair().unwrap();
        server.set_nonblocking(true).unwrap();

        let e = recvmsg(&server, &mut [0; 16]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::WouldBlock);

        server
    };

    let received = recvmsg(&server, &mut [0; 16]).unwrap();
    assert_eq!(received.len, 0);
    assert!(received.fds.is_empty());
}

/// On Linux, a read of a stream socket fails with `ECONNRESET` once the peer closed its end with
/// bytes that it was sent unread, which is the end of the input too, as all that the peer sent was
/// read before it.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_stream_peer_that_closed_with_bytes_unread_is_the_end_of_the_input() {
    let client = {
        let (client, server) = UnixStream::pair().unwrap();
        sendmsg(&client, &[IoSlice::new(b"unread")], &[]).unwrap();
        sendmsg(&server, &[IoSlice::new(b"last")], &[]).unwrap();

        client
    };

    let mut buffer = [0; 16];
    let received = recvmsg(&client, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"last");
    let received = recvmsg(&client, &mut buffer).unwrap();
    assert_eq!(received.len, 0);
    assert!(received.fds.is_empty());
}

/// On Linux, a read of a socket of datagrams in sequence fails with `ECONNRESET` once the peer
/// closed its end with datagrams that it was sent unread, before the datagrams that the peer sent,
/// which the reads after it take: that is no end of the input.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_reset_comes_before_the_datagrams_of_the_peer() {
    let socket = {
        let (peer, socket) = seqpacket_pair();
        sendmsg(&peer, &[IoSlice::new(b"one")], &[]).unwrap();
        sendmsg(&peer, &[IoSlice::new(b"two")], &[]).unwrap();
        sendmsg(&socket, &[IoSlice::new(b"unread")], &[]).unwrap();

        socket
    };

    let mut buffer = [0; 16];
    let e = recvmsg(&socket, &mut buffer).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
    let received = recvmsg(&socket, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"one");
    let received = recvmsg(&socket, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"two");
    let received = recvmsg(&socket, &mut buffer).unwrap();
    assert_eq!(received.len, 0);
}

/// A write to a peer that closed its end fails with `EPIPE`, and raises no `SIGPIPE`, which ends a
/// process that doesn't ignore it.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn a_write_to_a_peer_that_closed_its_end_raises_no_sigpipe() {
    use std::{mem::MaybeUninit, ptr};

    // The thread blocks `SIGPIPE`, so that a `SIGPIPE` that the write raises stays pending on it,
    // where `sigpending` finds it: the test harness ignores the signal, but Linux ignores no signal
    // that is blocked.
    std::thread::spawn(|| {
        let sigpipe = signal_set(libc::SIGPIPE);
        // SAFETY: `sigpipe` is a set that `sigemptyset` initialized, and the old mask isn't asked
        // for.
        let ret = unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, &sigpipe, ptr::null_mut()) };
        assert_eq!(ret, 0);

        // The peer's end is dropped at the end of the statement.
        let (client, _) = UnixStream::pair().unwrap();
        let e = sendmsg(&client, &[IoSlice::new(b"x")], &[]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);

        let mut pending = MaybeUninit::<libc::sigset_t>::uninit();
        // SAFETY: `pending` has room for a set, which `sigpending` fills.
        assert_eq!(unsafe { libc::sigpending(pending.as_mut_ptr()) }, 0);
        // SAFETY: `sigpending` filled the set above.
        let pending = unsafe { pending.assume_init() };
        // SAFETY: `pending` is a set that `sigpending` filled.
        let raised = unsafe { libc::sigismember(&pending, libc::SIGPIPE) } == 1;
        if raised {
            // Take the signal, so that the thread doesn't end with it pending.
            let at_once = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: `sigpipe` and `at_once` are initialized, and the information on the signal
            // isn't asked for.
            unsafe { libc::sigtimedwait(&sigpipe, ptr::null_mut(), &at_once) };
        }
        assert!(!raised, "the write raised `SIGPIPE`");
    })
    .join()
    .unwrap();
}

/// A send of more file descriptors than a read has room for fails, and sends nothing.
#[test]
fn a_send_takes_no_more_file_descriptors_than_a_read_has_room_for() {
    let (client, server) = UnixStream::pair().unwrap();
    server.set_nonblocking(true).unwrap();
    let fd = pipe();

    let fds = vec![fd.as_fd(); MAX_FDS + 1];
    let e = sendmsg(&client, &[IoSlice::new(b"x")], &fds).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);

    let e = recvmsg(&server, &mut [0; 16]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
}

/// A send of file descriptors with no bytes for them to go along with fails, and sends nothing,
/// whereas one of no bytes alone sends what the socket makes of it: a stream socket nothing, and a
/// socket of datagrams a datagram of no bytes.
#[test]
fn file_descriptors_go_along_with_bytes_alone() {
    let fd = pipe();
    let (client, server) = UnixStream::pair().unwrap();
    server.set_nonblocking(true).unwrap();

    let e = sendmsg(&client, &[], &[fd.as_fd()]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    let e = sendmsg(&client, &[IoSlice::new(&[])], &[fd.as_fd()]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(sendmsg(&client, &[], &[]).unwrap(), 0);

    let e = recvmsg(&server, &mut [0; 16]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::WouldBlock);

    let (client, server) = UnixDatagram::pair().unwrap();
    server.set_nonblocking(true).unwrap();

    let e = sendmsg(&client, &[], &[fd.as_fd()]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(sendmsg(&client, &[], &[]).unwrap(), 0);

    let received = recvmsg(&server, &mut [0; 16]).unwrap();
    assert_eq!(received.len, 0);
    assert!(received.fds.is_empty());
    let e = recvmsg(&server, &mut [0; 16]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
}

/// Bytes with no file descriptors go over a socket of any domain, such as a TCP one.
#[test]
fn bytes_alone_go_over_a_tcp_socket() {
    use std::{
        io::Read,
        net::{Ipv4Addr, TcpListener, TcpStream},
    };

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (mut server, _) = listener.accept().unwrap();

    let bufs = [IoSlice::new(b"he"), IoSlice::new(b"llo")];
    assert_eq!(sendmsg(&client, &bufs, &[]).unwrap(), 5);

    let mut buffer = [0; 5];
    server.read_exact(&mut buffer).unwrap();
    assert_eq!(&buffer, b"hello");
}

/// A datagram goes to the socket at the address that it is sent to, with its file descriptors.
#[test]
fn a_datagram_goes_to_its_address() {
    let dir = TempDir::new();
    let server = UnixDatagram::bind(dir.0.join("socket")).unwrap();
    let client = UnixDatagram::unbound().unwrap();
    let fd = pipe();

    let address = server.local_addr().unwrap();
    let sent = sendmsg_to(
        &client,
        &[IoSlice::new(b"READY=1")],
        &[fd.as_fd()],
        &address,
    )
    .unwrap();
    assert_eq!(sent, 7);

    let mut buffer = [0; 16];
    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"READY=1");
    let inodes: Vec<_> = received.fds.iter().map(inode).collect();
    assert_eq!(inodes, [inode(&fd)]);
}

/// On Linux, a datagram goes to the socket at the abstract address that it is sent to.
#[cfg(target_os = "linux")]
#[test]
fn a_datagram_goes_to_its_abstract_address() {
    use std::os::{linux::net::SocketAddrExt, unix::net::SocketAddr};

    let name = format!("zocket-test-{}", std::process::id());
    let address = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
    let server = UnixDatagram::bind_addr(&address).unwrap();
    let client = UnixDatagram::unbound().unwrap();

    sendmsg_to(&client, &[IoSlice::new(b"hello")], &[], &address).unwrap();

    let mut buffer = [0; 16];
    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"hello");
}

/// A datagram can't go to an unnamed address, which names no socket.
#[test]
fn a_datagram_goes_to_no_unnamed_address() {
    let client = UnixDatagram::unbound().unwrap();
    let address = UnixDatagram::unbound().unwrap().local_addr().unwrap();
    assert!(address.is_unnamed());

    let e = sendmsg_to(&client, &[IoSlice::new(b"hello")], &[], &address).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
}

/// On Linux, the credentials of the sender go along with each message that a socket that asks for
/// them reads, whether the sender sent them or not, and with none that another socket reads.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[test]
fn credentials_go_along_with_messages_to_a_socket_that_asks_for_them() {
    use crate::{Credentials, sendmsg_with_credentials, set_pass_credentials};

    let (client, server) = UnixStream::pair().unwrap();
    let ours = own_credentials();

    sendmsg(&client, &[IoSlice::new(b"before")], &[]).unwrap();
    let received = recvmsg(&server, &mut [0; 6]).unwrap();
    assert_eq!(received.credentials, None);

    set_pass_credentials(&server, true).unwrap();
    sendmsg(&client, &[IoSlice::new(b"after")], &[]).unwrap();
    let received = recvmsg(&server, &mut [0; 5]).unwrap();
    assert_eq!(received.credentials, Some(ours));

    let fd = pipe();
    sendmsg_with_credentials(&client, &[IoSlice::new(b"given")], &[fd.as_fd()], &ours).unwrap();
    let received = recvmsg(&server, &mut [0; 5]).unwrap();
    assert_eq!(received.credentials, Some(ours));
    assert_eq!(received.fds.len(), 1);

    let no_pid = Credentials { pid: None, ..ours };
    let e = sendmsg_with_credentials(&client, &[IoSlice::new(b"x")], &[], &no_pid).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
}

/// On FreeBSD and DragonFly, the credentials of the process go along with a message as the kernel
/// attaches them, and its reader reads the bytes all the same.
#[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
#[test]
fn own_credentials_go_along_with_a_message() {
    use crate::sendmsg_with_own_credentials;

    let (client, server) = UnixStream::pair().unwrap();
    let fd = pipe();

    let sent = sendmsg_with_own_credentials(&client, &[IoSlice::new(b"\0")], &[fd.as_fd()]);
    assert_eq!(sent.unwrap(), 1);

    let mut buffer = [1; 4];
    let received = recvmsg(&server, &mut buffer).unwrap();
    assert_eq!(&buffer[..received.len], b"\0");
    assert_eq!(received.fds.len(), 1);
    assert!(!received.control_truncated);
}

/// On Linux, the credentials of this process, as they go along with its messages.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn own_credentials() -> crate::Credentials {
    // SAFETY: The calls have no preconditions.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };

    crate::Credentials {
        pid: crate::Pid::from_raw(std::process::id()),
        uid: crate::Uid::from_raw(uid),
        gid: crate::Gid::from_raw(gid),
    }
}

/// A pair of connected sockets of datagrams in sequence (`SOCK_SEQPACKET`), which std doesn't
/// make.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn seqpacket_pair() -> (OwnedFd, OwnedFd) {
    use std::os::fd::FromRawFd;

    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two file descriptors that the call writes.
    let ret = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        )
    };
    assert_eq!(ret, 0, "{}", io::Error::last_os_error());

    // SAFETY: The call opened both file descriptors for this process, and nothing else owns them.
    unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
}

/// The set of signals that holds `signal` alone.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn signal_set(signal: libc::c_int) -> libc::sigset_t {
    let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: `set` has room for a set, which `sigemptyset` initializes.
    assert_eq!(unsafe { libc::sigemptyset(set.as_mut_ptr()) }, 0);
    // SAFETY: `sigemptyset` initialized the set above.
    let mut set = unsafe { set.assume_init() };
    // SAFETY: `set` is a set that `sigemptyset` initialized.
    assert_eq!(unsafe { libc::sigaddset(&mut set, signal) }, 0);

    set
}

/// The read end of a new pipe.
fn pipe() -> OwnedFd {
    std::io::pipe().unwrap().0.into()
}

/// The inode of the file that `fd` is open on.
fn inode(fd: &impl AsFd) -> u64 {
    std::fs::File::from(fd.as_fd().try_clone_to_owned().unwrap())
        .metadata()
        .unwrap()
        .ino()
}

/// Makes `fd` close-on-exec, or not.
fn set_cloexec(fd: &impl AsFd, cloexec: bool) {
    let flags = if cloexec { libc::FD_CLOEXEC } else { 0 };
    // SAFETY: `fd` is open, and the call changes its flags alone.
    let ret = unsafe { libc::fcntl(fd.as_fd().as_raw_fd(), libc::F_SETFD, flags) };
    assert_eq!(ret, 0, "{}", io::Error::last_os_error());
}

/// A directory of its own for a test, which goes with it.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("zocket-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();

        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
