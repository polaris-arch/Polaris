//! Actual selected CLI / loaded libbox capabilities. No manifest-version inference.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

const MAX_DOCUMENT: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Profile {
    pub id: String,
    pub display_name: String,
    pub client: String,
    pub template_version: String,
    pub selection: String,
    #[serde(rename = "templateOffersX25519MLKEM768")]
    pub template_offers_x25519_mlkem768: Option<bool>,
}

/// Preserve source/module/modified/Go evidence verbatim, including unknowns.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Capabilities {
    pub schema: String,
    pub enabled: bool,
    pub core_version: String,
    pub source_commit: String,
    pub source_modified: Option<bool>,
    pub go_version: String,
    pub required_go_version: String,
    pub build_tags: String,
    pub os: String,
    pub arch: String,
    pub modules: Vec<Module>,
    pub default_fingerprint: String,
    pub profiles: Vec<Profile>,
    pub legacy_chrome_aliases: Vec<String>,
    #[serde(rename = "shadowTLSSessionIDWithECHSupported")]
    pub shadow_tls_session_id_with_ech_supported: bool,
    pub curve_preferences_supported: bool,
    #[serde(rename = "realityX25519MLKEM768")]
    pub reality_x25519_mlkem768: String,
    pub random_semantics: String,
    pub randomized_semantics: String,
    pub negotiation_evidence: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Module {
    path: String,
    version: String,
    sum: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    replace: Option<Box<Module>>,
}

impl Capabilities {
    /// Shared bounded document parser; parsing does not create execution evidence.
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        if raw.len() > MAX_DOCUMENT {
            return Err("TLS capability report exceeds its bound".into());
        }
        let raw_value: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
        let required = [
            "schema",
            "enabled",
            "coreVersion",
            "sourceCommit",
            "sourceModified",
            "goVersion",
            "requiredGoVersion",
            "buildTags",
            "os",
            "arch",
            "modules",
            "defaultFingerprint",
            "profiles",
            "legacyChromeAliases",
            "shadowTLSSessionIDWithECHSupported",
            "curvePreferencesSupported",
            "realityX25519MLKEM768",
            "randomSemantics",
            "randomizedSemantics",
            "negotiationEvidence",
        ];
        if required.iter().any(|key| raw_value.get(key).is_none())
            || raw_value["profiles"].as_array().is_some_and(|profiles| {
                profiles
                    .iter()
                    .any(|p| p.get("templateOffersX25519MLKEM768").is_none())
            })
        {
            return Err("Incomplete TLS capability report".into());
        }
        let doc: Capabilities =
            serde_json::from_str(raw).map_err(|e| format!("Invalid TLS capability report: {e}"))?;
        let ids: BTreeSet<&str> = doc.profiles.iter().map(|p| p.id.as_str()).collect();
        let aliases: BTreeSet<&str> = doc
            .legacy_chrome_aliases
            .iter()
            .map(String::as_str)
            .collect();
        if doc.schema != "polaris-tls-fingerprint-capabilities-v1"
            || doc.profiles.len() > 16
            || doc.modules.len() > 2
            || ids.len() != doc.profiles.len()
            || aliases.len() != doc.legacy_chrome_aliases.len()
            || doc.legacy_chrome_aliases.len() > 5
            || doc.shadow_tls_session_id_with_ech_supported
            || doc.curve_preferences_supported
            || (!doc.enabled && (!ids.is_empty() || !aliases.is_empty()))
            || (!doc.source_commit.is_empty()
                && (doc.source_commit.len() != 40
                    || !doc
                        .source_commit
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())))
            || doc.profiles.iter().any(|p| {
                !polaris_config_engine::user_config::utls::SUPPORTED_PROFILES
                    .contains(&p.id.as_str())
                    || [
                        "chrome_psk",
                        "chrome_psk_shuffle",
                        "chrome_padding_psk_shuffle",
                        "chrome_pq",
                        "chrome_pq_psk",
                    ]
                    .contains(&p.id.as_str())
                    || !["profile", "process-browser", "process-seeded-generator"]
                        .contains(&p.selection.as_str())
            })
            || aliases.iter().any(|id| {
                ![
                    "chrome_psk",
                    "chrome_psk_shuffle",
                    "chrome_padding_psk_shuffle",
                    "chrome_pq",
                    "chrome_pq_psk",
                ]
                .contains(id)
            })
        {
            return Err("Unsupported TLS capability schema or inventory".into());
        }
        Ok(doc)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    /// CLI random selection belongs to the probe process, not the running main.
    pub observation_scope: String,
    pub byte_identity_scope: String,
    /// Hash of executable bytes + capability document; never a version label.
    pub identity: Option<String>,
    pub binary_sha256: Option<String>,
    pub document: Option<Capabilities>,
    pub unavailable_reason: Option<String>,
}

