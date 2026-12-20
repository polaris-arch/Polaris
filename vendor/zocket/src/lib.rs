#![cfg_attr(unix, doc = include_str!("../README.md"))]
// The README's examples pass file descriptors over the sockets of `std::os::unix::net`, which only
// unix platforms have.
#![cfg_attr(not(unix), doc = include_str!("not-unix.md"))]
#![doc(html_root_url = "https://docs.rs/zocket/0.2.0")]
// The crate builds nothing on platforms that can't make a socket, such as WASI's preview 1.
#![cfg(any(unix, windows, all(target_os = "wasi", not(target_env = "p1"))))]
#![deny(missing_docs, rust_2018_idioms)]

#[cfg(unix)]
mod address;
mod connect;
#[cfg(unix)]
pub use connect::connect_nonblocking;
pub use connect::{Connection, connect_tcp_nonblocking};
#[cfg(unix)]
mod control;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod credentials;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use credentials::{Credentials, set_pass_credentials};
#[cfg(unix)]
mod ids;
#[cfg(unix)]
pub use ids::{Gid, Pid, Uid};
#[cfg(unix)]
mod options;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use options::{Domain, is_listening, socket_domain};
#[cfg(unix)]
pub use options::{SocketType, socket_type};
#[cfg(unix)]
mod peer;
#[cfg(unix)]
pub use peer::{PeerCredentials, peer_credentials};
#[cfg(unix)]
mod recv;
#[cfg(unix)]
pub use recv::{Received, recvmsg};
#[cfg(unix)]
mod send;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use send::sendmsg_with_credentials;
#[cfg(any(target_os = "freebsd", target_os = "dragonfly"))]
pub use send::sendmsg_with_own_credentials;
#[cfg(unix)]
pub use send::{sendmsg, sendmsg_to};

/// The most file descriptors that a read has room for, and that a send takes.
///
/// Linux passes no more than 253 along with one send, and a read takes those of one send at most,
/// so they always fit there.
#[cfg(unix)]
pub const MAX_FDS: usize = 1024;

#[cfg(test)]
mod tests;
