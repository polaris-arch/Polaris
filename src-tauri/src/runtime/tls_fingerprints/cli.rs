//! File-bound capability queries for the desktop Core executable.

use std::path::Path;

use super::Snapshot;

/// One bounded shared observation per file identity. The open Windows handle
/// excludes in-place writes but permits atomic replacement; Unix also checks
/// device/inode/ctime, not just mtime.
#[derive(Clone, Debug)]
pub(crate) struct CliObservation {
    admission: CliAdmission,
    pub snapshot: Snapshot,
    #[cfg(windows)]
    pub windows_tailscale_v2: bool,
    path: std::path::PathBuf,
    file: std::sync::Arc<std::fs::File>,
    stamp: String,
    /// None means supported/stable absence; temporary failures expire for retry.
    retry_at: Option<std::time::Instant>,
    #[cfg(windows)]
    file_id: (u64, [u8; 16]),
}

#[derive(Clone, Debug)]
enum CliAdmission {
    Selected(std::sync::Arc<crate::runtime::core_identity::AdmittedPayload>),
    // App business/custody fixtures carry observations only. They cannot
    // create PreparedExecution or reach any real native query factory.
    #[cfg(test)]
    ObservationFixture,
}
impl CliAdmission {
    fn current(&self) -> bool {
        match self {
            Self::Selected(payload) => payload.is_current(),
            #[cfg(test)]
            Self::ObservationFixture => true,
        }
    }
    fn inventory_execution(
        &self,
    ) -> Result<crate::runtime::core_identity::PreparedExecution, String> {
        match self {
            Self::Selected(payload) => crate::runtime::core_identity::prepare_admitted(
                payload,
                crate::runtime::core_identity::ExecPurpose::TlsInventory,
            )
            .map_err(|e| e.to_string()),
            #[cfg(test)]
            Self::ObservationFixture => {
                Err("Business observation fixture has no execution admission".into())
            }
        }
    }
}

fn file_stamp(metadata: &std::fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        format!(
            "{}:{}:{}:{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec()
        )
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        format!(
            "{}:{}:{}",
            metadata.creation_time(),
            metadata.last_write_time(),
            metadata.file_size()
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        format!("{:?}", metadata)
    }
}
impl CliObservation {
    pub(crate) fn matches(&self, path: &Path) -> bool {
        #[cfg(windows)]
        if std::fs::File::open(path)
            .and_then(|file| crate::windows_file_id::identity(&file))
            .ok()
            != Some(self.file_id)
        {
            return false;
        }
        self.admission.current()
            && path == self.path
            && self
                .file
                .metadata()
                .is_ok_and(|m| file_stamp(&m) == self.stamp)
            && std::fs::metadata(path).is_ok_and(|m| file_stamp(&m) == self.stamp)
    }
    pub(crate) fn still_current(&self) -> bool {
        self.matches(&self.path)
    }
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}
struct CliProbeCache {
    entries: std::sync::Mutex<Vec<CliObservation>>,
    query: tokio::sync::Mutex<()>,
}
impl CliProbeCache {
    const fn new() -> Self {
        Self {
            entries: std::sync::Mutex::new(Vec::new()),
            query: tokio::sync::Mutex::const_new(()),
        }
    }
    fn observed(&self, path: &Path) -> Option<CliObservation> {
        self.entries
            .lock()
            .ok()?
            .iter()
            .find(|entry| entry.matches(path))
            .cloned()
    }
    fn record(&self, entry: CliObservation) {
        if let Ok(mut cache) = self.entries.lock() {
            cache.retain(|old| old.path != entry.path);
            if cache.len() >= 4 {
                cache.remove(0);
            }
            cache.push(entry);
        }
    }
}
static CLI_CACHE: CliProbeCache = CliProbeCache::new();
const TRANSIENT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// App-only business fixture. It can populate a measurement/cache observation,
/// but inventory_execution rejects it before the real native factory.
#[cfg(test)]
pub(crate) fn cache_fixture_observation(path: &Path) -> CliObservation {
    let file = std::fs::File::open(path).unwrap();
    let mut snapshot = Snapshot::unavailable("Business observation fixture");
    snapshot.binary_sha256 = Some(super::binary_digest(path).unwrap());
    snapshot.byte_identity_scope = "cli-executable".into();
    let entry = CliObservation {
        admission: CliAdmission::ObservationFixture,
        snapshot,
        #[cfg(windows)]
        windows_tailscale_v2: false,
        path: path.into(),
        stamp: file_stamp(&file.metadata().unwrap()),
        #[cfg(windows)]
        file_id: crate::windows_file_id::identity(&file).unwrap(),
        file: std::sync::Arc::new(file),
        retry_at: None,
    };
    CLI_CACHE.record(entry.clone());
    entry
}

