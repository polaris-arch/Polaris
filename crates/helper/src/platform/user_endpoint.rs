//! Private per-user endpoints on Linux and macOS.
//!
//! Layout and wire rules live in [`polaris_helper_proto::user_endpoint`]. The kernel checks the
//! socket file's owner and mode at `connect(2)`, so a process of another user is refused before it
//! can take a slot in that user's listen queue. Directories are owned by the helper (root) and
//! are never writable by the user; the socket is chowned and chmodded before `listen(2)`, so it
//! is never reachable with wider permissions.
//!
//! Reconciliation is driven by the caller: at startup and whenever the authorization source's
//! identity stamp changes (checked on each shared-endpoint connection, see the daemons).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use polaris_helper_proto::core_protocol::CallerIdentity;

use crate::platform::accept_retry::{LogThrottle, ACCEPT_LOG_INTERVAL};
use crate::platform::conn_limit::FileStamp;

/// Private endpoint of `uid` next to the shared socket.
#[must_use]
pub fn path(shared: &Path, uid: u32) -> PathBuf {
    polaris_helper_proto::user_endpoint::path(shared, &CallerIdentity::Unix(uid))
}

/// Endpoints currently served, keyed by uid. `H` is the daemon's handle to the accept loop.
pub struct UserEndpoints<H> {
    shared: PathBuf,
    open: BTreeMap<u32, H>,
    /// Stamp of the last complete pass; `None` until one succeeds.
    synced: Option<Option<FileStamp>>,
    /// An incomplete pass is retried on every shared-endpoint connection; keep the log bounded.
    log: LogThrottle,
}

impl<H> UserEndpoints<H> {
    #[must_use]
    pub fn new(shared: PathBuf) -> Self {
        Self {
            shared,
            open: BTreeMap::new(),
            synced: None,
            log: LogThrottle::new(ACCEPT_LOG_INTERVAL),
        }
    }

    /// Bring the served set in line with `authorized()` unless `stamp` was already reconciled.
    ///
    /// Endpoints of uids no longer authorized are stopped and removed, including ones left by an
    /// earlier run. A failed step is logged and retried on the next call. Root (uid 0) keeps full
    /// access on the shared endpoint and never gets a private one.
    pub fn sync(
        &mut self,
        stamp: Option<FileStamp>,
        authorized: impl FnOnce() -> Vec<u32>,
        mut serve: impl FnMut(u32, UnixListener) -> io::Result<H>,
        mut stop: impl FnMut(&Path, H),
    ) {
        if self.synced == Some(stamp) {
            return;
        }
        let wanted: BTreeSet<u32> = authorized().into_iter().filter(|&uid| uid != 0).collect();
        let mut complete = true;
        let mut stale: BTreeSet<u32> = self.open.keys().copied().collect();
        if let Ok(entries) = fs::read_dir(self.shared.with_file_name("users")) {
            stale.extend(
                entries.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok()),
            );
        }
        for &uid in stale.difference(&wanted) {
            let endpoint = path(&self.shared, uid);
            if let Some(handle) = self.open.remove(&uid) {
                stop(&endpoint, handle);
            }
            if let Err(error) = remove(&endpoint) {
                if self.log.allow() {
                    log::warn!("user endpoint {}: remove: {error}", endpoint.display());
                }
                complete = false;
            }
        }
        for &uid in &wanted {
            if self.open.contains_key(&uid) {
                continue;
            }
            match bind(&self.shared, uid).and_then(|listener| serve(uid, listener)) {
                Ok(handle) => {
                    self.open.insert(uid, handle);
                }
                Err(error) => {
                    if self.log.allow() {
                        log::warn!("user endpoint for uid {uid}: {error}");
                    }
                    complete = false;
                }
            }
        }
        self.synced = complete.then_some(stamp);
    }
}

/// Create `dir` if missing, require a real directory owned by this process, then set `mode`.
fn ensure_dir(dir: &Path, mode: u32) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new().mode(mode).create(dir)?;
        }
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.uid() != nix::unistd::geteuid().as_raw() {
        return Err(io::Error::other(format!(
            "{} is not a helper-owned directory",
            dir.display()
        )));
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(mode))
}

/// Unlink a leftover socket at `endpoint`; anything other than a socket is left alone.
fn clear(endpoint: &Path) -> io::Result<()> {
    match fs::symlink_metadata(endpoint) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(endpoint),
        Ok(_) => Err(io::Error::other(format!(
            "{} exists and is not a socket",
            endpoint.display()
        ))),
    }
}

/// Bind `uid`'s endpoint: owner and mode are final before the socket listens.
pub fn bind(shared: &Path, uid: u32) -> io::Result<UnixListener> {
    use nix::sys::socket::{self, AddressFamily, Backlog, SockFlag, SockType, UnixAddr};

    let endpoint = path(shared, uid);
    let dir = endpoint.parent().unwrap_or_else(|| Path::new("/"));
    ensure_dir(dir.parent().unwrap_or_else(|| Path::new("/")), 0o755)?;
    // Traversable for the user, not listable or writable.
    ensure_dir(dir, 0o711)?;
    clear(&endpoint)?;

    #[cfg(target_os = "linux")]
    let flags = SockFlag::SOCK_CLOEXEC;
    #[cfg(not(target_os = "linux"))]
    let flags = SockFlag::empty();
    let fd = socket::socket(AddressFamily::Unix, SockType::Stream, flags, None)?;
    #[cfg(not(target_os = "linux"))]
    nix::fcntl::fcntl(
        &fd,
        nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
    )?;
    socket::bind(fd.as_raw_fd(), &UnixAddr::new(&endpoint)?)?;
    let ready = (|| {
        std::os::unix::fs::lchown(&endpoint, Some(uid), None)?;
        fs::set_permissions(&endpoint, fs::Permissions::from_mode(0o600))?;
        socket::listen(&fd, Backlog::MAXCONN)?;
        io::Result::Ok(())
    })();
    if let Err(error) = ready {
        let _ = fs::remove_file(&endpoint);
        return Err(error);
    }
    Ok(UnixListener::from(fd))
}

/// Remove `endpoint` and its directory once the directory is checked to be helper-owned.
fn remove(endpoint: &Path) -> io::Result<()> {
    let dir = endpoint.parent().unwrap_or_else(|| Path::new("/"));
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(meta) if !meta.is_dir() || meta.uid() != nix::unistd::geteuid().as_raw() => {
            return Err(io::Error::other(format!(
                "{} is not a helper-owned directory",
                dir.display()
            )));
        }
        Ok(_) => {}
    }
    clear(endpoint)?;
    // Only succeeds when empty; anything else in there stays for an administrator.
    let _ = fs::remove_dir(dir);
    Ok(())
}

#[cfg(test)]
mod tests;
