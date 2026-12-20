//! Private per-user endpoints on Linux and macOS.
//!
//! Layout and wire rules live in [`polaris_helper_proto::user_endpoint`]. The kernel checks the
//! socket file's owner and mode at `connect(2)`, so a process of another user is refused before it
//! can take a slot in that user's listen queue. Directories are owned by the helper (root) and
//! are never writable by the user; the socket is chowned and chmodded before `listen(2)`, so it
//! is never reachable with wider permissions.
//!
//! Reconciliation is driven by the caller: at startup and whenever the authorization source's
//! identity stamp changes (checked on each shared-endpoint connection, see the daemons). An
//! authorized uid seen on the shared endpoint also gets its endpoint (re)built on the spot.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use crate::platform::accept_retry::{LogThrottle, ACCEPT_LOG_INTERVAL};
use crate::platform::conn_limit::FileStamp;

/// Private endpoint of `uid` next to the shared socket.
#[must_use]
pub fn path(shared: &Path, uid: u32) -> PathBuf {
    polaris_helper_proto::user_endpoint::path(shared, uid)
}

/// Endpoints currently served, keyed by uid. `H` is the daemon's handle to the accept loop; `S`
/// is the identity stamp of the authorization source.
pub struct UserEndpoints<H, S = Option<FileStamp>> {
    shared: PathBuf,
    /// The helper's own uid (root), always served.
    own: u32,
    /// Accept-loop handle and the (dev, ino) of the socket file it serves.
    open: BTreeMap<u32, (H, (u64, u64))>,
    /// Stamp of the last complete pass; `None` until one succeeds.
    synced: Option<S>,
    /// An incomplete pass is retried on every shared-endpoint connection; keep the log bounded.
    log: LogThrottle,
}

impl<H, S: PartialEq> UserEndpoints<H, S> {
    #[must_use]
    pub fn new(shared: PathBuf) -> Self {
        Self::for_own_uid(shared, nix::unistd::geteuid().as_raw())
    }

    /// As [`Self::new`] with `own` standing for the helper's uid: tests run unprivileged and serve
    /// their own uid as an ordinary authorized one, so revoking it can be observed.
    #[must_use]
    pub fn for_own_uid(shared: PathBuf, own: u32) -> Self {
        Self {
            shared,
            own,
            open: BTreeMap::new(),
            synced: None,
            log: LogThrottle::new(ACCEPT_LOG_INTERVAL),
        }
    }

    /// Bring the served set in line with `authorized()` unless `stamp` was already reconciled.
    ///
    /// The helper's own uid (root) always has an endpoint, used by install, repair and upgrade.
    /// Endpoints of uids no longer authorized are stopped and removed, including ones left by an
    /// earlier run; one whose socket file was removed or replaced is rebuilt. When `authorized()`
    /// cannot read the source, every endpoint is kept as it is. A failed or skipped step leaves
    /// the pass incomplete, so the next call retries it.
    pub fn sync(
        &mut self,
        stamp: S,
        authorized: impl FnOnce() -> io::Result<Vec<u32>>,
        mut serve: impl FnMut(u32, UnixListener) -> io::Result<H>,
        mut stop: impl FnMut(&Path, H),
    ) {
        if self.synced.as_ref() == Some(&stamp) {
            return;
        }
        let mut wanted: BTreeSet<u32> = match authorized() {
            Ok(uids) => uids.into_iter().collect(),
            Err(error) => {
                if self.log.allow() {
                    log::warn!("user endpoints kept: authorization unreadable: {error}");
                }
                self.synced = None;
                return;
            }
        };
        wanted.insert(self.own);
        let mut complete = true;
        let mut stale: BTreeSet<u32> = self.open.keys().copied().collect();
        if let Ok(entries) = fs::read_dir(self.shared.with_file_name("users")) {
            stale.extend(
                entries.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok()),
            );
        }
        for &uid in stale.difference(&wanted) {
            let endpoint = path(&self.shared, uid);
            if let Some((handle, _)) = self.open.remove(&uid) {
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
            if let Err(error) = self.start(uid, &mut serve, &mut stop) {
                if self.log.allow() {
                    log::warn!("user endpoint for uid {uid}: {error}");
                }
                complete = false;
            }
        }
        self.synced = complete.then_some(stamp);
    }

