//! 生产 [`Connector`] 实现 —— Unix socket（mac/linux）+ 命名管道（win）。
//!
//! ## 为什么在这里
//!
//! [`client::HelperClient`](crate::client::HelperClient) 经 [`Connector`] 工厂建连接（每请求一连接，对齐
//! 上游 `net.connect(SOCKET_PATH)` 模型）。测试注入返回 `MockStream`（测试替身）
//! 的 mock；**生产注入本模块的 [`UnixConnector`]（mac/linux）/ `PipeConnector`（win）** —— 这两处正是
//! `client.rs` / `transport.rs` 文档反复引用、但此前只有 mock、真实现缺失的落点（§2.4 装配级 missing）。
//!
//! ## 平台差异（真差异，cfg 隔离）
//!
//! - Unix: safe socket2 bounded connect, nonblocking writes and reads; write half-close.
//! - Windows: overlapped byte-pipe operations, per-operation event and cancellation
//!   completion custody; bounded busy-connect retry and explicit frame boundary.
//!
//! ## 移植纪律
//!
//! - Unix uses safe socket2/std APIs; Windows FFI is confined to windows_pipe.
//! - One absolute caller deadline covers connect, partial writes and response reads.
//! - trait 边界只暴露字节流原语（[`ConnectionStream`]），三平台 [`HelperClient`](crate::client::HelperClient) 共用。

use crate::client::{ClientError, Connector};
use crate::transport::ConnectionStream;
#[cfg(any(unix, windows))]
use crate::transport::READ_TIMEOUT;
#[cfg(unix)]
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ===== Unix socket 连接器（mac/linux）=====

/// Unix domain socket 连接器（mac/linux 生产 [`Connector`]）。
///
/// 每次 [`Connector::connect`] 打开一条到 `socket_path` 的新连接并保存 5s 读预算（对齐 Go
/// `SetReadDeadline`）。连接拒绝（socket 不存在/helper 未跑）→ [`ClientError::Connect`]。
#[cfg(unix)]
pub struct UnixConnector {
    socket_path: PathBuf,
    read_timeout: Duration,
    /// `socket_path` is the shared endpoint; prefer this user's private one when published.
    per_user: bool,
}

#[cfg(unix)]
impl UnixConnector {
    /// 用默认读超时（[`READ_TIMEOUT`] = 5s）构造。
    #[must_use]
    pub fn new(socket_path: impl Into<PathBuf>) -> Self {
        Self {
            socket_path: socket_path.into(),
            read_timeout: READ_TIMEOUT,
            per_user: false,
        }
    }

    /// Connector for an installed helper whose shared endpoint is `shared`: each connection goes
    /// to the current user's private endpoint when the helper published one
    /// ([`polaris_helper_proto::user_endpoint`]), otherwise to `shared` (old helper, or this user
    /// is not authorized; a new helper refuses commands there with `ERR auth shared-endpoint`).
    #[must_use]
    pub fn for_user(shared: impl Into<PathBuf>) -> Self {
        Self {
            per_user: true,
            ..Self::new(shared)
        }
    }

    /// 自定义读超时构造。
    #[must_use]
    pub fn with_timeout(socket_path: impl Into<PathBuf>, read_timeout: Duration) -> Self {
        Self {
            socket_path: socket_path.into(),
            read_timeout,
            per_user: false,
        }
    }

    /// socket 路径。
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// The current user's private endpoint, when this connector uses one and it exists.
    fn private_endpoint(&self) -> Option<PathBuf> {
        if !self.per_user {
            return None;
        }
        // Installed helpers, and the `nix` dependency, exist on Linux and macOS only.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let uid = Some(nix::unistd::getuid().as_raw());
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let uid: Option<u32> = None;
        // Root's own endpoint (`users/0/`) serves install, repair and upgrade callers.
        let path = polaris_helper_proto::user_endpoint::path(&self.socket_path, uid?);
        std::fs::symlink_metadata(&path)
            .is_ok_and(|meta| std::os::unix::fs::FileTypeExt::is_socket(&meta.file_type()))
            .then_some(path)
    }

    fn connect_stream_until(&self, deadline: Instant) -> Result<UnixConnStream, ClientError> {
        // A stale private socket (helper stopped, or replaced by a build without private
        // endpoints) falls back to the shared one, where a new helper still refuses commands.
        if let Some(private) = self.private_endpoint() {
            if let Ok(stream) = self.connect_path_until(&private, deadline) {
                return Ok(stream);
            }
        }
        self.connect_path_until(&self.socket_path, deadline)
    }

