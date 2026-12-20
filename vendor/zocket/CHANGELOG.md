# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## 0.2.1 - 2026-12-11

### ✨ Added
- Tell the type of a socket, and on Linux its domain and if it listens.

### ♻️ Changed
- Move the checks of a socket's flags to the root of the unit tests.
- Split making a socket and connecting it out of `connect_nonblocking`.
- Move the unit tests of unix sockets into a module of their own.

### 📦 Dependencies
- Depend on windows-sys on Windows.
- Depend on libc on WASI's preview 2 too.

### 📝 Documentation
- Document that sendmsg with no FDs works on sockets of any domain.

### ⚙️ Other
- 🔌 Connect TCP sockets on Windows.
- 🔌 Connect TCP sockets on WASI's preview 2.
- 🔌 Connect TCP sockets without waiting for the connection to be made.
- 🏷️ Have `Connection` take the type of its stream as a parameter.
- 🔌 Have `connect_nonblocking` tell whether its connection is under way.
- 🔌 Make `connect_nonblocking` available on every unix platform.
- 🔌 Connect to a unix socket without waiting for its listener.

### ⚡️ Performance
- Send one buffer without file descriptors through `send(2)`.

## 0.2.0 - 2026-12-10

### 💥 Breaking
- Hold the IDs in credentials as `Uid`, `Gid` and `Pid`, not `u32`.

## 0.1.0 - 2026-12-09

### ✨ Added
- Add peer_credentials, to tell who is at the other end of a socket.
- Add recvmsg and sendmsg, to pass file descriptors and credentials.