    /// Serve `uid` now unless its endpoint is live. The daemons call this for a uid they have
    /// just found authorized on the shared endpoint, so a user whose endpoint a pass missed or
    /// whose socket file was removed gets it back on the next connection. Only an authorized uid
    /// reaches here, so other users cannot add endpoints.
    pub fn ensure(
        &mut self,
        uid: u32,
        mut serve: impl FnMut(u32, UnixListener) -> io::Result<H>,
        mut stop: impl FnMut(&Path, H),
    ) {
        if let Err(error) = self.start(uid, &mut serve, &mut stop) {
            if self.log.allow() {
                log::warn!("user endpoint for uid {uid}: {error}");
            }
        }
    }

    /// Keep `uid`'s endpoint if its socket file is still the one bound; otherwise (re)bind it.
    fn start(
        &mut self,
        uid: u32,
        serve: &mut impl FnMut(u32, UnixListener) -> io::Result<H>,
        stop: &mut impl FnMut(&Path, H),
    ) -> io::Result<()> {
        let endpoint = path(&self.shared, uid);
        if let Some((_, bound)) = self.open.get(&uid) {
            if socket_id(&endpoint) == Some(*bound) {
                return Ok(());
            }
        }
        if let Some((handle, _)) = self.open.remove(&uid) {
            stop(&endpoint, handle);
        }
        let listener = bind(&self.shared, uid)?;
        let bound = socket_id(&endpoint)
            .ok_or_else(|| io::Error::other("endpoint socket vanished after bind"))?;
        self.open.insert(uid, (serve(uid, listener)?, bound));
        Ok(())
    }
}

/// (dev, ino) of the socket file at `endpoint`.
fn socket_id(endpoint: &Path) -> Option<(u64, u64)> {
    fs::symlink_metadata(endpoint)
        .ok()
        .filter(|meta| meta.file_type().is_socket())
        .map(|meta| (meta.dev(), meta.ino()))
}

/// Identity stamp of the macOS registrations under `users`: every registration directory with
/// the stamp of its `registration` file. Writing a registration into an existing
/// `users/u<uid>/` leaves the `users/` directory itself unchanged, so a stamp of `users/` alone
/// would keep a pass made between `mkdir` and the registration's rename.
#[must_use]
pub fn registration_stamp(users: &Path) -> Vec<(std::ffi::OsString, Option<FileStamp>)> {
    let mut stamp: Vec<_> = fs::read_dir(users)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let name = entry.ok()?.file_name();
            crate::user_control::parse_identity(name.to_str()?)?;
            let registration =
                crate::platform::conn_limit::file_stamp(&users.join(&name).join("registration"));
            Some((name, registration))
        })
        .collect();
    stamp.sort();
    stamp
}

/// How often a private accept loop checks its stop flag while idle.
const STOP_POLL_MS: u16 = 200;

/// Next connection on the non-blocking `listener`, or `None` once `stopped()`. The flag is
/// checked at least every `STOP_POLL_MS`, so stopping needs no wake-up connection (which fails
/// once the socket file is gone or the helper is out of descriptors).
pub fn accept_until(
    listener: &UnixListener,
    stopped: impl Fn() -> bool,
) -> Option<io::Result<std::os::unix::net::UnixStream>> {
    use nix::poll::{poll, PollFd, PollFlags};
    use std::os::fd::AsFd;
    loop {
        if stopped() {
            return None;
        }
        match listener.accept() {
            // BSD hands the listener's O_NONBLOCK to accepted sockets; connections are served
            // blocking, with their own deadlines.
            Ok((stream, _)) => return Some(stream.set_nonblocking(false).map(|()| stream)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                let mut fds = [PollFd::new(listener.as_fd(), PollFlags::POLLIN)];
                match poll(&mut fds, STOP_POLL_MS) {
                    Ok(_) | Err(nix::errno::Errno::EINTR) => {}
                    Err(error) => return Some(Err(error.into())),
                }
            }
            Err(error) => return Some(Err(error)),
        }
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