#[cfg(test)]
pub(crate) fn cached_cli(path: &Path) -> Option<CliObservation> {
    CLI_CACHE.observed(path)
}

async fn open_observation(path: &Path) -> Result<CliObservation, String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(5); // READ | DELETE: no in-place writes; allow normal atomic updater replacement.
        }
        let file = options.open(&path).map_err(|e| e.to_string())?;
        let stamp = file_stamp(&file.metadata().map_err(|e| e.to_string())?);
        let admitted = crate::runtime::core_identity::acquire_at(
            &path,
            crate::runtime::core_identity::ExecPurpose::TlsInventory,
        )
        .map_err(|e| e.to_string())?;
        let digest = admitted.binary_sha256().to_owned();
        let mut snapshot = Snapshot::unavailable("Core has no TLS capability report");
        snapshot.binary_sha256 = Some(digest);
        snapshot.byte_identity_scope = "cli-executable".into();
        #[cfg(windows)]
        let file_id = crate::windows_file_id::identity(&file).map_err(|e| e.to_string())?;
        let entry = CliObservation {
            admission: CliAdmission::Selected(admitted),
            snapshot,
            #[cfg(windows)]
            windows_tailscale_v2: false,
            path,
            file: std::sync::Arc::new(file),
            stamp,
            retry_at: Some(std::time::Instant::now()),
            #[cfg(windows)]
            file_id,
        };
        if !entry.still_current() {
            return Err("Core file identity changed while hashing".into());
        }
        Ok(entry)
    })
    .await
    .map_err(|e| e.to_string())?
}

enum ProbeFile {
    Native,
    #[cfg(all(test, unix))]
    ScriptFixture,
}

pub(crate) async fn probe_cli(path: &Path) -> Snapshot {
    match probe_cli_observation(path).await {
        Ok(entry) => entry.snapshot,
        Err(snapshot) => *snapshot,
    }
}

/// Return this query's retained file proof with its snapshot. A caller crossing
/// an await must not recover that proof from the bounded, shared lookup cache.
pub(crate) async fn probe_cli_observation(path: &Path) -> Result<CliObservation, Box<Snapshot>> {
    CLI_CACHE
        .probe_observation_at(path, std::time::Instant::now(), ProbeFile::Native)
        .await
}
impl CliProbeCache {
    #[cfg(all(test, unix))]
    async fn probe_at(
        &self,
        path: &Path,
        now: std::time::Instant,
        file_kind: ProbeFile,
    ) -> Snapshot {
        match self.probe_observation_at(path, now, file_kind).await {
            Ok(entry) => entry.snapshot,
            Err(snapshot) => *snapshot,
        }
    }

    async fn probe_observation_at(
        &self,
        path: &Path,
        now: std::time::Instant,
        file_kind: ProbeFile,
    ) -> Result<CliObservation, Box<Snapshot>> {
        let fresh = |entry: &CliObservation| entry.retry_at.is_none_or(|retry| now < retry);
        if let Some(entry) = self.observed(path).filter(fresh) {
            return Ok(entry);
        }
        let _query = self.query.lock().await;
        if let Some(entry) = self.observed(path).filter(fresh) {
            return Ok(entry);
        }
        // A temporary query failure invalidates the result, not the proven file
        // bytes. Retry that same retained object without hashing it again.
        let mut entry = match self.observed(path) {
            Some(entry) => entry,
            None => match open_observation(path).await {
                Ok(entry) => entry,
                Err(reason) => return Err(Box::new(Snapshot::unavailable(reason))),
            },
        };
        use std::io::{Read, Seek};
        let mut magic = [0_u8; 2];
        let wrapper = entry.file.try_clone().is_ok_and(|mut file| {
            file.rewind().is_ok() && file.read_exact(&mut magic).is_ok() && &magic == b"#!"
        });
        let permit_fixture = match file_kind {
            ProbeFile::Native => false,
            #[cfg(all(test, unix))]
            ProbeFile::ScriptFixture => true,
        };
        let queried = if wrapper && !permit_fixture {
            QueryObservation {
                snapshot: Snapshot {
                    binary_sha256: entry.snapshot.binary_sha256.clone(),
                    byte_identity_scope: "cli-executable".into(),
                    ..Snapshot::unavailable(
                        "Native-core capabilities unavailable for a script wrapper",
                    )
                },
                retryable: false,
                #[cfg(windows)]
                windows_tailscale_v2: false,
            }
        } else {
            query_observation(&entry).await
        };
        entry.snapshot = queried.snapshot;
        #[cfg(windows)]
        {
            entry.windows_tailscale_v2 = queried.windows_tailscale_v2;
        }
        entry.retry_at = queried
            .retryable
            .then(|| std::time::Instant::now() + TRANSIENT_RETRY_DELAY);
        if !entry.still_current() {
            return Err(Box::new(Snapshot::unavailable(
                "Core changed during capability query",
            )));
        }
        self.record(entry.clone());
        Ok(entry)
    }
}

