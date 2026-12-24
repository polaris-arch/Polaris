//! macOS startup admission runs before the application touches AppKit.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        net::UnixListener,
    },
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    runtime::Runtime,
    task::JoinHandle,
    time,
};

const RECALL_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_LAUNCH_BYTES: u64 = 64 * 1024;
const ACCEPTED: u8 = 1;

pub(super) struct Lease {
    listener: Option<JoinHandle<()>>,
    _socket: SocketPath,
    _lock: File,
}

struct SocketPath {
    path: PathBuf,
    identity: (u64, u64),
}

impl SocketPath {
    fn read(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.file_type().is_socket() || metadata.uid() != nix::unistd::geteuid().as_raw() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "desktop instance path is not an owned socket",
            ));
        }
        Ok(Self {
            path: path.to_path_buf(),
            identity: (metadata.dev(), metadata.ino()),
        })
    }

    fn remove(&self) -> io::Result<()> {
        if Self::read(&self.path)?.identity != self.identity {
            return Err(io::Error::other("desktop instance socket changed"));
        }
        fs::remove_file(&self.path)
    }
}

pub(super) fn admit(
    executor: &Runtime,
    identifier: &str,
    recall: impl Fn() -> bool + Send + Sync + 'static,
) -> io::Result<Option<Lease>> {
    let id = identifier.replace(['.', '-'], "_");
    let path = PathBuf::from(format!("/tmp/{id}_si.sock"));
    admit_at(executor, &path, recall)
}

pub(super) fn admit_at(
    executor: &Runtime,
    legacy: &Path,
    recall: impl Fn() -> bool + Send + Sync + 'static,
) -> io::Result<Option<Lease>> {
    // An older release can still accept a recall on the original socket.
    // Never acquire a shared lock or remove a different user's socket.
    if SocketPath::read(legacy).is_ok() && forward_if_listening(executor, legacy, false)? {
        return Ok(None);
    }
    let path = &legacy.with_extension(format!("{}.sock", nix::unistd::geteuid()));
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path.with_extension("lock"))?;
    let metadata = lock.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != nix::unistd::geteuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "desktop instance lock is not a private file",
        ));
    }

    let owns_lock = match lock.try_lock() {
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(error)) => return Err(error),
    };
    if !owns_lock {
        // The owner may be between lock claim and listener publication.
        executor.block_on(async {
            time::timeout(RECALL_TIMEOUT, async {
                loop {
                    match UnixStream::connect(path).await {
                        Ok(stream) => return forward(stream, true).await,
                        Err(error) if unbound(&error) => {
                            time::sleep(Duration::from_millis(25)).await
                        }
                        Err(error) => return Err(error),
                    }
                }
            })
            .await?
        })?;
        return Ok(None);
    }

    // Only the new lock holder can reclaim its own stale socket.
    match SocketPath::read(path) {
        Ok(socket) => {
            if forward_if_listening(executor, path, true)? {
                return Ok(None);
            }
            socket.remove()?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let listener = UnixListener::bind(path)?;
    let socket = SocketPath::read(path)?;
    let mut lease = Lease {
        listener: None,
        _socket: socket,
        _lock: lock,
    };
    listener.set_nonblocking(true)?;
    let listener = {
        let _entered = executor.enter();
        tokio::net::UnixListener::from_std(listener)?
    };
    lease.listener = Some(executor.spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            // The old adapter sends cwd, two NULs, then argv until EOF.
            // Acknowledge only when the new owner actually accepted recall.
            let _ = time::timeout(RECALL_TIMEOUT, async {
                let mut bytes = Vec::new();
                (&mut stream)
                    .take(MAX_LAUNCH_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .await?;
                if bytes.len() as u64 <= MAX_LAUNCH_BYTES
                    && bytes.windows(2).any(|part| part == b"\0\0")
                    && recall()
                {
                    stream.write_u8(ACCEPTED).await?;
                }
                Ok::<(), io::Error>(())
            })
            .await;
        }
    }));
    Ok(Some(lease))
}

fn forward_if_listening(executor: &Runtime, path: &Path, expect_ack: bool) -> io::Result<bool> {
    executor.block_on(async {
        match time::timeout(RECALL_TIMEOUT, UnixStream::connect(path)).await? {
            Ok(stream) => time::timeout(RECALL_TIMEOUT, forward(stream, expect_ack))
                .await?
                .map(|()| true),
            Err(error) if unbound(&error) => Ok(false),
            Err(error) => Err(error),
        }
    })
}

fn unbound(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

async fn forward(mut stream: UnixStream, expect_ack: bool) -> io::Result<()> {
    stream.write_all(b"\0\0").await?;
    stream.shutdown().await?;
    // Only the per-user socket acknowledges a queued recall. The old listener reads to EOF.
    if !expect_ack || stream.read_u8().await? == ACCEPTED {
        Ok(())
    } else {
        Err(io::Error::other("desktop recall was not accepted"))
    }
}

impl Lease {
    pub(super) fn release(mut self, executor: &Runtime) {
        if let Some(listener) = self.listener.take() {
            listener.abort();
            let _ = executor.block_on(listener);
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(listener) = self.listener.take() {
            listener.abort();
        }
        let _ = self._socket.remove();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_account_lock_and_same_account_recall() -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let root = tempfile::tempdir_in("/tmp")?;
        let legacy = root.path().join("app.sock");
        let owner = admit_at(&runtime, &legacy, || true)?.expect("first launch");
        assert!(!legacy.with_extension("lock").exists());
        assert!(!legacy.exists());
        assert!(admit_at(&runtime, &legacy, || false)?.is_none());
        owner.release(&runtime);
        let reopened = admit_at(&runtime, &legacy, || false)?.expect("released lease");
        assert!(admit_at(&runtime, &legacy, || true).is_err());
        reopened.release(&runtime);

        // An older owner reads the launch through EOF and never writes an ACK.
        let older = UnixListener::bind(&legacy)?;
        older.set_nonblocking(true)?;
        assert!(admit_at(&runtime, &legacy, || false)?.is_none());
        let (mut stream, _) = older.accept()?;
        let mut launch = Vec::new();
        std::io::Read::read_to_end(&mut stream, &mut launch)?;
        assert_eq!(launch, b"\0\0");
        Ok(())
    }
}
