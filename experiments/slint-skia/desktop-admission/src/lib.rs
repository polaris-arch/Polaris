//! Linux-only proof of the process/session startup admission contract.
//! It has no dependency on a renderer, AppRuntime, TUN, network, or user profile.
#![forbid(unsafe_code)]

use std::{fmt, io, path::Path};

/// A contender must not construct a second application writer on any error.
/// In particular, `Contended` does not mean a listener or an existing UI is ready.
#[derive(Debug)]
pub enum AdmissionError {
    Contended,
    NotProofProfile,
    Unsupported,
    Io(io::Error),
}

impl fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Contended => f.write_str("an owner already holds the startup lease"),
            Self::NotProofProfile => f.write_str("not an isolated proof profile"),
            Self::Unsupported => f.write_str("desktop admission backend not verified here"),
            Self::Io(error) => write!(f, "admission I/O: {error}"),
        }
    }
}

impl std::error::Error for AdmissionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for AdmissionError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// An exclusive lease associated with the profile lifetime, not with a window.
/// Do not release on window hide or handoff-listener initialization. Release only
/// after the owning services stop, or implicitly when the process dies.
#[must_use = "dropping the guard releases profile ownership"]
#[derive(Debug)]
pub struct ProfileLease {
    #[cfg(target_os = "linux")]
    _directory: std::fs::File,
    #[cfg(not(target_os = "linux"))]
    _unsupported: (),
}

/// Acquires a lease for a disposable proof profile only. Never waits for or
/// takes ownership from a live owner. No retries, mutation, or IPC on failure.
pub fn try_acquire(path: &Path) -> Result<ProfileLease, AdmissionError> {
    #[cfg(target_os = "linux")]
    return linux::try_acquire(path);

    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Err(AdmissionError::Unsupported)
    }
}

#[cfg(target_os = "linux")]
pub use linux::ProofProfile;

#[cfg(target_os = "linux")]
mod linux {
    use super::{AdmissionError, ProfileLease};
    use std::{
        fs::{self, File, Metadata, OpenOptions, Permissions, TryLockError},
        io::Write,
        os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
        path::{Path, PathBuf},
    };

    const PREFIX: &str = "polaris-admission-proof-";
    const MARKER: &str = ".isolated-desktop-proof";
    const MAGIC: &[u8] = b"polaris-desktop-admission-proof/v1\n";

    /// Parent-owned ephemeral profile for a test or proof. Keep this alive
    /// longer than all participants. Never rename/remove/recreate it while
    /// any guard is alive: its directory inode is the lock's stable identity.
    pub struct ProofProfile {
        _temp: tempfile::TempDir,
        canonical: PathBuf,
    }

    impl ProofProfile {
        pub fn create() -> Result<Self, AdmissionError> {
            let temp = tempfile::Builder::new()
                .prefix(PREFIX)
                .permissions(Permissions::from_mode(0o700))
                .tempdir()?;
            let canonical = temp.path().canonicalize()?;
            OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(canonical.join(MARKER))?
                .write_all(MAGIC)?;
            Ok(Self {
                _temp: temp,
                canonical,
            })
        }

        pub fn path(&self) -> &Path {
            &self.canonical
        }
    }

    fn file_key(metadata: &Metadata) -> (u64, u64) {
        (metadata.dev(), metadata.ino())
    }

    fn validate(path: &Path) -> Result<Metadata, AdmissionError> {
        let tmp = std::env::temp_dir().canonicalize()?;
        if path.parent() != Some(tmp.as_path())
            || !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(PREFIX))
            || path.canonicalize()?.as_os_str() != path.as_os_str()
        {
            return Err(AdmissionError::NotProofProfile);
        }
        let dir = fs::symlink_metadata(path)?;
        if !dir.is_dir() || dir.mode() & 0o777 != 0o700 {
            return Err(AdmissionError::NotProofProfile);
        }
        let marker = path.join(MARKER);
        let metadata = fs::symlink_metadata(&marker)?;
        if !metadata.is_file()
            || metadata.uid() != dir.uid()
            || metadata.mode() & 0o777 != 0o600
            || metadata.len() != MAGIC.len() as u64
            || fs::read(&marker)? != MAGIC
        {
            return Err(AdmissionError::NotProofProfile);
        }
        Ok(dir)
    }

    pub(super) fn try_acquire(path: &Path) -> Result<ProfileLease, AdmissionError> {
        let expected = validate(path)?;
        // Linux flock on a directory FD, using the same safe std File::try_lock
        // primitive as existing Polaris lock sites. There is no lock file to
        // unlink or recreate on contention/exit; this adds no profile writes.
        let directory = File::open(path)?;
        if file_key(&directory.metadata()?) != file_key(&expected) {
            return Err(AdmissionError::NotProofProfile);
        }
        match directory.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(AdmissionError::Contended),
            Err(TryLockError::Error(err)) => return Err(err.into()),
        }
        if file_key(&validate(path)?) != file_key(&expected) {
            return Err(AdmissionError::NotProofProfile);
        }
        Ok(ProfileLease {
            _directory: directory,
        })
    }
}