    fn connect_path_until(
        &self,
        socket_path: &Path,
        deadline: Instant,
    ) -> Result<UnixConnStream, ClientError> {
        if self.read_timeout.is_zero() {
            return Err(ClientError::Io(io::ErrorKind::InvalidInput.into()));
        }
        if Instant::now() >= deadline {
            return Err(ClientError::Timeout);
        }
        let connected = (|| -> io::Result<std::os::unix::net::UnixStream> {
            let address = socket2::SockAddr::unix(socket_path)?;
            let socket = socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|duration| !duration.is_zero())
                .ok_or(io::ErrorKind::TimedOut)?;
            socket.connect_timeout(&address, remaining)?;
            let fd: std::os::fd::OwnedFd = socket.into();
            Ok(std::os::unix::net::UnixStream::from(fd))
        })();
        if Instant::now() >= deadline {
            return Err(ClientError::Timeout);
        }
        let stream = connected.map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut {
                ClientError::Timeout
            } else {
                ClientError::Connect(format!("connect {}: {error}", socket_path.display()))
            }
        })?;
        Ok(UnixConnStream {
            stream,
            read_timeout: self.read_timeout,
        })
    }
}

#[cfg(unix)]
impl Connector for UnixConnector {
    fn connect(&self) -> Result<Box<dyn ConnectionStream>, ClientError> {
        self.connect_until(Instant::now() + self.read_timeout)
    }

    fn connect_until(&self, deadline: Instant) -> Result<Box<dyn ConnectionStream>, ClientError> {
        Ok(Box::new(self.connect_stream_until(deadline)?))
    }

    fn shared_endpoint(&self) -> bool {
        self.per_user && self.private_endpoint().is_none()
    }
}

/// Fixed installed Mac/Linux Helper endpoint whose actual connected peer must be
/// kernel root before any byte is written. Uses the current user's private
/// endpoint when published (see [`UnixConnector::for_user`]). No caller-supplied path, stream,
/// credential, environment override or callback.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub struct RootConnector;

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Connector for RootConnector {
    fn connect(&self) -> Result<Box<dyn ConnectionStream>, ClientError> {
        self.connect_until(Instant::now() + READ_TIMEOUT)
    }

    fn connect_until(&self, deadline: Instant) -> Result<Box<dyn ConnectionStream>, ClientError> {
        #[cfg(target_os = "macos")]
        let paths = crate::manager::InstallPaths::mac();
        #[cfg(target_os = "linux")]
        let paths = crate::manager::InstallPaths::linux();
        let connection = UnixConnector::for_user(paths.socket).connect_stream_until(deadline)?;
        // The actual connected FD is checked BEFORE any request/token is written.
        // A user-owned proxy at even the fixed pathname cannot issue completion.
        #[cfg(target_os = "macos")]
        let uid = nix::unistd::getpeereid(&connection.stream).map(|(uid, _)| uid.as_raw());
        // SO_PEERCRED reports the credentials the listener held at listen(2).
        #[cfg(target_os = "linux")]
        let uid = nix::sys::socket::getsockopt(
            &connection.stream,
            nix::sys::socket::sockopt::PeerCredentials,
        )
        .map(|credentials| credentials.uid());
        let uid = uid.map_err(|e| {
            ClientError::Connect(format!("Root Helper peer authentication failed: {e}"))
        })?;
        if uid != 0 {
            return Err(ClientError::Connect(
                "Root Helper peer UID is not root".into(),
            ));
        }
        if Instant::now() >= deadline {
            return Err(ClientError::Timeout);
        }
        Ok(Box::new(connection))
    }

    fn shared_endpoint(&self) -> bool {
        UnixConnector::for_user(
            crate::manager::InstallPaths::for_platform(polaris_helper_proto::Platform::current())
                .socket,
        )
        .shared_endpoint()
    }
}

/// [`UnixStream`](std::os::unix::net::UnixStream) 的 [`ConnectionStream`] 包装。
///
/// [`ConnectionStream::shutdown`] 走 `Shutdown::Write` 半关闭（= 上游 `sock.end()`）—— 这正是
/// [`IoAdapter`](crate::transport::IoAdapter) 的 no-op shutdown 无法提供、必须由本包装实现的语义。
#[cfg(unix)]
struct UnixConnStream {
    stream: std::os::unix::net::UnixStream,
    /// 当前读预算：建连时 = 连接器默认（[`READ_TIMEOUT`]），随后由
    /// [`ConnectionStream::set_read_timeout`] 改写为调用方单请求预算的剩余量。
    read_timeout: Duration,
}

#[cfg(unix)]
impl ConnectionStream for UnixConnStream {
    fn read_until_timeout(&mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        self.read_until_deadline(buf, Instant::now() + self.read_timeout)
    }

