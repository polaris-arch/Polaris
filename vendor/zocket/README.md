<p align="center">
  <a href="https://github.com/z-galaxy/zocket/actions/workflows/rust.yml">
    <img alt="CI Pipeline Status" src="https://github.com/z-galaxy/zocket/actions/workflows/rust.yml/badge.svg">
  </a>
  <a href="https://docs.rs/zocket/">
    <img alt="API Documentation" src="https://docs.rs/zocket/badge.svg">
  </a>
  <a href="https://crates.io/crates/zocket">
    <img alt="crates.io" src="https://img.shields.io/crates/v/zocket">
  </a>
</p>

<h1 align="center">zocket</h1>

Pass file descriptors and credentials over unix sockets, and connect sockets without blocking.

A process can pass another the file descriptors that it has open, of files, pipes, sockets and the
like, and tell it who it is, along with the bytes that it writes to a unix socket between them: in
the control messages of `sendmsg(2)` and `recvmsg(2)`, for which std has no stable API. zocket
makes these calls on std's types, as safe functions:

* [`recvmsg`] reads bytes from a socket, with the file descriptors that came along, and tells
  whether the kernel dropped any of them.
* [`sendmsg`] writes bytes to a socket, with file descriptors along with them, and [`sendmsg_to`]
  to the socket at an address, such as that of a service manager.
* [`peer_credentials`] tells who is at the other end of a socket: the user, the group and the
  process.
* [`socket_type`] tells the type of a socket, and on Linux and Android [`socket_domain`] tells its
  domain and [`is_listening`] whether it is listening: checks for a socket that another process
  passes, such as a service manager.
* [`connect_nonblocking`] connects a new non-blocking socket to a unix socket, without waiting for
  the listener to accept the connection, so a listener that has stopped accepting can't block the
  caller.
* [`connect_tcp_nonblocking`] connects a new non-blocking TCP socket to an address, without waiting
  for the connection to be made, which takes a round trip to the peer.

A call waits only as long as the socket does: on a non-blocking socket, it fails with
[`WouldBlock`] if the socket isn't ready, and it is for the caller to wait until it is, with
whatever async runtime it runs on, if any.

zocket builds on unix, and on Windows and WASI's preview 2, where it has [`connect_tcp_nonblocking`]
alone: elsewhere, it builds nothing.

## Example

```rust
use std::{
    io::IoSlice,
    os::{fd::AsFd, unix::net::UnixStream},
};

let (client, server) = UnixStream::pair()?;
let (pipe, _) = std::io::pipe()?;

let sent = zocket::sendmsg(&client, &[IoSlice::new(b"hello")], &[pipe.as_fd()])?;
assert_eq!(sent, 5);

let mut buffer = [0; 16];
let received = zocket::recvmsg(&server, &mut buffer)?;
assert_eq!(&buffer[..received.len], b"hello");
assert_eq!(received.fds.len(), 1);
# Ok::<(), std::io::Error>(())
```

[`recvmsg`]: https://docs.rs/zocket/latest/zocket/fn.recvmsg.html
[`sendmsg`]: https://docs.rs/zocket/latest/zocket/fn.sendmsg.html
[`sendmsg_to`]: https://docs.rs/zocket/latest/zocket/fn.sendmsg_to.html
[`peer_credentials`]: https://docs.rs/zocket/latest/zocket/fn.peer_credentials.html
[`socket_type`]: https://docs.rs/zocket/latest/zocket/fn.socket_type.html
[`socket_domain`]: https://docs.rs/zocket/latest/zocket/fn.socket_domain.html
[`is_listening`]: https://docs.rs/zocket/latest/zocket/fn.is_listening.html
[`connect_nonblocking`]: https://docs.rs/zocket/latest/zocket/fn.connect_nonblocking.html
[`connect_tcp_nonblocking`]: https://docs.rs/zocket/latest/zocket/fn.connect_tcp_nonblocking.html
[`WouldBlock`]: https://doc.rust-lang.org/std/io/enum.ErrorKind.html#variant.WouldBlock