impl Snapshot {
    pub(crate) fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            observation_scope: "unavailable".into(),
            byte_identity_scope: "unavailable".into(),
            identity: None,
            binary_sha256: None,
            document: None,
            unavailable_reason: Some(reason.into()),
        }
    }
    /// Data-only strict provenance parser. The caller must separately bind the
    /// authenticated channel, active incarnation, CoreId and retained birth.
    pub(crate) fn from_authenticated_document(
        raw: &str,
        source: &str,
        os: &str,
        arch: &str,
        binary_sha256: &str,
    ) -> Result<Self, String> {
        if source.len() != 40
            || !source
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("Selected Core source unavailable".into());
        }
        let actual = Self::from_loaded(raw, binary_sha256)?;
        let doc = actual
            .document
            .as_ref()
            .ok_or("Missing running capability document")?;
        if doc.source_commit != source
            || doc.source_modified != Some(false)
            || doc.os != os
            || doc.arch != arch
        {
            return Err("Running TLS source/target differs from selected Core".into());
        }
        Ok(actual)
    }
    #[cfg(any(test, target_os = "android", target_os = "ios"))]
    pub(crate) fn from_native(raw: Option<&str>, binary_sha256: &str, scope: &str) -> Self {
        if binary_sha256.len() != 64
            || !binary_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Self::unavailable("Loaded core byte identity is invalid");
        }
        let mut snapshot = match raw {
            Some(raw) => Self::from_loaded(raw, binary_sha256).unwrap_or_else(Self::unavailable),
            None => Self::unavailable("Loaded core has no TLS capability report"),
        };
        snapshot.binary_sha256 = Some(binary_sha256.into());
        snapshot.byte_identity_scope = scope.into();
        snapshot
    }

    pub(crate) fn from_loaded(raw: &str, binary_sha256: &str) -> Result<Self, String> {
        if raw.len() > MAX_DOCUMENT
            || binary_sha256.len() != 64
            || !binary_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err("Invalid loaded-core capability identity".into());
        }
        let doc = Capabilities::parse(raw)?;
        let identity = polaris_updater::sha256_hex(
            &serde_json::to_vec(&(binary_sha256, &doc)).map_err(|e| e.to_string())?,
        );
        Ok(Self {
            observation_scope: "loaded-libbox".into(),
            byte_identity_scope: "loaded-native-container".into(),
            identity: Some(identity),
            binary_sha256: Some(binary_sha256.into()),
            document: Some(doc),
            unavailable_reason: None,
        })
    }

    /// Check only generated uTLS fields; QUIC/custom TLS policies stay untouched.
    pub(crate) fn validate_config(&self, value: &Value) -> Result<(), String> {
        let Some(doc) = &self.document else {
            // Old cores retain their existing settings and go through real check.
            return Ok(());
        };
        fn visit(value: &Value, doc: &Capabilities) -> Result<(), String> {
            match value {
                Value::Object(map) => {
                    if let Some(tls) = map.get("tls").and_then(Value::as_object) {
                        if let Some(utls) = tls.get("utls") {
                            if utls["enabled"].as_bool() == Some(true) {
                                let id = utls["fingerprint"].as_str().unwrap_or("");
                                if !doc.enabled
                                    || (!id.is_empty()
                                        && !doc.profiles.iter().any(|p| p.id == id)
                                        && !doc.legacy_chrome_aliases.iter().any(|a| a == id))
                                {
                                    return Err(format!("The selected core does not support uTLS fingerprint {id:?}. Choose a supported fingerprint or the core default."));
                                }
                            }
                        }
                    }
                    for child in map.values() {
                        visit(child, doc)?;
                    }
                }
                Value::Array(items) => {
                    for child in items {
                        visit(child, doc)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }
        visit(value, doc)
    }
}

#[cfg(test)]
pub(crate) fn binary_digest(path: &Path) -> Result<String, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    polaris_updater::verify::sha256_reader_hex(f).map_err(|e| e.to_string())
}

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
    snapshot.binary_sha256 = Some(binary_digest(path).unwrap());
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
mod tests;