#[cfg(all(test, unix))]
async fn query_cli(path: &Path) -> Snapshot {
    match open_observation(path).await {
        Ok(entry) => query_observation(&entry).await.snapshot,
        Err(reason) => Snapshot::unavailable(reason),
    }
}

struct QueryObservation {
    snapshot: Snapshot,
    retryable: bool,
    #[cfg(windows)]
    windows_tailscale_v2: bool,
}

fn unsupported_capability_command(stdout: &str, stderr: &str) -> bool {
    // Only explicit CLI dispatch rejection attests a stable old interface.
    // Spawn/admission/cleanup/timeouts and arbitrary nonzero exits are transient.
    [stdout, stderr]
        .iter()
        .flat_map(|text| text.lines())
        .any(|line| {
            line.contains("unknown command \"tls-fingerprints\"")
                || line.contains("No help topic for 'tls-fingerprints'")
        })
}
async fn query_observation(entry: &CliObservation) -> QueryObservation {
    let mut observed_digest = None;
    let mut retryable = true;
    #[cfg(windows)]
    let mut windows_tailscale_v2 = false;
    let result = async {
        if !entry.still_current() {
            return Err("Core file identity changed before query".into());
        }
        let before = entry
            .snapshot
            .binary_sha256
            .clone()
            .ok_or("Missing core digest")?;
        observed_digest = Some(before.clone());
        let result = polaris_core_supervisor::run_tls_fingerprint_query(
            entry.admission.inventory_execution()?,
            std::time::Duration::from_secs(5),
        )
        .await
        .map_err(|e| e.to_string())?;
        if !entry.still_current() {
            observed_digest = None;
            return Err("Core bytes changed during capability query".into());
        }
        let raw = match result {
            polaris_core_supervisor::RawCheck::Done {
                success: true,
                stdout,
                stderr,
            } => {
                #[cfg(windows)]
                {
                    windows_tailscale_v2 = stderr.lines().any(|line| {
                        line.strip_prefix("polaris-startup-capability: ")
                            == Some(crate::runtime::windows_directory::HOT_CHILD_V2)
                    });
                }
                #[cfg(not(windows))]
                let _ = stderr;
                stdout
            }
            polaris_core_supervisor::RawCheck::Done {
                success: false,
                stdout,
                stderr,
            } => {
                retryable = !unsupported_capability_command(&stdout, &stderr);
                return Err(format!(
                    "Selected core TLS capability query rejected: {stderr}{stdout}"
                ));
            }
            other => {
                return Err(format!(
                    "Selected core TLS capability query unavailable: {other:?}"
                ))
            }
        };
        let mut snapshot = Snapshot::from_loaded(&raw, &before)?;
        snapshot.observation_scope = "cli-probe-process".into();
        snapshot.byte_identity_scope = "cli-executable".into();
        Ok(snapshot)
    };
    match result.await {
        Ok(snapshot) => QueryObservation {
            snapshot,
            retryable: false,
            #[cfg(windows)]
            windows_tailscale_v2,
        },
        Err(reason) => QueryObservation {
            snapshot: Snapshot {
                binary_sha256: observed_digest,
                byte_identity_scope: "cli-executable".into(),
                ..Snapshot::unavailable(reason)
            },
            retryable,
            #[cfg(windows)]
            windows_tailscale_v2: false,
        },
    }
}

#[cfg(test)]
#[path = "tests/cli.rs"]
mod tests;