    fn read_until_deadline(&mut self, buf: &mut Vec<u8>, deadline: Instant) -> io::Result<usize> {
        use std::io::Read;
        // XNU rejects setsockopt after both halves close, even when a complete
        // response is still buffered. Never reset SO_RCVTIMEO after shutdown:
        // nonblocking reads + one absolute deadline also bound trickled bytes.
        self.stream.set_nonblocking(true)?;
        let result = (|| {
            let mut byte = [0u8; 4096];
            let mut total = 0;
            loop {
                if Instant::now() >= deadline {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                let capacity = polaris_helper_proto::codec::MAX_FRAME_BYTES
                    .saturating_sub(total)
                    .min(byte.len());
                if capacity == 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let result = self.stream.read(&mut byte[..capacity]);
                if Instant::now() >= deadline {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                match result {
                    Ok(0) => return Ok(total),
                    Ok(n) => {
                        buf.extend_from_slice(&byte[..n]);
                        total += n;
                        if let Some(end) = byte[..n].iter().position(|value| *value == b'\n') {
                            if end + 1 != n {
                                return Err(io::ErrorKind::InvalidData.into());
                            }
                            return Ok(total);
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        // Wait only when no bytes are available, never beyond
                        // this call's remaining budget; do not busy-spin.
                        std::thread::sleep(
                            deadline
                                .saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(1)),
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
        })();
        // This adapter exposes blocking writes. Restore that mode even on read
        // failure so a caller reusing the stream does not inherit EWOULDBLOCK.
        let restored = self.stream.set_nonblocking(false);
        match result {
            Ok(total) => restored.map(|()| total),
            Err(error) => Err(error),
        }
    }

    fn set_read_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        if timeout.is_zero() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.read_timeout = timeout;
        Ok(())
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.write_all_until(data, Instant::now() + self.read_timeout)
    }

    fn write_all_until(&mut self, mut data: &[u8], deadline: Instant) -> io::Result<()> {
        use std::io::Write;
        self.stream.set_nonblocking(true)?;
        let result = (|| {
            while !data.is_empty() {
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                match self.stream.write(data) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(n) => data = &data[n..],
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(
                            deadline
                                .saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(1)),
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Ok(())
        })();
        let restored = self.stream.set_nonblocking(false);
        result.and(restored)
    }

    fn shutdown(&mut self) -> io::Result<()> {
        // Polaris sock.end(frame)：半关闭写端，通知 helper「请求已发完」。
        // A fast peer can reply and close before XNU performs this shutdown.
        // Its buffered response must still pass the ordinary frame validation.
        match self.stream.shutdown(std::net::Shutdown::Write) {
            Err(error) if error.kind() == io::ErrorKind::NotConnected => Ok(()),
            result => result,
        }
    }
}

// ===== 命名管道连接器（win）=====

/// Windows 命名管道连接器（win 生产 [`Connector`]）。
///
/// 以原生同步 Win32 流打开 `\\.\pipe\polaris-helper`；写端无需半关闭（helper win 侧
/// 「裸 HANDLE 整帧读」按 `\n` 判帧完整，不依赖 EOF）。
///
/// 每条连接在写任何字节（含 token）之前核验服务端：管道对象属主是 SYSTEM、DACL 与约定逐字节相同
/// （见 `WinPipeStream::connect_helper`），不符即当作助手不可用。
#[cfg(windows)]
pub struct PipeConnector {
    pipe_path: PathBuf,
    /// `pipe_path` is the shared pipe; prefer this user's private one.
    per_user: bool,
    /// The last connection went to the shared pipe.
    on_shared: std::sync::atomic::AtomicBool,
}

#[cfg(windows)]
impl PipeConnector {
    /// 用管道路径构造（默认 `\\.\pipe\polaris-helper`，由调用方从 [`InstallPaths`](crate::manager::InstallPaths) 取）。
    #[must_use]
    pub fn new(pipe_path: impl Into<PathBuf>) -> Self {
        Self {
            pipe_path: pipe_path.into(),
            per_user: false,
            on_shared: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Connector for the installed helper whose shared pipe is `shared`: each connection goes to
    /// a private pipe when it is published and verified ([`polaris_helper_proto::user_endpoint`]):
    /// the administrators' one for SYSTEM and elevated Administrators, otherwise the current
    /// user's; failing that to `shared` (old helper, or this user is not registered; a new helper
    /// refuses commands there with `ERR auth shared-endpoint`).
    #[must_use]
    pub fn for_user(shared: impl Into<PathBuf>) -> Self {
        Self {
            per_user: true,
            ..Self::new(shared)
        }
    }

    /// 管道路径。
    #[must_use]
    pub fn pipe_path(&self) -> &Path {
        &self.pipe_path
    }
}

#[cfg(windows)]
impl Connector for PipeConnector {
    fn connect(&self) -> Result<Box<dyn ConnectionStream>, ClientError> {
        self.connect_until(Instant::now() + READ_TIMEOUT)
    }

    fn connect_until(&self, deadline: Instant) -> Result<Box<dyn ConnectionStream>, ClientError> {
        use crate::windows_pipe::WinPipeStream;
        const ERROR_PIPE_BUSY: i32 = 231;
        loop {
            if Instant::now() >= deadline {
                return Err(ClientError::Timeout);
            }
            match WinPipeStream::connect_helper(&self.pipe_path, self.per_user) {
                Ok((pipe, shared)) => {
                    if Instant::now() >= deadline {
                        return Err(ClientError::Timeout);
                    }
                    self.on_shared
                        .store(shared, std::sync::atomic::Ordering::Relaxed);
                    return Ok(Box::new(pipe));
                }
                Err(e)
                    if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline =>
                {
                    std::thread::sleep(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(10)),
                    );
                }
                Err(e) => {
                    if Instant::now() >= deadline {
                        return Err(ClientError::Timeout);
                    }
                    return Err(ClientError::Connect(format!(
                        "open pipe {}: {e}",
                        self.pipe_path.display()
                    )));
                }
            }
        }
    }

    fn shared_endpoint(&self) -> bool {
        self.per_user && self.on_shared.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// How long a busy private pipe is waited on (`WaitNamedPipeW`) before the next pipe is tried.
/// Helper requests finish in milliseconds; a pipe busy for longer is overloaded or held by someone
/// else under a stale name, and must not hold the caller up until its deadline.
#[cfg(windows)]
pub(crate) const PRIVATE_PIPE_BUSY_WAIT_MS: u32 = 500;

/// Windows helper pipe selection, generic over the native open, server check and busy wait so the
/// policy runs in Linux tests. `private` (private pipes with their expected descriptors, in order
/// of preference) is tried first; a pipe that is missing, refused or fails `verify` is skipped, and
/// `shared` is used when none is left. A busy private pipe (ERROR_PIPE_BUSY) gets one bounded
/// `wait` and one more open, then is skipped too. A stream is returned only after `verify` accepted
/// its server, so no byte (token) is written to an unverified pipe. A busy shared pipe is returned
/// as is for the caller's retry. The flag is whether `shared` was used.
#[cfg(any(windows, test))]
pub(crate) fn open_verified<S>(
    private: Vec<(PathBuf, String)>,
    shared: (&Path, &str),
    mut open: impl FnMut(&Path) -> std::io::Result<S>,
    mut verify: impl FnMut(&S, &str) -> std::io::Result<()>,
    mut wait: impl FnMut(&Path),
) -> std::io::Result<(S, bool)> {
    for (path, sddl) in private {
        let mut opened = open(&path);
        if matches!(&opened, Err(error) if error.raw_os_error() == Some(231)) {
            wait(&path);
            opened = open(&path);
        }
        if let Ok(stream) = opened {
            if verify(&stream, &sddl).is_ok() {
                return Ok((stream, false));
            }
        }
    }
    let stream = open(shared.0)?;
    verify(&stream, shared.1)?;
    Ok((stream, true))
}

/// The private pipe of `owner` (a SID or the administrators') named by its name file, with the
/// descriptor its server must carry. `None` (use the next pipe, finally the shared one) when the
/// file cannot be read, e.g. an administrators' file read by an ordinary user, or names anything
/// but a private pipe of `owner` on this machine.
#[cfg(any(windows, test))]
pub(crate) fn private_pipe(
    owner: &str,
    name_file: std::io::Result<String>,
) -> Option<(PathBuf, String)> {
    use polaris_helper_proto::user_endpoint;
    let name = name_file.ok()?;
    user_endpoint::is_windows_pipe_name(&name, owner)
        .then(|| (PathBuf::from(name), user_endpoint::windows_sddl(owner)))
}

#[cfg(test)]
mod tests;

/// Closed endpoint: no user-selected pipe or injected stream can issue completion.
#[cfg(windows)]
pub(crate) struct WindowsSystemConnector;
#[cfg(windows)]
impl Connector for WindowsSystemConnector {
    fn connect(&self) -> Result<Box<dyn ConnectionStream>, ClientError> {
        self.connect_until(Instant::now() + READ_TIMEOUT)
    }
    fn connect_until(&self, deadline: Instant) -> Result<Box<dyn ConnectionStream>, ClientError> {
        loop {
            if Instant::now() >= deadline {
                return Err(ClientError::Timeout);
            }
            match crate::windows_pipe::WinPipeStream::connect_system() {
                Ok(stream) if Instant::now() < deadline => return Ok(Box::new(stream)),
                Ok(_) => return Err(ClientError::Timeout),
                Err(error) if error.raw_os_error() == Some(231) => {
                    std::thread::sleep(
                        deadline
                            .saturating_duration_since(Instant::now())
                            .min(Duration::from_millis(10)),
                    );
                }
                Err(error) => {
                    return Err(ClientError::Connect(format!(
                        "SYSTEM Helper peer rejected: {error}"
                    )))
                }
            }
        }
    }
}
