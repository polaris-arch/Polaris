use super::lifecycle_state::LifecycleState;
use super::transport::{invoke, invoke_blocking, require_services, Channel, InvokeError};
use serde::de::DeserializeOwned;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
static STATUS_OBSERVER: OnceLock<StatusObserver> = OnceLock::new();
static STATE: OnceLock<Mutex<LifecycleState>> = OnceLock::new();

struct StatusObserver {
    executor: tokio::runtime::Handle,
    publish: Box<dyn Fn() + Send + Sync>,
}

pub fn notify_vpn_status_changed() {
    if let Some(observer) = STATUS_OBSERVER.get() {
        (observer.publish)();
    }
}

/// Registers the existing Swift services on the UIKit main thread before any native dispatch.
pub fn initialize_native_services() -> Result<(), String> {
    super::transport::initialize()
}

/// Keeps a file that only matters to this device out of system backups.
pub fn exclude_from_backup(path: &std::path::Path) -> Result<(), String> {
    require_services()?;
    invoke_blocking::<serde_json::Value>("excludeFromBackup", serde_json::json!({ "path": path }))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// Keeps the App running after it leaves the foreground, until dropped or the system's limit.
pub struct BackgroundTime(Option<std::num::NonZeroU64>);

extern "C" {
    fn polaris_ios_begin_background_time(context: usize, receive: extern "C" fn(usize, u64));
    fn polaris_ios_end_background_time(lease: u64);
}

/// Connecting and disconnecting both take several steps that only the App can carry out.
pub async fn background_time() -> BackgroundTime {
    use tokio::sync::oneshot;

    extern "C" fn received(context: usize, lease: u64) {
        // UIKit delivers a single reply on its main actor. If this future
        // was cancelled, the unsent grant drops and releases the same lease.
        let sender = unsafe { Box::from_raw(context as *mut oneshot::Sender<BackgroundTime>) };
        let _ = sender.send(BackgroundTime(std::num::NonZeroU64::new(lease)));
    }

    let (send, receive) = oneshot::channel();
    let context = Box::into_raw(Box::new(send)) as usize;
    unsafe { polaris_ios_begin_background_time(context, received) };
    receive.await.unwrap_or(BackgroundTime(None))
}

impl Drop for BackgroundTime {
    fn drop(&mut self) {
        if let Some(lease) = self.0 {
            // UIKit dispatches the release on the same owner as expiration.
            unsafe { polaris_ios_end_background_time(lease.get()) };
        }
    }
}

/// Widgets and controls reread the shared state files.
pub fn reload_quick_controls() {
    if let Some(observer) = STATUS_OBSERVER.get() {
        observer.executor.spawn(async move {
            let _ = invoke::<serde_json::Value>("reloadQuickControls", serde_json::json!({})).await;
        });
    }
}

fn state() -> &'static Mutex<LifecycleState> {
    STATE.get_or_init(|| Mutex::new(LifecycleState::default()))
}

/// Starts the process's sole NE liveness observer on the application's executor.
/// Its published wake is separate from custody or Go disposal evidence.
pub fn start_status_observation(
    executor: tokio::runtime::Handle,
    publish: impl Fn() + Send + Sync + 'static,
) -> Result<(), String> {
    require_services()?;
    STATUS_OBSERVER
        .set(StatusObserver {
            executor: executor.clone(),
            publish: Box::new(publish),
        })
        .map_err(|_| "iOS VPN status observation started twice")?;
    executor.spawn(async move {
        let wake = Arc::new(tokio::sync::Notify::new());
        let events = {
            let wake = wake.clone();
            Channel::new(move |_| wake.notify_one())
        };
        run_status_observer(
            &wake,
            || read_status(false),
            || async {
                call::<serde_json::Value>(
                    "observeStatusEvents",
                    serde_json::json!({ "events": events }),
                    10,
                    None,
                    None,
                )
                .await
                .is_ok()
            },
            notify_vpn_status_changed,
        )
        .await;
    });
    Ok(())
}

/// Read back NE liveness when the admitted observer is invalidated. The
/// caller owns the one task and the wake transport. Neither a wake nor the
/// emitted change is permission to adopt a tunnel or dispose of its process.
async fn run_status_observer<Read, Register>(
    wake: &tokio::sync::Notify,
    mut read: impl FnMut() -> Read,
    mut register: impl FnMut() -> Register,
    mut publish: impl FnMut(),
) where
    Read: std::future::Future<Output = Result<TunnelStatus, String>>,
    Register: std::future::Future<Output = bool>,
{
    const MAX_RETRY: Duration = Duration::from_secs(64);
    let mut before = None;
    let mut retry = Duration::from_secs(1);
    let mut registered = false;
    loop {
        let session = read().await;
        // A failed Stop or a killed provider becomes recoverable when
        // the old provider process exits, which neither NE nor the
        // provider reports. Only such blocked or unread states poll.
        let settled = session.as_ref().is_ok_and(|session| {
            session.active
                || !session.profile_exists
                || session.require_idle().is_ok()
                || session.permits_start_after_provider_exit()
        });
        let current = session.ok().map(|session| {
            let healthy = session.require_ready().is_ok();
            (
                session.status,
                session.active,
                session.running,
                session.is_closing(),
                healthy,
                session.stop_cleanup_failed,
                session.permits_start_after_provider_exit(),
                session.session_id,
                session.request_id,
                session.config_digest,
                session.extension_generation,
            )
        });
        if current != before {
            before = current;
            publish();
        }
        if !registered {
            // Retry the same channel. Swift installs its NE observers only once,
            // including when the original call succeeded after Rust timed out.
            registered = register().await;
            if registered {
                retry = Duration::from_secs(1);
            } else {
                tokio::time::sleep(retry).await;
                retry = (retry * 2).min(MAX_RETRY);
            }
            // The NE state may have changed between the read and registration.
            continue;
        }
        // Backoff 1..64 s (about two minutes) after each wake, then wait.
        if !settled && retry <= MAX_RETRY {
            if tokio::time::timeout(retry, wake.notified()).await.is_ok() {
                retry = Duration::from_secs(1);
            } else {
                retry *= 2;
            }
        } else {
            wake.notified().await;
            retry = Duration::from_secs(1);
        }
    }
}

#[derive(Debug)]
pub enum AppGroupDirectoryError {
    ContainerUnavailable(String),
    StorageUnavailable(String),
    InvalidReceipt,
}

impl std::fmt::Display for AppGroupDirectoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ContainerUnavailable(message) | Self::StorageUnavailable(message) => {
                f.write_str(message)
            }
            Self::InvalidReceipt => f.write_str("The iOS App Group did not return a valid receipt"),
        }
    }
}

pub fn app_group_directory(create: bool) -> Result<std::path::PathBuf, AppGroupDirectoryError> {
    use std::ffi::{c_char, CStr};
    use AppGroupDirectoryError as Error;
    type Receipt = Result<std::path::PathBuf, Error>;
    extern "C" {
        fn polaris_ios_app_group_directory(
            create: bool,
            context: *mut std::ffi::c_void,
            receive: extern "C" fn(*mut std::ffi::c_void, u8, *const c_char),
        );
    }
    extern "C" fn receive(receipt: *mut std::ffi::c_void, status: u8, value: *const c_char) {
        // The synchronous Swift callback borrows both pointers only here.
        let response = unsafe { CStr::from_ptr(value) }.to_str();
        let result = match (status, response) {
            (0, Ok(path)) if std::path::Path::new(path).is_absolute() => Ok(path.into()),
            (1, Ok(error)) => Err(Error::ContainerUnavailable(error.into())),
            (2, Ok(error)) => Err(Error::StorageUnavailable(error.into())),
            _ => Err(Error::InvalidReceipt),
        };
        unsafe { *receipt.cast::<Receipt>() = result };
    }
    let mut result = Err(Error::InvalidReceipt);
    unsafe {
        polaris_ios_app_group_directory(create, std::ptr::from_mut(&mut result).cast(), receive)
    };
    result
}

pub fn shared_directory() -> Result<std::path::PathBuf, String> {
    app_group_directory(true).map_err(|error| error.to_string())
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStatus {
    pub status: i32,
    pub running: bool,
    pub active: bool,
    #[serde(default)]
    pub stop_in_flight: bool,
    pub profile_exists: bool,
    pub ownership: String,
    pub session_id: Option<String>,
    pub request_id: Option<String>,
    pub config_digest: Option<String>,
    pub runtime_stopped: Option<bool>,
    pub cleanup_evidence: String,
    pub cleanup_error: Option<String>,
    #[serde(default)]
    pub stop_cleanup_failed: bool,
    pub failed_stop_recovery_blocker: Option<String>,
    pub last_error: Option<String>,
    pub lifecycle: Option<String>,
    pub extension_generation: Option<u64>,
    pub uncertain_settings_generation: Option<u64>,
    #[serde(default)]
    pub provider_exited_without_stores: bool,
    failed_stop_empty_runs: Option<BTreeMap<String, String>>,
    pub system_disconnect_error: Option<String>,
    pub tailscale_store_scope: Option<TailscaleStoreExport>,
    managed_cold_store_cohort: Option<String>,
    reload_store_runs: Option<Vec<NativeReloadStoreRuns>>,
    tailscale_store_retirement: Option<NativeScopedRetirement>,
    tailscale_directory_retirement: Option<NativeDirectoryRetirement>,
}

pub use polaris_mesh::tailscale_state::retirement::{
    TailscaleProfileState, TailscaleStateFileState, TailscaleStoreExport,
    TailscaleStoreRetirementInstance, TailscaleStoreRetirementNode, TailscaleWriterState,
};

pub use polaris_mesh::tailscale_state::directory_retirement::{
    TailscaleDirectoryExport, TailscaleDirectoryInstance,
};

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeDirectoryRetirement {
    contract_version: String,
    #[serde(rename = "sessionID")]
    session_id: String,
    #[serde(rename = "startRequestID")]
    start_request_id: String,
    config_digest: String,
    source_extension_generation: u64,
    stop_extension_generation: u64,
    #[serde(rename = "stopRequestID")]
    stop_request_id: String,
    observation_nonce: String,
    global_cleanup_evidence: String,
    original_scope: TailscaleDirectoryExport,
    directory_retirement: TailscaleDirectoryExport,
}

/// Original native Stop custody, separate from authentication projection.
/// This is not a deletion permit: consumers must still bind the durable intent,
/// acquire the exclusive incarnation lease and recheck the directory object.
#[derive(Clone, Debug)]
pub struct TailscaleDirectoryRetirementReceipt(NativeDirectoryRetirement);
impl TailscaleDirectoryRetirementReceipt {
    pub fn instances(&self) -> &[TailscaleDirectoryInstance] {
        self.0.directory_retirement.instances()
    }
    pub fn session_id(&self) -> &str {
        &self.0.session_id
    }
    pub fn start_request_id(&self) -> &str {
        &self.0.start_request_id
    }
    pub fn config_digest(&self) -> &str {
        &self.0.config_digest
    }
    pub fn source_extension_generation(&self) -> u64 {
        self.0.source_extension_generation
    }
    pub fn stop_extension_generation(&self) -> u64 {
        self.0.stop_extension_generation
    }
    pub fn stop_request_id(&self) -> &str {
        &self.0.stop_request_id
    }
    pub fn observation_nonce(&self) -> &str {
        &self.0.observation_nonce
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeScopedRetirement {
    contract_version: String,
    #[serde(rename = "sessionID")]
    session_id: String,
    #[serde(rename = "startRequestID")]
    start_request_id: String,
    config_digest: String,
    source_extension_generation: u64,
    stop_extension_generation: u64,
    #[serde(rename = "stopRequestID")]
    stop_request_id: String,
    observation_nonce: String,
    global_cleanup_evidence: String,
    store_retirement: TailscaleStoreExport,
}

/// Issued only after the original Stop's fresh nonce-bound provider response.
/// This proves scoped StateStore writers, never global resource cleanup.
#[derive(Clone, Debug)]
pub struct TailscaleStoreRetirementReceipt(NativeScopedRetirement);
impl TailscaleStoreRetirementReceipt {
    pub fn session_id(&self) -> &str {
        &self.0.session_id
    }
    pub fn start_request_id(&self) -> &str {
        &self.0.start_request_id
    }
    pub fn config_digest(&self) -> &str {
        &self.0.config_digest
    }
    pub fn source_extension_generation(&self) -> u64 {
        self.0.source_extension_generation
    }
    pub fn stop_extension_generation(&self) -> u64 {
        self.0.stop_extension_generation
    }
    pub fn stop_request_id(&self) -> &str {
        &self.0.stop_request_id
    }
    pub fn observation_nonce(&self) -> &str {
        &self.0.observation_nonce
    }
    pub fn instances(&self) -> &[TailscaleStoreRetirementInstance] {
        self.0.store_retirement.instances()
    }
}

#[derive(Debug)]
pub struct StoppedSessionReceipt {
    snapshot: TunnelStatus,
    retirement: Option<TailscaleStoreRetirementReceipt>,
    directory_retirement: Option<TailscaleDirectoryRetirementReceipt>,
}
impl StoppedSessionReceipt {
    fn from_stop(snapshot: TunnelStatus, request_id: &str, nonce: &str) -> Self {
        let retirement = snapshot
            .tailscale_store_retirement
            .as_ref()
            .filter(|wire| {
                wire.contract_version == "polaris-ios-ts-store-retirement-v1"
                    && wire.global_cleanup_evidence == "CleanupUnknown"
                    && snapshot.cleanup_evidence == "CleanupUnknown"
                    && !snapshot.active
                    && !snapshot.running
                    && matches!(snapshot.status, 0 | 1)
                    && snapshot.runtime_stopped == Some(true)
                    && snapshot.lifecycle.as_deref() == Some("stopped")
                    && snapshot.ownership == "ownedSessionReported"
                    && snapshot.cleanup_error.is_none()
                    && snapshot.last_error.is_none()
                    && snapshot.uncertain_settings_generation.is_none()
                    && !wire.session_id.is_empty()
                    && !wire.start_request_id.is_empty()
                    && snapshot.session_id.as_deref() == Some(wire.session_id.as_str())
                    && snapshot.request_id.as_deref() == Some(wire.start_request_id.as_str())
                    && snapshot.config_digest.as_deref() == Some(wire.config_digest.as_str())
                    && snapshot.extension_generation == Some(wire.stop_extension_generation)
                    && wire.source_extension_generation > 0
                    && wire.source_extension_generation.checked_add(1)
                        == Some(wire.stop_extension_generation)
                    && wire.stop_request_id == request_id
                    && !request_id.is_empty()
                    && wire.observation_nonce == nonce
                    && !nonce.is_empty()
                    && wire
                        .store_retirement
                        .validate_history(&wire.config_digest, true)
                        .is_ok()
            })
            .cloned()
            .map(TailscaleStoreRetirementReceipt);
        let directory_retirement = snapshot
            .tailscale_directory_retirement
            .as_ref()
            .filter(|wire| {
                wire.contract_version == "polaris-ios-ts-directory-retirement-v1"
                    && wire.global_cleanup_evidence == "CleanupUnknown"
                    && snapshot.cleanup_evidence == "CleanupUnknown"
                    && !snapshot.active
                    && !snapshot.running
                    && matches!(snapshot.status, 0 | 1)
                    && snapshot.runtime_stopped == Some(true)
                    && snapshot.lifecycle.as_deref() == Some("stopped")
                    && snapshot.ownership == "ownedSessionReported"
                    && snapshot.cleanup_error.is_none()
                    && snapshot.last_error.is_none()
                    && snapshot.uncertain_settings_generation.is_none()
                    && !wire.session_id.is_empty()
                    && !wire.start_request_id.is_empty()
                    && snapshot.session_id.as_deref() == Some(wire.session_id.as_str())
                    && snapshot.request_id.as_deref() == Some(wire.start_request_id.as_str())
                    && snapshot.config_digest.as_deref() == Some(wire.config_digest.as_str())
                    && snapshot.extension_generation == Some(wire.stop_extension_generation)
                    && wire.source_extension_generation > 0
                    && wire.source_extension_generation.checked_add(1)
                        == Some(wire.stop_extension_generation)
                    && wire.stop_request_id == request_id
                    && !request_id.is_empty()
                    && wire.observation_nonce == nonce
                    && !nonce.is_empty()
                    && wire
                        .directory_retirement
                        .instances()
                        .iter()
                        .any(|run| !run.nodes.is_empty())
                    && wire
                        .original_scope
                        .validate(&wire.config_digest, false)
                        .is_ok()
                    && wire.original_scope.observed_runs().is_ok_and(|originals| {
                        wire.directory_retirement
                            .validate_observed_runs(&originals, true)
                            .is_ok()
                    })
            })
            .cloned()
            .map(TailscaleDirectoryRetirementReceipt);
        Self {
            snapshot,
            retirement,
            directory_retirement,
        }
    }
    pub fn snapshot(&self) -> &TunnelStatus {
        &self.snapshot
    }
    pub fn directory_retirement(&self) -> Option<&TailscaleDirectoryRetirementReceipt> {
        self.directory_retirement.as_ref()
    }
    pub fn retirement(&self) -> Option<&TailscaleStoreRetirementReceipt> {
        self.retirement.as_ref()
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeNoStoreTerminal {
    contract_version: String,
    #[serde(rename = "requestID")]
    request_id: String,
    start_intent_finished: bool,
    submission_attempted: bool,
    store_construction: String,
}

struct NativeStartCell {
    owner: Arc<()>,
    native_generation: u64,
    shared_generation: u64,
    request_id: String,
    config: String,
    no_store: OnceLock<NativeNoStoreTerminal>,
    dispatched: std::sync::atomic::AtomicBool,
}

/// The one original dispatcher custody, retained before native submission.
#[derive(Clone)]
pub struct StartSessionCustody(Arc<NativeStartCell>);
impl std::fmt::Debug for StartSessionCustody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartSessionCustody")
            .field("request_id", &self.0.request_id)
            .field("native_generation", &self.0.native_generation)
            .field("shared_generation", &self.0.shared_generation)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct NativeNoStoreReceipt {
    owner: Arc<()>,
    request_id: String,
}
impl NativeNoStoreReceipt {
    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    pub fn belongs_to(&self, custody: &StartSessionCustody) -> bool {
        Arc::ptr_eq(&self.owner, &custody.0.owner) && self.request_id == custody.0.request_id
    }
}
impl StartSessionCustody {
    pub fn native_generation(&self) -> u64 {
        self.0.native_generation
    }
    pub fn shared_generation(&self) -> u64 {
        self.0.shared_generation
    }
    pub fn request_id(&self) -> &str {
        &self.0.request_id
    }
    fn retain_no_store(&self, terminal: &NativeNoStoreTerminal) {
        if terminal.contract_version == "polaris-ios-native-no-store-v1"
            && terminal.request_id == self.0.request_id
            && terminal.start_intent_finished
            && !terminal.submission_attempted
            && terminal.store_construction == "NoStoreConstruction"
        {
            let _ = self.0.no_store.set(terminal.clone());
        }
    }
    pub fn no_store_terminal(&self) -> Option<NativeNoStoreReceipt> {
        self.0.no_store.get().map(|_| NativeNoStoreReceipt {
            owner: self.0.owner.clone(),
            request_id: self.0.request_id.clone(),
        })
    }
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum NativeStartResponse {
    NoStore {
        #[serde(rename = "nativeNoStoreTerminal")]
        terminal: NativeNoStoreTerminal,
        #[serde(rename = "startError")]
        error: String,
    },
    Ready(Box<TunnelStatus>),
}

/// An ordinary action session receipt, produced only by this start adapter.
/// It grants neither Go disposal evidence nor TS state ownership.
#[derive(Clone, Debug)]
pub struct ReadySessionReceipt {
    native_generation: u64,
    shared_generation: u64,
    session_id: String,
    request_id: String,
    config_digest: String,
    extension_generation: u64,
    original_instances: Vec<TailscaleStoreRetirementInstance>,
    managed_cold_store_scope: Option<ManagedColdStoreScope>,
    managed_directory: bool,
    submitted_runtime_digests: Arc<Mutex<BTreeSet<String>>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeTailscaleStartupCohort {
    contract_version: String,
    census_complete: bool,
    parent: TailscaleStoreRetirementInstance,
    initial_children: Vec<TailscaleStoreRetirementInstance>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeReloadStoreRuns {
    generation: u64,
    parent: NativeStoreRunIdentity,
    initial_children: Vec<NativeStoreRunIdentity>,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeStoreRunIdentity {
    run_nonce: String,
    config_digest: String,
}

impl TunnelStatus {
    fn reload_store_runs(
        &self,
        generation: u64,
        current: &[TailscaleStoreRetirementInstance],
    ) -> Result<BTreeMap<&str, u64>, String> {
        let mut births = BTreeMap::new();
        let Some(reloads) = self.reload_store_runs.as_deref() else {
            return Ok(births);
        };
        let mismatch = || "ReadyUnknown: Native reload parent or child census differs".to_owned();
        if reloads
            .last()
            .is_none_or(|reload| reload.generation != generation)
        {
            return Err(mismatch());
        }
        let mut last = None::<u64>;
        for reload in reloads {
            if reload.generation == 0
                || last.is_some_and(|last| last.checked_add(1) != Some(reload.generation))
            {
                return Err(mismatch());
            }
            for birth in std::iter::once(&reload.parent).chain(&reload.initial_children) {
                let row = current
                    .iter()
                    .find(|row| row.run_nonce == birth.run_nonce)
                    .ok_or_else(mismatch)?;
                if row.config_digest != birth.config_digest
                    || births
                        .insert(birth.run_nonce.as_str(), reload.generation)
                        .is_some()
                {
                    return Err(mismatch());
                }
                if birth.run_nonce == reload.parent.run_nonce
                    && (row.terminal == TailscaleWriterState::Unknown)
                        != (reload.generation == generation)
                {
                    return Err(mismatch());
                }
            }
            last = Some(reload.generation);
        }
        Ok(births)
    }
}

/// Initial scopes attested by the original managed CommandServer's Start call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedColdStoreScope(Vec<TailscaleStoreRetirementNode>);

impl ManagedColdStoreScope {
    fn from_start(
        raw_digest: &str,
        stores: &TailscaleStoreExport,
        document: &str,
    ) -> Result<Option<Self>, String> {
        let mismatch = || "ReadyUnknown: Managed cold Tailscale census differs".to_owned();
        if document.len() > 256 * 1024 {
            return Err(mismatch());
        }
        let cohort: NativeTailscaleStartupCohort =
            serde_json::from_str(document).map_err(|_| mismatch())?;
        let parent = &cohort.parent;
        let children = &cohort.initial_children;
        if cohort.contract_version != "polaris-ts-startup-cohort-v1"
            || !cohort.census_complete
            || parent.config_digest != raw_digest
            || (!children.is_empty() && !parent.nodes.is_empty())
            || stores.instances().len() != children.len() + 1
        {
            return Err(mismatch());
        }
        // The physical birth digest is computed from the constructed graph;
        // it can differ from both the raw Start digest and the effective source.
        let child_digest = children.first().map(|run| run.config_digest.as_str());
        if children.iter().any(|child| {
            Some(child.config_digest.as_str()) != child_digest || child.nodes.len() != 1
        }) {
            return Err(mismatch());
        }
        let mut observed: std::collections::BTreeMap<_, _> = stores
            .instances()
            .iter()
            .map(|run| (run.run_nonce.as_str(), run))
            .collect();
        let mut tags = std::collections::BTreeSet::new();
        let mut paths = std::collections::BTreeSet::new();
        let mut nodes = Vec::with_capacity(parent.nodes.len() + children.len());
        for member in std::iter::once(parent).chain(children) {
            let store = observed
                .remove(member.run_nonce.as_str())
                .ok_or_else(mismatch)?;
            if member.config_digest != store.config_digest
                || member.terminal != TailscaleWriterState::Unknown
                || member.terminal != store.terminal
                || member.nodes != store.nodes
            {
                return Err(mismatch());
            }
            for node in &store.nodes {
                if node.writer_state != TailscaleWriterState::Unknown
                    || !tags.insert(&node.tag)
                    || !paths.insert(&node.state_directory)
                {
                    return Err(mismatch());
                }
                nodes.push(node.clone());
            }
        }
        Ok((!children.is_empty()).then_some(Self(nodes)))
    }

    pub fn nodes(&self) -> &[TailscaleStoreRetirementNode] {
        &self.0
    }
}

struct ValidatedLiveScope {
    generation: u64,
    instances: Vec<TailscaleStoreRetirementInstance>,
    reload_parent_nonce: Option<String>,
}

// Shared validation does not construct either kind of native custody.
fn validate_reload_scope(
    session_id: &str,
    request_id: &str,
    config_digest: &str,
    extension_generation: u64,
    original_instances: &[TailscaleStoreRetirementInstance],
    submitted_runtime_digests: &BTreeSet<String>,
    snapshot: &TunnelStatus,
) -> Result<ValidatedLiveScope, String> {
    snapshot.require_ready()?;
    let mismatch =
        || "ReadyUnknown: Reload changed the original native owner or run census".to_owned();
    if snapshot.session_id.as_deref() != Some(session_id)
        || snapshot.request_id.as_deref() != Some(request_id)
        || snapshot.config_digest.as_deref() != Some(config_digest)
    {
        return Err(mismatch());
    }
    let generation = snapshot.extension_generation.ok_or_else(mismatch)?;
    let advance = generation
        .checked_sub(extension_generation)
        .ok_or_else(mismatch)?;
    let scope = snapshot
        .tailscale_store_scope
        .as_ref()
        .ok_or_else(mismatch)?;
    scope.validate_history(config_digest, false)?;
    let current = scope.instances();
    let births = snapshot.reload_store_runs(generation, current)?;
    let originals: BTreeSet<_> = original_instances
        .iter()
        .map(|run| run.run_nonce.as_str())
        .collect();
    if originals.is_empty() || originals.len() != original_instances.len() {
        return Err(mismatch());
    }
    for original in original_instances {
        let run = current
            .iter()
            .find(|run| run.run_nonce == original.run_nonce)
            .ok_or_else(mismatch)?;
        if run.config_digest != original.config_digest || run.nodes.len() != original.nodes.len() {
            return Err(mismatch());
        }
        if births
            .get(run.run_nonce.as_str())
            .is_some_and(|born| *born > extension_generation)
            || (original.census_complete && !run.census_complete)
            || (original.terminal != TailscaleWriterState::Unknown
                && original.terminal != run.terminal)
            || (run.terminal != TailscaleWriterState::Unknown && !run.census_complete)
        {
            return Err(mismatch());
        }
        if run.terminal != TailscaleWriterState::Unknown {
            let sealed = run
                .nodes
                .iter()
                .any(|node| node.writer_state == TailscaleWriterState::SealedDrained);
            if sealed != (run.terminal == TailscaleWriterState::SealedDrained) {
                return Err(mismatch());
            }
        }
        // The observed row may advance to a terminal or update file facts,
        // but its original nonce, digest, and physical scope remain bound.
        if !original.nodes.iter().all(|before| {
            run.nodes.iter().any(|after| {
                before.tag == after.tag
                    && before.state_directory == after.state_directory
                    && before.state_file == after.state_file
                    && (before.writer_state == TailscaleWriterState::Unknown
                        || before.writer_state == after.writer_state)
                    && (run.terminal == TailscaleWriterState::Unknown
                        || after.writer_state != TailscaleWriterState::Unknown)
            })
        }) {
            return Err(mismatch());
        }
    }
    let reloads = snapshot.reload_store_runs.as_deref().unwrap_or_default();
    let mut start_runs = reloads
        .iter()
        .filter(|reload| reload.generation > extension_generation)
        .count() as u64;
    for run in current
        .iter()
        .filter(|run| !originals.contains(run.run_nonce.as_str()))
    {
        if let Some(born) = births.get(run.run_nonce.as_str()) {
            if *born <= extension_generation {
                return Err(mismatch());
            }
        } else if reloads.is_empty()
            && submitted_runtime_digests.is_empty()
            && advance != 0
            && run.config_digest == config_digest
        {
            // Older providers lack typed reload evidence, and could only be
            // matched against the original config in a session with no Plans.
            start_runs += 1;
        } else if !submitted_runtime_digests.contains(&run.config_digest) {
            return Err(mismatch());
        }
    }
    if start_runs != advance {
        return Err(mismatch());
    }
    Ok(ValidatedLiveScope {
        generation,
        instances: current.to_vec(),
        reload_parent_nonce: reloads.last().map(|reload| reload.parent.run_nonce.clone()),
    })
}

impl ReadySessionReceipt {
    fn from_start(
        snapshot: &TunnelStatus,
        native_generation: u64,
        shared_generation: u64,
        request_id: &str,
    ) -> Result<Self, String> {
        snapshot.require_ready()?;
        if snapshot.request_id.as_deref() != Some(request_id) {
            return Err("ReadyUnknown: iOS start returned another request's receipt".into());
        }
        let scope = snapshot
            .tailscale_store_scope
            .as_ref()
            .ok_or("ReadyUnknown: Original Go instance scope is absent")?;
        let digest = snapshot.config_digest.as_deref().unwrap_or("");
        scope.validate_history(digest, false)?;
        let managed_cold_store_scope = snapshot
            .managed_cold_store_cohort
            .as_deref()
            .map(|document| ManagedColdStoreScope::from_start(digest, scope, document))
            .transpose()?
            .flatten();
        Ok(Self {
            native_generation,
            shared_generation,
            session_id: snapshot
                .session_id
                .clone()
                .ok_or("ReadyUnknown: missing session identity")?,
            request_id: request_id.to_owned(),
            config_digest: snapshot
                .config_digest
                .clone()
                .ok_or("ReadyUnknown: missing config digest")?,
            extension_generation: snapshot
                .extension_generation
                .ok_or("ReadyUnknown: missing extension generation")?,
            original_instances: scope.instances().to_vec(),
            managed_cold_store_scope,
            managed_directory: snapshot.managed_cold_store_cohort.is_some(),
            submitted_runtime_digests: Arc::default(),
        })
    }

    pub fn has_managed_directory(&self) -> bool {
        self.managed_directory
    }

    /// Called just before Apply on this same local Ready session.
    pub fn record_runtime_plan(&self, digest: &str) -> Result<(), String> {
        self.submitted_runtime_digests
            .lock()
            .map_err(|_| "ReadyUnknown: iOS runtime plan custody is unavailable")?
            .insert(digest.to_owned());
        Ok(())
    }

    pub fn submitted_runtime_digests(&self) -> Result<BTreeSet<String>, String> {
        self.submitted_runtime_digests
            .lock()
            .map(|digests| digests.clone())
            .map_err(|_| "ReadyUnknown: iOS runtime plan custody is unavailable".into())
    }

    fn updated_from_reload(&self, snapshot: &TunnelStatus) -> Result<Self, String> {
        let digests = self
            .submitted_runtime_digests
            .lock()
            .map_err(|_| "ReadyUnknown: iOS runtime plan custody is unavailable")?;
        let ValidatedLiveScope {
            generation,
            instances,
            ..
        } = validate_reload_scope(
            &self.session_id,
            &self.request_id,
            &self.config_digest,
            self.extension_generation,
            &self.original_instances,
            &digests,
            snapshot,
        )?;
        let mut updated = self.clone();
        if generation != self.extension_generation || instances != self.original_instances {
            updated.managed_cold_store_scope = None;
        }
        updated.extension_generation = generation;
        updated.original_instances = instances;
        Ok(updated)
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn config_digest(&self) -> &str {
        &self.config_digest
    }
    pub fn extension_generation(&self) -> u64 {
        self.extension_generation
    }
    pub fn original_instances(&self) -> &[TailscaleStoreRetirementInstance] {
        &self.original_instances
    }

    pub fn managed_cold_store_scope(&self) -> Option<&ManagedColdStoreScope> {
        self.managed_cold_store_scope.as_ref()
    }

    pub fn matches_managed_cold_stop(&self, target: &StopSessionTarget) -> bool {
        self.managed_cold_store_scope.is_some()
            && self.session_id == target.session_id
            && self.request_id == target.request_id
            && self.config_digest == target.config_digest
            && self.extension_generation == target.extension_generation
            && self.original_instances == target.original_instances
    }

    pub fn verify_managed_cold_retirement(
        &self,
        target: &StopSessionTarget,
        retired: &TailscaleStoreRetirementReceipt,
    ) -> Result<(), String> {
        use polaris_mesh::tailscale_state::retirement::{
            ObservedTailscaleStoreRun, ObservedTailscaleStoreScope,
        };
        if !self.matches_managed_cold_stop(target)
            || retired.session_id() != self.session_id
            || retired.start_request_id() != self.request_id
            || retired.config_digest() != self.config_digest
            || retired.source_extension_generation() != self.extension_generation
        {
            return Err("nativeRetirementUnknown".into());
        }
        let originals: Vec<_> = self
            .original_instances
            .iter()
            .map(|run| ObservedTailscaleStoreRun {
                run_nonce: run.run_nonce.clone(),
                config_digest: run.config_digest.clone(),
                scopes: run
                    .nodes
                    .iter()
                    .map(|node| ObservedTailscaleStoreScope {
                        tag: node.tag.clone(),
                        state_directory: node.state_directory.clone(),
                        state_file: node.state_file.clone(),
                    })
                    .collect(),
            })
            .collect();
        retired
            .0
            .store_retirement
            .validate_observed_runs(&originals, true)
            .map_err(|_| "nativeRetirementUnknown".into())
    }

    pub fn managed_cold_retired_node<'a>(
        &self,
        target: &StopSessionTarget,
        stopped: &'a StoppedSessionReceipt,
        tag: &str,
    ) -> Result<Option<&'a TailscaleStoreRetirementNode>, String> {
        if self.managed_cold_store_scope.is_none() {
            return Ok(None);
        }
        let retired = stopped.retirement().ok_or("nativeRetirementUnknown")?;
        self.verify_managed_cold_retirement(target, retired)?;
        let original = self
            .original_instances
            .iter()
            .find(|run| run.nodes.iter().any(|node| node.tag == tag))
            .ok_or("profileBindingUnknown")?;
        let node = retired
            .instances()
            .iter()
            .find(|run| {
                run.run_nonce == original.run_nonce && run.config_digest == original.config_digest
            })
            .and_then(|run| run.nodes.iter().find(|node| node.tag == tag))
            .ok_or("profileBindingUnknown")?;
        // Both receipts came from the same original Stop response. The
        // independently sealed directory has to cover this physical writer.
        let exact_directory = stopped.directory_retirement().is_some_and(|directory| {
            directory.instances().iter().any(|run| {
                run.run_nonce == original.run_nonce
                    && run.config_digest == original.config_digest
                    && run.nodes.iter().any(|scope| {
                        scope.tag == tag && scope.state_directory == node.state_directory
                    })
            })
        });
        if !exact_directory {
            return Err("profileBindingUnknown".into());
        }
        Ok(Some(node))
    }

    fn payload(&self, nonce: &str) -> serde_json::Value {
        serde_json::json!({
            "sessionID": self.session_id, "requestID": self.request_id,
            "configDigest": self.config_digest, "extensionGeneration": self.extension_generation,
            "observationNonce": nonce,
        })
    }
}

/// Actual current manager observation after a cold host boot; no local birth token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedSessionReceipt {
    session_id: String,
    request_id: String,
    config_digest: String,
    extension_generation: u64,
    original_instances: Vec<TailscaleStoreRetirementInstance>,
    managed_directory: bool,
}
impl ObservedSessionReceipt {
    fn from_live(snapshot: &TunnelStatus) -> Result<Self, String> {
        snapshot.require_ready()?;
        let scope = snapshot
            .tailscale_store_scope
            .as_ref()
            .ok_or("ReadyUnknown: Current original Go scope is absent")?;
        scope.validate_history(snapshot.config_digest.as_deref().unwrap_or(""), false)?;
        let generation = snapshot
            .extension_generation
            .ok_or("ReadyUnknown: Missing current generation")?;
        snapshot.reload_store_runs(generation, scope.instances())?;
        Ok(Self {
            session_id: snapshot
                .session_id
                .clone()
                .ok_or("ReadyUnknown: Missing current session")?,
            request_id: snapshot
                .request_id
                .clone()
                .ok_or("ReadyUnknown: Missing current request")?,
            config_digest: snapshot
                .config_digest
                .clone()
                .ok_or("ReadyUnknown: Missing current config")?,
            extension_generation: generation,
            original_instances: scope.instances().to_vec(),
            managed_directory: snapshot.managed_cold_store_cohort.is_some(),
        })
    }
    /// The App takes this system session over under its claimed host generation.
    pub fn adopt(&self, shared_generation: u64) -> Result<ReadySessionReceipt, String> {
        let state = state().lock().map_err(|_| "iOS VPN state lock poisoned")?;
        let native_generation = state.generation();
        if !state.accepts_receipt(native_generation, shared_generation) {
            return Err("ReadyUnknown: Another iOS VPN operation owns this session".into());
        }
        Ok(ReadySessionReceipt {
            native_generation,
            shared_generation,
            session_id: self.session_id.clone(),
            request_id: self.request_id.clone(),
            config_digest: self.config_digest.clone(),
            extension_generation: self.extension_generation,
            original_instances: self.original_instances.clone(),
            managed_cold_store_scope: None,
            managed_directory: self.managed_directory,
            submitted_runtime_digests: Arc::default(),
        })
    }
    fn updated_from_reload(&self, snapshot: &TunnelStatus) -> Result<Self, String> {
        let ValidatedLiveScope {
            generation,
            instances,
            ..
        } = validate_reload_scope(
            &self.session_id,
            &self.request_id,
            &self.config_digest,
            self.extension_generation,
            &self.original_instances,
            &BTreeSet::new(),
            snapshot,
        )?;
        let mut updated = self.clone();
        updated.extension_generation = generation;
        updated.original_instances = instances;
        Ok(updated)
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    pub fn config_digest(&self) -> &str {
        &self.config_digest
    }
    pub fn extension_generation(&self) -> u64 {
        self.extension_generation
    }
    pub fn original_instances(&self) -> &[TailscaleStoreRetirementInstance] {
        &self.original_instances
    }

    pub fn matches_running_status(&self, snapshot: &TunnelStatus) -> bool {
        snapshot.require_ready().is_ok()
            && snapshot.session_id.as_deref() == Some(self.session_id())
            && snapshot.request_id.as_deref() == Some(self.request_id())
            && snapshot.config_digest.as_deref() == Some(self.config_digest())
            && snapshot.extension_generation == Some(self.extension_generation())
    }

    pub fn confirms_ordinary_stop(&self, snapshot: &TunnelStatus) -> bool {
        confirms_ordinary_stop(
            snapshot,
            self.session_id(),
            self.request_id(),
            self.config_digest(),
            self.extension_generation(),
            self.original_instances(),
        )
    }

    /// Discard only this old read-only observation before a successor Start.
    pub fn can_yield_to_failed_stop_successor(
        &self,
        target: &StopSessionTarget,
        snapshot: &TunnelStatus,
    ) -> bool {
        snapshot.permits_start_after_failed_stop()
            && snapshot.ownership == "ownedSessionReported"
            && snapshot.session_id.as_deref() == Some(self.session_id())
            && snapshot.request_id.as_deref() == Some(self.request_id())
            && snapshot.config_digest.as_deref() == Some(self.config_digest())
            && target.session_id() == self.session_id()
            && target.request_id() == self.request_id()
            && target.config_digest() == self.config_digest()
            && target.extension_generation() >= self.extension_generation()
            && target.extension_generation().checked_add(1) == snapshot.extension_generation
            && snapshot
                .failed_stop_empty_runs
                .as_ref()
                .is_some_and(|runs| {
                    runs.len() == target.original_instances().len()
                        && [self.original_instances(), target.original_instances()]
                            .into_iter()
                            .all(|instances| {
                                has_no_writer_history(instances)
                                    && instances.iter().all(|run| {
                                        runs.get(&run.run_nonce) == Some(&run.config_digest)
                                    })
                            })
                })
    }
}

fn has_no_writer_history(instances: &[TailscaleStoreRetirementInstance]) -> bool {
    !instances.is_empty() && instances.iter().all(|run| run.nodes.is_empty())
}

fn confirms_ordinary_stop(
    snapshot: &TunnelStatus,
    session_id: &str,
    request_id: &str,
    config_digest: &str,
    extension_generation: u64,
    instances: &[TailscaleStoreRetirementInstance],
) -> bool {
    let same_stop = snapshot.has_confirmed_stop()
        && matches!(snapshot.status, 0 | 1)
        && snapshot.session_id.as_deref() == Some(session_id)
        && snapshot.request_id.as_deref() == Some(request_id)
        && snapshot.config_digest.as_deref() == Some(config_digest)
        && extension_generation
            .checked_add(1)
            .is_some_and(|terminal| snapshot.extension_generation == Some(terminal));
    if !same_stop || !has_no_writer_history(instances) {
        return false;
    }
    let original_runs: Vec<_> = instances
        .iter()
        .map(
            |run| polaris_mesh::tailscale_state::retirement::ObservedTailscaleStoreRun {
                run_nonce: run.run_nonce.clone(),
                config_digest: run.config_digest.clone(),
                scopes: Vec::new(),
            },
        )
        .collect();
    snapshot
        .tailscale_store_scope
        .as_ref()
        .is_some_and(|terminal| {
            terminal
                .validate_observed_runs(&original_runs, true)
                .is_ok()
                && terminal
                    .instances()
                    .iter()
                    .all(|run| run.terminal == TailscaleWriterState::NoStoreConstruction)
        })
}

impl TunnelStatus {
    pub fn is_closing(&self) -> bool {
        (self.active && self.stop_in_flight)
            || (self.status == 5 && self.active && !self.running)
            || (self.status == 1
                && !self.active
                && !self.running
                && self.profile_exists
                && self.ownership == "ownedSessionReported"
                && self.lifecycle.as_deref() == Some("stopping"))
    }

    pub fn require_ready(&self) -> Result<(), String> {
        if self.status != 3
            || !self.running
            || !self.active
            || self.stop_in_flight
            || !self.profile_exists
            || self.ownership != "ownedSessionReported"
            || self.lifecycle.as_deref() != Some("running")
            || self.runtime_stopped != Some(false)
            || self
                .extension_generation
                .filter(|generation| *generation > 0)
                .is_none()
            || self.uncertain_settings_generation.is_some()
            || self.cleanup_error.is_some()
            || self.last_error.is_some()
            || self.session_id.as_deref().is_none_or(str::is_empty)
            || self.request_id.as_deref().is_none_or(str::is_empty)
            || self.config_digest.as_deref().is_none_or(str::is_empty)
        {
            return Err(
                "ReadyUnknown: iOS session has no exact successful live extension receipt".into(),
            );
        }
        Ok(())
    }

    /// The system now runs a live session that the given Start did not create.
    pub fn is_another_ready_run(&self, request_id: &str) -> bool {
        self.require_ready().is_ok() && self.request_id.as_deref() != Some(request_id)
    }

    pub fn require_idle(&self) -> Result<(), String> {
        if self.active {
            return Err("已有 Polaris VPN 会话，未启动新连接。".into());
        }
        if self.provider_exited_without_stores {
            return Ok(());
        }
        if let Some(error) = self.cleanup_error.as_ref().or(self.last_error.as_ref()) {
            return Err(format!(
                "iOS VPN 上次操作未确认完成：{error}。请检查系统 VPN 状态。"
            ));
        }
        let unbound = matches!(self.status, 0 | 1)
            && !self.running
            && self.ownership == "profileMatchedUnattested"
            && self.extension_generation.is_none()
            && self.uncertain_settings_generation.is_none();
        let can_start = unbound
            && match self.cleanup_evidence.as_str() {
                "ProfileNeverSubmitted" => [
                    self.session_id.as_deref(),
                    self.request_id.as_deref(),
                    self.config_digest.as_deref(),
                ]
                .into_iter()
                .all(|value| value.is_some_and(|value| !value.is_empty())),
                // The legacy record is usable only for reconnecting the profile.
                "LegacyFailedSaveProfileReusable" => self.runtime_stopped.is_none(),
                _ => false,
            };
        if self.profile_exists && !self.has_confirmed_stop() && !can_start {
            return Err(
                "已有 iOS VPN 配置尚无可靠的扩展停止报告；清理状态未知，请检查系统设置后再连接。"
                    .into(),
            );
        }
        Ok(())
    }

    /// The old provider can no longer write, but its Stop and retirement are unconfirmed.
    pub fn permits_start_after_provider_exit(&self) -> bool {
        if self.permits_start_after_failed_stop() {
            return true;
        }
        self.cleanup_evidence == "ProfileReusableAfterProviderProcessExit"
            && self.status == 1
            && !self.active
            && !self.running
            && self.profile_exists
            && self.uncertain_settings_generation.is_none()
            && self.cleanup_error.is_none()
            && match self.ownership.as_str() {
                "ownedSessionReported" => {
                    self.extension_generation == Some(1)
                        && match (self.lifecycle.as_deref(), self.runtime_stopped) {
                            (Some("running"), Some(false)) => true,
                            (Some("failed"), Some(true)) => self
                                .last_error
                                .as_deref()
                                .is_some_and(|error| !error.is_empty()),
                            _ => false,
                        }
                }
                // The report still belongs to the predecessor of an exact
                // recovery request that never published its first report.
                "profileMatchedUnattested" => {
                    self.lifecycle.is_none()
                        && self.runtime_stopped.is_none()
                        && self.extension_generation.is_none()
                }
                _ => false,
            }
    }

    /// This marker attests to the predecessor from the same profile, without
    /// promoting its failed Stop into an idle, retirement or deletion receipt.
    pub fn permits_start_after_failed_stop(&self) -> bool {
        self.cleanup_evidence == "ProfileReusableAfterFailedStopProviderExit"
            && self.status == 1
            && !self.active
            && !self.running
            && self.profile_exists
            && !self.stop_in_flight
            && !self.provider_exited_without_stores
            && self.uncertain_settings_generation.is_none()
            && !self.session_id.as_deref().is_none_or(str::is_empty)
            && !self.request_id.as_deref().is_none_or(str::is_empty)
            && !self.config_digest.as_deref().is_none_or(str::is_empty)
            && self.last_error.is_none()
            && match self.ownership.as_str() {
                "ownedSessionReported" => {
                    self.stop_cleanup_failed
                        && self
                            .cleanup_error
                            .as_deref()
                            .is_some_and(|error| !error.is_empty())
                        && self.runtime_stopped == Some(true)
                        && self
                            .extension_generation
                            .is_some_and(|generation| generation > 1)
                        && self.lifecycle.as_deref() == Some("uncertain")
                }
                // The same predecessor still owns the report. Swift rechecks
                // and fences this unpublished successor before we resubmit.
                "profileMatchedUnattested" => {
                    !self.stop_cleanup_failed
                        && self.cleanup_error.is_none()
                        && self.lifecycle.is_none()
                        && self.runtime_stopped.is_none()
                        && self.extension_generation.is_none()
                        && self.failed_stop_empty_runs.is_none()
                }
                _ => false,
            }
    }

    pub fn confirms_removed_profile_run_end(&self) -> bool {
        self.status == 0
            && !self.profile_exists
            && !self.active
            && !self.running
            && self.cleanup_evidence == "RemovedProfileRunEnded"
            && !self.session_id.as_deref().is_none_or(str::is_empty)
            && !self.request_id.as_deref().is_none_or(str::is_empty)
            && !self.config_digest.as_deref().is_none_or(str::is_empty)
    }

    pub fn has_confirmed_stop(&self) -> bool {
        !self.active
            && !self.running
            && self.profile_exists
            && self.ownership == "ownedSessionReported"
            && self.runtime_stopped == Some(true)
            && self.lifecycle.as_deref() == Some("stopped")
            && self.cleanup_error.is_none()
            && self.last_error.is_none()
            && self.uncertain_settings_generation.is_none()
    }
}

enum NativeCallFailure {
    Terminal(String),
    Unknown(String),
}

impl NativeCallFailure {
    fn message(self) -> String {
        match self {
            Self::Terminal(message) | Self::Unknown(message) => message,
        }
    }
}

type ResponseObserver<T> = Box<dyn FnOnce(&T) + Send>;

async fn call<T: DeserializeOwned + Send + 'static>(
    command: &'static str,
    payload: serde_json::Value,
    seconds: u64,
    start_generation: Option<u64>,
    response_observer: Option<ResponseObserver<T>>,
) -> Result<T, NativeCallFailure> {
    require_services().map_err(NativeCallFailure::Unknown)?;
    let executor = &STATUS_OBSERVER
        .get()
        .ok_or_else(|| NativeCallFailure::Unknown("iOS VPN observer is not initialized".into()))?
        .executor;
    // Keep the detached receiver alive after timeout/drop for the Swift callback.
    // A genuine terminal callback may release only its exact registration;
    // it cannot produce readiness or write another generation's running state.
    let task = executor.spawn(async move {
        let result = invoke::<T>(command, payload)
            .await
            .map_err(|error| match error {
                InvokeError::Rejected(response) => {
                    NativeCallFailure::Terminal(response.message.unwrap_or_else(|| {
                        "StartupFailed: Native VPN rejected the request without a message".into()
                    }))
                }
                other => NativeCallFailure::Unknown(other.to_string()),
            });
        if let (Ok(response), Some(observer)) = (&result, response_observer) {
            observer(response); // Late callbacks harvest only their captured original custody.
        }
        if result.is_ok() || matches!(&result, Err(NativeCallFailure::Terminal(_))) {
            if let Some(generation) = start_generation {
                if let Ok(mut state) = state().lock() {
                    state.native_terminal(generation);
                }
            }
        }
        result
    });
    match tokio::time::timeout(Duration::from_secs(seconds), task).await {
        Ok(result) => result.map_err(|error| NativeCallFailure::Unknown(error.to_string()))?,
        Err(_) => Err(NativeCallFailure::Unknown(format!(
            "iOS VPN {command} timed out; check the system VPN status before retrying"
        ))),
    }
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceConditions {
    /// Required: old/malformed native replies fail closed.
    pub app_active: bool,
    pub metered: Option<bool>,
    pub power_save: bool,
    #[serde(default)]
    pub network_offline: bool,
}

/// Read only App conditions; does not observe or mutate the NE custody cache.
pub async fn device_conditions() -> Result<DeviceConditions, String> {
    call("deviceConditions", serde_json::json!({}), 3, None, None)
        .await
        .map_err(NativeCallFailure::message)
}

#[derive(serde::Deserialize)]
pub struct WifiChoices {
    pub connected: Vec<String>,
    pub saved: Vec<String>,
}

pub async fn wifi_choices() -> Result<WifiChoices, String> {
    require_services()?;
    tokio::time::timeout(
        Duration::from_secs(5),
        invoke("wifiChoices", serde_json::json!({})),
    )
    .await
    .map_err(|_| "iOS Wi-Fi lookup timed out".to_string())?
    .map_err(|error| error.to_string())
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppUpdateSource {
    AppStore,
    TestFlight,
    Development,
    Other,
    #[serde(other)]
    Unknown,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateInstallation {
    pub source: AppUpdateSource,
    pub app_store_id: Option<String>,
}

pub async fn app_update_source() -> Result<AppUpdateInstallation, String> {
    require_services()?;
    tokio::time::timeout(
        Duration::from_secs(8),
        invoke("appUpdateSource", serde_json::json!({})),
    )
    .await
    .map_err(|_| "iOS app update source lookup timed out".to_string())?
    .map_err(|error| error.to_string())
}

/// Read or update the host's device-local orientation preference.
pub async fn screen_orientation(follow_screen_orientation: Option<bool>) -> Result<bool, String> {
    extern "C" {
        fn polaris_ios_orientation_preference(
            value: i8,
            context: usize,
            reply: extern "C" fn(usize, bool),
        );
    }

    extern "C" fn reply(context: usize, follows_system: bool) {
        let sender = unsafe { Box::from_raw(context as *mut tokio::sync::oneshot::Sender<bool>) };
        let _ = sender.send(follows_system);
    }

    let (sender, receiver) = tokio::sync::oneshot::channel();
    let context = Box::into_raw(Box::new(sender)) as usize;
    // Swift updates the existing device-local key on the UIKit main thread.
    // The callback owns the sender, including if the Rust request is canceled.
    let value = follow_screen_orientation.map_or(-1, i8::from);
    unsafe { polaris_ios_orientation_preference(value, context, reply) };
    receiver
        .await
        .map_err(|_| "iOS orientation preference did not return a receipt".into())
}

/// Whether the device has a passcode. Only `passcodeNotSet` makes the privacy lock's system
/// authentication unavailable; biometry state does not matter because the passcode remains.
pub async fn device_owner_auth_capability() -> Result<(bool, u8), String> {
    #[derive(serde::Deserialize)]
    struct Availability {
        available: bool,
        #[serde(default)]
        biometry: u8,
    }

    require_services()?;
    let result: Availability = invoke("deviceOwnerAuthAvailable", serde_json::json!({}))
        .await
        .map_err(|error| error.to_string())?;
    Ok((result.available, result.biometry))
}

/// Runs `deviceOwnerAuthentication` (biometry with passcode fallback). `Ok(None)` on success,
/// `Ok(Some(code))` with the raw `LAError` code on failure. `locked`: the prompt is over the lock
/// screen, so the privacy shield stays down while it is up.
pub async fn authenticate_device_owner(reason: &str, locked: bool) -> Result<Option<i64>, String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Outcome {
        success: bool,
        error_code: Option<i64>,
    }

    require_services()?;
    let result: Outcome = invoke(
        "authenticateDeviceOwner",
        serde_json::json!({ "reason": reason, "locked": locked }),
    )
    .await
    .map_err(|error| error.to_string())?;
    // Success must be stated explicitly; a reply that is neither a success nor carries a code is an error.
    match (result.success, result.error_code) {
        (true, None) => Ok(None),
        (false, Some(code)) => Ok(Some(code)),
        _ => Err("malformed device owner authentication reply".to_owned()),
    }
}

pub async fn status() -> Result<TunnelStatus, String> {
    read_status(true).await
}

#[derive(serde::Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum LegacyRecoveryPreparation {
    Armed,
    ExitUnproven,
    Ready {
        #[serde(rename = "reportDigest")]
        report_digest: String,
        #[serde(rename = "fencedRequestID")]
        fenced_request_id: Option<String>,
    },
}

pub async fn prepare_legacy_recovery(
    snapshot: &TunnelStatus,
    local_request_id: Option<&str>,
) -> Result<LegacyRecoveryPreparation, String> {
    call(
        "fenceUnpublishedRecovery",
        serde_json::json!({
            "legacyRecovery": true, "localRequestID": local_request_id,
            "requestID": snapshot.request_id, "sessionID": snapshot.session_id,
            "configDigest": snapshot.config_digest,
        }),
        15,
        None,
        None,
    )
    .await
    .map_err(NativeCallFailure::message)
}

/// A retry may prepare shared assets only after blocking the unpublished prior Start.
pub async fn fence_unpublished_recovery(snapshot: &TunnelStatus) -> Result<(), String> {
    if snapshot.ownership != "profileMatchedUnattested" {
        return Ok(());
    }
    call::<serde_json::Value>(
        "fenceUnpublishedRecovery",
        serde_json::json!({
            "requestID": snapshot.request_id,
            "sessionID": snapshot.session_id,
            "configDigest": snapshot.config_digest,
        }),
        12,
        None,
        None,
    )
    .await
    .map(|_| ())
    .map_err(NativeCallFailure::message)
}

pub async fn remove_disconnected_profile() -> Result<(), String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RemovalReadback {
        profile_exists: bool,
    }

    let readback: RemovalReadback = call(
        "removeDisconnectedProfile",
        serde_json::json!({}),
        30,
        None,
        None,
    )
    .await
    .map_err(NativeCallFailure::message)?;
    if readback.profile_exists {
        return Err("The Polaris VPN profile still exists after removal".into());
    }
    Ok(())
}

async fn native_status_request(check_disconnect: bool) -> Result<TunnelStatus, String> {
    use std::ffi::c_void;
    type Reply = tokio::sync::oneshot::Sender<Result<TunnelStatus, String>>;

    extern "C" {
        fn polaris_ios_read_vpn_status(
            check_disconnect: bool,
            context: *mut c_void,
            receive: extern "C" fn(*mut c_void, bool, *const u8, usize),
        );
    }
    extern "C" fn receive(context: *mut c_void, ok: bool, bytes: *const u8, length: usize) {
        // Swift completes exactly once, even when its NE preference read times
        // out. A Rust deadline can discard the reply but cannot free this sender.
        let reply = unsafe { Box::from_raw(context.cast::<Reply>()) };
        let bytes = unsafe { std::slice::from_raw_parts(bytes, length) };
        let result = if ok {
            serde_json::from_slice(bytes).map_err(|error| error.to_string())
        } else {
            Err(String::from_utf8_lossy(bytes).into_owned())
        };
        let _ = reply.send(result);
    }

    let (reply, completed) = tokio::sync::oneshot::channel();
    unsafe {
        polaris_ios_read_vpn_status(
            check_disconnect,
            Box::into_raw(Box::new(reply)).cast(),
            receive,
        )
    };
    tokio::time::timeout(Duration::from_secs(12), completed)
        .await
        .map_err(|_| "Reading system VPN preferences timed out; state is unknown".to_owned())?
        .map_err(|_| "iOS VPN status callback was lost".to_owned())?
}

async fn read_status(check_disconnect: bool) -> Result<TunnelStatus, String> {
    let generation = state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .generation();
    let result = native_status_request(check_disconnect).await;
    state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .observe(
            generation,
            result.as_ref().ok().map(|snapshot| snapshot.running),
        );
    result
}

fn fresh_request_id() -> Result<String, String> {
    let mut nonce = [0_u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut nonce))
        .map_err(|error| format!("Cannot register iOS request identity: {error}"))?;
    Ok(nonce.iter().map(|byte| format!("{byte:02x}")).collect())
}

async fn stop_call(expected: serde_json::Value) -> Result<StoppedSessionReceipt, String> {
    stop_call_bound(expected, None).await
}

fn begin_bound_stop(
    state: &mut LifecycleState,
    expected_host_generation: Option<&std::sync::atomic::AtomicU64>,
) -> Result<u64, String> {
    if expected_host_generation.is_some_and(|expected| {
        !state.accepts_stop_target(expected.load(std::sync::atomic::Ordering::SeqCst))
    }) {
        return Err("CleanupUnknown: Stop target was superseded before dispatch".into());
    }
    let generation = state.begin()?;
    // Retry custody advances atomically with this dispatch, never with Ready.
    // All clones share it; successor dispatch still invalidates this generation.
    if let Some(target) = expected_host_generation {
        target.store(generation, std::sync::atomic::Ordering::SeqCst);
    }
    Ok(generation)
}

async fn stop_call_bound(
    expected: serde_json::Value,
    expected_host_generation: Option<&std::sync::atomic::AtomicU64>,
) -> Result<StoppedSessionReceipt, String> {
    let request_id = fresh_request_id()?;
    let nonce = fresh_request_id()?;
    let generation = {
        let mut state = state().lock().map_err(|_| "iOS VPN state lock poisoned")?;
        begin_bound_stop(&mut state, expected_host_generation)?
    };
    let _receipt = RequestReceipt(generation);
    let allow_cleanup = expected["stopOnly"] != true;
    let mut payload = expected;
    payload["requestID"] = serde_json::json!(request_id);
    payload["observationNonce"] = serde_json::json!(nonce);
    let result = match call::<TunnelStatus>("stop", payload, 30, None, None).await {
        Err(NativeCallFailure::Unknown(message)) => {
            state()
                .lock()
                .map_err(|_| "iOS VPN state lock poisoned")?
                .abandon(generation);
            return Err(message);
        }
        result => result,
    };
    let running = result.as_ref().ok().map(|snapshot| snapshot.running);
    let committed = state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .finish(generation, running);
    if !committed {
        return Err("StartCancelled: iOS lifecycle receipt was superseded or revoked".into());
    }
    result
        .map(|snapshot| {
            if allow_cleanup {
                StoppedSessionReceipt::from_stop(snapshot, &request_id, &nonce)
            } else {
                StoppedSessionReceipt {
                    snapshot,
                    retirement: None,
                    directory_retirement: None,
                }
            }
        })
        .map_err(NativeCallFailure::message)
}

// Dropping the caller's future leaves the native task alive for its callback,
// but abandons only this generation's observation as unknown. Its submitted
// start remains registered until native terminal or explicit user revocation.
struct RequestReceipt(u64);
impl Drop for RequestReceipt {
    fn drop(&mut self) {
        if let Ok(mut state) = state().lock() {
            state.abandon(self.0);
        }
    }
}

pub fn prepare_start(config: &str, shared_generation: u64) -> Result<StartSessionCustody, String> {
    if config.is_empty() {
        return Err("StartupFailed: iOS configuration is empty".into());
    }
    let request_id = fresh_request_id()?;
    let native_generation = state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .begin_start(shared_generation, request_id.clone())?;
    Ok(StartSessionCustody(Arc::new(NativeStartCell {
        owner: Arc::new(()),
        native_generation,
        shared_generation,
        request_id,
        config: config.to_owned(),
        no_store: OnceLock::new(),
        dispatched: std::sync::atomic::AtomicBool::new(false),
    })))
}

pub async fn start_prepared(custody: &StartSessionCustody) -> Result<ReadySessionReceipt, String> {
    start_prepared_mode(custody, false, None, None, None).await
}

/// Per-source Libbox checks the provider runs while it awaits activation. Its
/// one decisive rejection reaches the host, which answers with [`rebind_start`].
pub struct RulePreflight {
    pub checks: Vec<String>,
    pub rejected: tokio::sync::oneshot::Sender<Vec<RuleCheckResult>>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleCheckResult {
    pub validation: String,
    pub validation_error: String,
}

/// Answers this pending start's preflight once: `config` replaces its
/// configuration before activation, `None` lets it activate unchanged.
/// `Ok(Err(_))` is the service's refusal, so the original configuration stands;
/// an outer `Err` is a lost answer, which only the start receipt can settle.
pub async fn rebind_start(
    custody: &StartSessionCustody,
    config: Option<&str>,
    measurement: Option<&ColdMeasurementStart>,
) -> Result<Result<(), String>, String> {
    match state()
        .lock()
        .map(|mut lifecycle| lifecycle.admit_rebind(custody.native_generation()))
    {
        Ok(true) => {}
        Ok(false) => {
            return Ok(Err(
                "StartCancelled: iOS start can no longer be rebound".into()
            ))
        }
        Err(_) => return Ok(Err("iOS VPN state lock poisoned".into())),
    }
    match call::<serde_json::Value>(
        "rebindStart",
        serde_json::json!({
            "requestID": custody.request_id(), "configContent": config,
            "measurementCapture": measurement.and_then(|capture| serde_json::to_string(capture).ok())
                .filter(|capture| capture.len() <= 128 * 1024),
        }),
        REBIND_START_SECONDS,
        None,
        None,
    )
    .await
    {
        Ok(_) => Ok(Ok(())),
        Err(NativeCallFailure::Terminal(refusal)) => Ok(Err(refusal)),
        Err(NativeCallFailure::Unknown(lost)) => Err(lost),
    }
}

/// The provider rebinds in one IPC round trip; a slower answer is lost,
/// never a refusal, since the provider may still take the new configuration.
const REBIND_START_SECONDS: u64 = 10;

/// The saved-config projection for native diagnostics of this exact boot graph.
/// The management credential stays with the saved configuration in the host.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColdMeasurementStart {
    pub saved_digest: String,
    pub targets_digest: String,
    pub targets: BTreeMap<String, String>,
    pub blocks_exit: bool,
    pub api_port: u16,
    pub probe_port: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_pool_ports: Vec<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_canary: Option<ObservedNetworkCanary>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedNetworkCanary {
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mapping_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditions_digest: Option<String>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ColdMeasurementBinding {
    pub targets_digest: String,
    pub targets: BTreeMap<String, String>,
    pub blocks_exit: bool,
}

fn expected_directory_source_identity() -> Result<String, String> {
    let source: serde_json::Value = serde_json::from_str(include_str!(
        "../../../scripts/mobile-core/source-contract.json"
    ))
    .map_err(|_| "StartupFailed: Bundled mobile producer contract is invalid")?;
    directory_source_identity(&source)
}

fn directory_source_identity(source: &serde_json::Value) -> Result<String, String> {
    let commit = source["sourceCommit"].as_str().unwrap_or("");
    if source["schema"] != "polaris-mobile-fork-input-v1"
        || source["repository"] != "polaris-arch/sing-box-polaris"
        || source["repositoryId"].as_u64() != Some(1421657509)
        || source["sourceURL"] != "https://github.com/polaris-arch/sing-box-polaris"
        || source["sourceOverlay"] != 0
        || source["patches"]
            .as_array()
            .is_none_or(|patches| !patches.is_empty())
        || commit.len() != 40
        || !commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("StartupFailed: Bundled mobile producer identity is unsupported".into());
    }
    Ok(commit.to_owned())
}

/// The selected App-only bootstrap protocol never sends managed physical paths
/// or configuration bytes to an unverified provider instance.
pub async fn start_managed_prepared(
    custody: &StartSessionCustody,
    measurement: Option<&ColdMeasurementStart>,
    preflight: RulePreflight,
) -> Result<ReadySessionReceipt, String> {
    start_prepared_mode(custody, true, None, measurement, Some(preflight)).await
}

pub async fn start_legacy_recovery_prepared(
    custody: &StartSessionCustody,
    report_digest: &str,
    measurement: Option<&ColdMeasurementStart>,
    preflight: RulePreflight,
) -> Result<ReadySessionReceipt, String> {
    start_prepared_mode(
        custody,
        true,
        Some(report_digest),
        measurement,
        Some(preflight),
    )
    .await
}

async fn start_prepared_mode(
    custody: &StartSessionCustody,
    managed: bool,
    legacy_recovery_digest: Option<&str>,
    measurement: Option<&ColdMeasurementStart>,
    preflight: Option<RulePreflight>,
) -> Result<ReadySessionReceipt, String> {
    let expected_source = if managed {
        Some(expected_directory_source_identity()?)
    } else {
        None
    };
    let generation = custody.native_generation();
    if state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .generation()
        != generation
        || custody
            .0
            .dispatched
            .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return Err(
            "StartCancelled: Original iOS start dispatch was revoked or already submitted".into(),
        );
    }
    let _receipt = RequestReceipt(generation);
    let original = custody.clone();
    let (rule_checks, rule_check_events) = match preflight.filter(|p| !p.checks.is_empty()) {
        Some(RulePreflight { checks, rejected }) => {
            let rejected = Mutex::new(Some(rejected));
            let events = Channel::new(move |body| {
                let sender = rejected.lock().ok().and_then(|mut sender| sender.take());
                if let (Some(sender), Ok(results)) =
                    (sender, serde_json::from_slice(body.to_bytes()))
                {
                    let _ = sender.send(results);
                }
            });
            (checks, Some(events))
        }
        None => (Vec::new(), None),
    };
    let result = call::<NativeStartResponse>(
        "start",
        serde_json::json!({
            "configContent": custody.0.config, "requestID": custody.request_id(),
            "ruleChecks": rule_checks, "ruleCheckEvents": rule_check_events.as_ref(),
            "managedBootstrap": managed, "expectedDirectorySourceIdentity": expected_source,
            "legacyRecoveryDigest": legacy_recovery_digest,
            "measurementCapture": measurement.and_then(|capture| serde_json::to_string(capture).ok())
                .filter(|capture| capture.len() <= 128 * 1024),
        }),
        // Far above any reasonable passcode-sheet stay: that save wait is user time,
        // and Swift bounds every other stage. Only a missing system callback reaches
        // this cap, which then takes the existing Unknown path.
        600,
        Some(generation),
        Some(Box::new(move |response| {
            // The native caller may time out before Swift's terminal reply.
            // Keep the associated preflight channel in the detached request.
            let _events = rule_check_events;
            if let NativeStartResponse::NoStore { terminal, .. } = response {
                original.retain_no_store(terminal);
            }
        })),
    )
    .await;
    if matches!(&result, Err(NativeCallFailure::Unknown(_))) {
        state()
            .lock()
            .map_err(|_| "iOS VPN state lock poisoned")?
            .abandon(generation);
        return Err(result
            .err()
            .ok_or("ReadyUnknown: Missing original start result")?
            .message());
    }
    let running = match &result {
        Ok(NativeStartResponse::Ready(snapshot)) => Some(snapshot.running),
        _ => None,
    };
    if !state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .finish(generation, running)
    {
        return Err("StartCancelled: iOS lifecycle receipt was superseded or revoked".into());
    }
    let snapshot = match result.map_err(NativeCallFailure::message)? {
        NativeStartResponse::Ready(snapshot) => snapshot,
        NativeStartResponse::NoStore { error, .. } => return Err(error),
    };
    let receipt = ReadySessionReceipt::from_start(
        &snapshot,
        generation,
        custody.shared_generation(),
        custody.request_id(),
    )?;
    if !state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .accepts_receipt(generation, custody.shared_generation())
    {
        return Err("StartCancelled: iOS start was revoked before receipt delivery".into());
    }
    Ok(receipt)
}
pub async fn start(config: &str, shared_generation: u64) -> Result<ReadySessionReceipt, String> {
    let custody = prepare_start(config, shared_generation)?;
    start_prepared(&custody).await
}
pub async fn stop() -> Result<StoppedSessionReceipt, String> {
    stop_call(serde_json::json!({})).await
}
pub async fn stop_session(receipt: &ReadySessionReceipt) -> Result<StoppedSessionReceipt, String> {
    stop_call(
        serde_json::json!({"expectedStartRequestID": receipt.request_id,
        "expectedSessionID": receipt.session_id, "expectedConfigDigest": receipt.config_digest,
        "expectedExtensionGeneration": receipt.extension_generation}),
    )
    .await
}
pub async fn stop_start(custody: &StartSessionCustody) -> Result<StoppedSessionReceipt, String> {
    stop_call(serde_json::json!({"expectedStartRequestID": custody.request_id()})).await
}
pub async fn stop_observed(
    receipt: &ObservedSessionReceipt,
) -> Result<StoppedSessionReceipt, String> {
    stop_call(
        serde_json::json!({"expectedStartRequestID": receipt.request_id,
        "expectedSessionID": receipt.session_id, "expectedConfigDigest": receipt.config_digest,
        "expectedExtensionGeneration": receipt.extension_generation}),
    )
    .await
}

/// Called immediately after the normal user Stop claim, before the TS gate.
pub async fn revoke_pending_start_through(
    captured_previous_generation: u64,
    stop_generation: u64,
) -> Result<(), String> {
    if stop_generation <= captured_previous_generation {
        return Err("iOS Stop has an invalid generation binding".into());
    }
    let expected_request_id = state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .revoke_start_through(captured_previous_generation);
    let Some(expected_request_id) = expected_request_id else {
        return Ok(());
    };
    // This is an intent acknowledgement, never cleanup proof. Swift also remembers
    // the nonce when this dispatch wins the race against the old start dispatch.
    let _: serde_json::Value = call(
        "revokePendingStart",
        serde_json::json!({
            "expectedStartRequestID": expected_request_id,
            "stopRequestID": format!("{stop_generation}:{}", fresh_request_id()?),
        }),
        12,
        None,
        None,
    )
    .await
    .map_err(NativeCallFailure::message)?;
    Ok(())
}

/// Stop-only custody. There is deliberately no conversion to Ready or Observed
/// readiness; revoked original starts cannot be revived through this capability.
#[derive(Clone, Debug)]
pub struct StopSessionTarget {
    host_generation: Arc<std::sync::atomic::AtomicU64>,
    cleanup_proof_eligible: Arc<std::sync::atomic::AtomicBool>,
    session_id: String,
    request_id: String,
    config_digest: String,
    extension_generation: u64,
    original_instances: Vec<TailscaleStoreRetirementInstance>,
    reload_parent_nonce: Option<String>,
    require_writer_proof: bool,
}
impl StopSessionTarget {
    pub fn cleanup_proof_eligible(&self) -> bool {
        self.cleanup_proof_eligible
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn without_cleanup_proof(&self) -> Self {
        self.cleanup_proof_eligible
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.clone()
    }
    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
    pub fn config_digest(&self) -> &str {
        &self.config_digest
    }
    pub fn extension_generation(&self) -> u64 {
        self.extension_generation
    }
    pub fn original_instances(&self) -> &[TailscaleStoreRetirementInstance] {
        &self.original_instances
    }
    pub fn reload_parent_nonce(&self) -> Option<&str> {
        self.reload_parent_nonce.as_deref()
    }
    pub fn requiring_writer_proof(mut self) -> Self {
        self.require_writer_proof = true;
        self
    }

    /// A clean, original ordinary Stop does not need a writer retirement receipt.
    pub fn confirms_ordinary_stop(&self, snapshot: &TunnelStatus) -> bool {
        !self.require_writer_proof
            && confirms_ordinary_stop(
                snapshot,
                self.session_id(),
                self.request_id(),
                self.config_digest(),
                self.extension_generation(),
                self.original_instances(),
            )
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReloadObservation {
    observation_nonce: String,
    snapshot: TunnelStatus,
}

impl ReloadObservation {
    fn snapshot_for(&self, nonce: &str) -> Option<&TunnelStatus> {
        (self.observation_nonce == nonce).then_some(&self.snapshot)
    }
}

fn refine_stop_scope(
    session_id: &str,
    request_id: &str,
    config_digest: &str,
    extension_generation: u64,
    original_instances: &[TailscaleStoreRetirementInstance],
    submitted_runtime_digests: &BTreeSet<String>,
    snapshot: Option<&TunnelStatus>,
) -> Option<ValidatedLiveScope> {
    validate_reload_scope(
        session_id,
        request_id,
        config_digest,
        extension_generation,
        original_instances,
        submitted_runtime_digests,
        snapshot?,
    )
    .ok()
}

async fn prepare_stop_target(
    session_id: &str,
    request_id: &str,
    config_digest: &str,
    extension_generation: u64,
    original_instances: &[TailscaleStoreRetirementInstance],
    submitted_runtime_digests: &BTreeSet<String>,
    required_host_generation: Option<u64>,
) -> Result<StopSessionTarget, String> {
    let host_generation = {
        let state = state().lock().map_err(|_| "iOS VPN state lock poisoned")?;
        let generation = required_host_generation.unwrap_or_else(|| state.generation());
        if !state.accepts_stop_target(generation) {
            return Err(
                "CleanupUnknown: Original stop owner was replaced or has an active dispatch".into(),
            );
        }
        generation
    };
    let nonce = fresh_request_id()?;
    let observed: Result<ReloadObservation, NativeCallFailure> = call(
        "observeReloadSession",
        serde_json::json!({
            "sessionID": session_id, "requestID": request_id, "configDigest": config_digest,
            "extensionGeneration": extension_generation, "observationNonce": nonce,
        }),
        12,
        None,
        None,
    )
    .await;
    if !state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .accepts_stop_target(host_generation)
    {
        return Err("CleanupUnknown: Original stop observation was superseded".into());
    }
    // Failed observation is not failed Stop authority. Only exact positive
    // refinement may carry cleanup evidence; the original identity remains
    // addressable during reloadAccepted, reasserting, or an unresponsive worker.
    let refined = refine_stop_scope(
        session_id,
        request_id,
        config_digest,
        extension_generation,
        original_instances,
        submitted_runtime_digests,
        observed
            .as_ref()
            .ok()
            .and_then(|value| value.snapshot_for(&nonce)),
    );
    let eligible = refined.is_some();
    let ValidatedLiveScope {
        generation,
        instances,
        reload_parent_nonce,
    } = refined.unwrap_or_else(|| ValidatedLiveScope {
        generation: extension_generation,
        instances: original_instances.to_vec(),
        reload_parent_nonce: None,
    });
    Ok(StopSessionTarget {
        host_generation: Arc::new(std::sync::atomic::AtomicU64::new(host_generation)),
        cleanup_proof_eligible: Arc::new(std::sync::atomic::AtomicBool::new(eligible)),
        session_id: session_id.to_owned(),
        request_id: request_id.to_owned(),
        config_digest: config_digest.to_owned(),
        extension_generation: generation,
        original_instances: instances,
        reload_parent_nonce,
        require_writer_proof: false,
    })
}

pub async fn prepare_ready_stop(
    receipt: &ReadySessionReceipt,
) -> Result<StopSessionTarget, String> {
    let digests = receipt.submitted_runtime_digests()?;
    prepare_stop_target(
        &receipt.session_id,
        &receipt.request_id,
        &receipt.config_digest,
        receipt.extension_generation,
        &receipt.original_instances,
        &digests,
        Some(receipt.native_generation),
    )
    .await
}
pub async fn prepare_observed_stop(
    receipt: &ObservedSessionReceipt,
) -> Result<StopSessionTarget, String> {
    prepare_stop_target(
        &receipt.session_id,
        &receipt.request_id,
        &receipt.config_digest,
        receipt.extension_generation,
        &receipt.original_instances,
        &BTreeSet::new(),
        None,
    )
    .await
}
pub async fn stop_target(target: &StopSessionTarget) -> Result<StoppedSessionReceipt, String> {
    let mut expected = serde_json::json!({"expectedStartRequestID": target.request_id,
        "expectedSessionID": target.session_id, "expectedConfigDigest": target.config_digest});
    let eligible = target
        .cleanup_proof_eligible
        .swap(false, std::sync::atomic::Ordering::SeqCst);
    expected["stopOnly"] = serde_json::json!(!eligible);
    expected["ordinaryStop"] = serde_json::json!(
        !target.require_writer_proof && has_no_writer_history(target.original_instances())
    );
    if eligible {
        expected["expectedExtensionGeneration"] = serde_json::json!(target.extension_generation);
    }
    let mut stopped = stop_call_bound(expected, Some(target.host_generation.as_ref())).await?;
    if !eligible {
        // Even a coincidental positive wire response cannot upgrade this
        // explicitly unrefined Stop into cleanup authority.
        stopped.retirement = None;
        stopped.directory_retirement = None;
    } else {
        target
            .cleanup_proof_eligible
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    Ok(stopped)
}

/// Refresh the existing same-process original owner after a provider reload.
/// This does not create custody from a cold-host observation or weaken the
/// generation checks used by ordinary observe_session / stop_session.
pub async fn refresh_ready_session(
    receipt: &ReadySessionReceipt,
) -> Result<ReadySessionReceipt, String> {
    let accepts = || -> Result<bool, String> {
        Ok(state()
            .lock()
            .map_err(|_| "iOS VPN state lock poisoned")?
            .accepts_receipt(receipt.native_generation, receipt.shared_generation))
    };
    if !accepts()? {
        return Err("ReadyUnknown: Original reload custody was superseded".into());
    }
    let nonce = fresh_request_id()?;
    let observed: ReloadObservation = call(
        "observeReloadSession",
        receipt.payload(&nonce),
        12,
        None,
        None,
    )
    .await
    .map_err(NativeCallFailure::message)?;
    if !accepts()? || observed.observation_nonce != nonce {
        return Err("ReadyUnknown: Reload observation nonce or original custody changed".into());
    }
    receipt.updated_from_reload(&observed.snapshot)
}

pub async fn observe_session(receipt: &ReadySessionReceipt) -> Result<(), String> {
    use_bound_session(receipt, None).await.map(drop)
}

/// The exact Core generation and control state that produced the new TUN exclusions.
pub struct TailnetRouteGraph {
    pub incarnation: String,
    pub applied_revision: u64,
    pub effective_digest: String,
    pub control_revision: u64,
}

pub struct TailnetRouteSource<'a> {
    pub instance: i64,
    pub revision: Option<u64>,
    pub digests: &'a std::collections::BTreeMap<String, String>,
}

pub enum TailnetRouteOutcome {
    Applied,
    Retained(String),
    Unconfirmed(String),
}

#[derive(PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum TailnetRouteProof {
    Applied,
    Retained,
    NotSubmitted,
}

pub async fn apply_tailnet_route_exclusions(
    receipt: &ReadySessionReceipt,
    graph: &TailnetRouteGraph,
    expected: &[String],
    target: &[String],
    source: Option<TailnetRouteSource<'_>>,
) -> TailnetRouteOutcome {
    use_tailnet_routes(receipt, graph, expected, target, source, None).await
}

pub enum TailnetRouteWriterIntent<'a> {
    Activate { planner: &'a str },
    Pause { expected: &'a [String] },
    Rebind,
}

pub async fn update_tailnet_route_writer(
    receipt: &ReadySessionReceipt,
    graph: &TailnetRouteGraph,
    target: &[String],
    source: Option<TailnetRouteSource<'_>>,
    sequence: u64,
    intent: TailnetRouteWriterIntent<'_>,
) -> TailnetRouteOutcome {
    let expected = match &intent {
        TailnetRouteWriterIntent::Pause { expected } => *expected,
        _ => target,
    };
    let writer = match intent {
        TailnetRouteWriterIntent::Activate { planner } => serde_json::json!({
            "action": "activate",
            "sequence": sequence.to_string(),
            "planner": planner,
        }),
        TailnetRouteWriterIntent::Pause { .. } => {
            serde_json::json!({"action": "pause", "sequence": sequence.to_string()})
        }
        TailnetRouteWriterIntent::Rebind => {
            serde_json::json!({"action": "rebind", "sequence": sequence.to_string()})
        }
    };
    use_tailnet_routes(receipt, graph, expected, target, source, Some(writer)).await
}

async fn use_tailnet_routes(
    receipt: &ReadySessionReceipt,
    graph: &TailnetRouteGraph,
    expected: &[String],
    target: &[String],
    source: Option<TailnetRouteSource<'_>>,
    writer: Option<serde_json::Value>,
) -> TailnetRouteOutcome {
    let routes = serde_json::json!({
        "incarnation": graph.incarnation,
        "appliedRevision": graph.applied_revision.to_string(),
        "effectiveDigest": graph.effective_digest,
        "controlRevision": graph.control_revision.to_string(),
        "expected": expected,
        "target": target,
        "writer": writer,
        "source": source.map(|source| serde_json::json!({
            "instance": source.instance.to_string(),
            "revision": source.revision.map(|revision| revision.to_string()),
            "digests": source.digests,
        })),
    })
    .to_string();
    if routes.len() > 1024 * 1024 {
        return TailnetRouteOutcome::Retained("The VPN route update exceeds its bound".into());
    }
    match use_bound_session(receipt, Some(routes)).await {
        Ok(Some(TailnetRouteProof::Applied)) => TailnetRouteOutcome::Applied,
        Ok(Some(TailnetRouteProof::Retained)) => {
            TailnetRouteOutcome::Retained("iOS kept the previous VPN routes".into())
        }
        Ok(Some(TailnetRouteProof::NotSubmitted)) => {
            TailnetRouteOutcome::Retained("iOS did not submit a VPN route change".into())
        }
        Ok(None) => TailnetRouteOutcome::Unconfirmed("iOS did not attest the route outcome".into()),
        Err(reason) => TailnetRouteOutcome::Unconfirmed(reason),
    }
}

async fn use_bound_session(
    receipt: &ReadySessionReceipt,
    route_exclusions: Option<String>,
) -> Result<Option<TailnetRouteProof>, String> {
    let is_route_update = route_exclusions.is_some();
    let accepts = || -> Result<bool, String> {
        Ok(state()
            .lock()
            .map_err(|_| "iOS VPN state lock poisoned")?
            .accepts_receipt(receipt.native_generation, receipt.shared_generation))
    };
    if !accepts()? {
        if is_route_update {
            return Ok(Some(TailnetRouteProof::NotSubmitted));
        }
        return Err("ReadyUnknown: iOS session receipt was superseded".into());
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Observation {
        observation_nonce: String,
        snapshot: Option<TunnelStatus>,
        route_outcome: Option<TailnetRouteProof>,
    }
    let nonce = fresh_request_id()?;
    let mut payload = receipt.payload(&nonce);
    let (command, timeout) = if let Some(exclusions) = route_exclusions {
        payload["routeExclusions"] = exclusions.into();
        ("applyTailnetRouteExclusions", 70)
    } else {
        ("observeSession", 12)
    };
    let observed: Observation = call(command, payload, timeout, None, None)
        .await
        .map_err(NativeCallFailure::message)?;
    if !accepts()? || observed.observation_nonce != nonce {
        return Err("ReadyUnknown: iOS live observation does not match the ready session".into());
    }
    if is_route_update
        && observed.route_outcome == Some(TailnetRouteProof::NotSubmitted)
        && observed.snapshot.is_none()
    {
        return Ok(observed.route_outcome);
    }
    let snapshot = observed
        .snapshot
        .ok_or("ReadyUnknown: iOS live snapshot is missing")?;
    if snapshot.extension_generation != Some(receipt.extension_generation)
        || observed.route_outcome == Some(TailnetRouteProof::NotSubmitted)
    {
        return Err("ReadyUnknown: iOS live observation does not match the ready session".into());
    }
    receipt.updated_from_reload(&snapshot)?;
    Ok(observed.route_outcome)
}
/// Refresh a previously observed original manager without manufacturing local
/// start custody. Its same owner and complete original run history stay bound.
pub async fn refresh_observed_session(
    receipt: &ObservedSessionReceipt,
) -> Result<ObservedSessionReceipt, String> {
    let generation = state()
        .lock()
        .map_err(|_| "iOS VPN state lock poisoned")?
        .generation();
    let nonce = fresh_request_id()?;
    let observed: ReloadObservation = call("observeReloadSession", serde_json::json!({
        "sessionID": receipt.session_id, "requestID": receipt.request_id,
        "configDigest": receipt.config_digest, "extensionGeneration": receipt.extension_generation,
        "observationNonce": nonce,
    }), 12, None, None).await.map_err(NativeCallFailure::message)?;
    if observed.observation_nonce != nonce
        || state()
            .lock()
            .map_err(|_| "iOS VPN state lock poisoned")?
            .generation()
            != generation
    {
        return Err("ReadyUnknown: Observed reload custody was superseded".into());
    }
    receipt.updated_from_reload(&observed.snapshot)
}

/// A fresh diagnostic observation. Consumers must also verify the authenticated
/// Go management response before using its node or loopback port projection.
pub struct ObservedMeasurement {
    pub session: ObservedSessionReceipt,
    pub targets: MeasurementTargets,
    pub api_port: u16,
    pub probe_port: u16,
    /// Empty when the running provider predates this field or has no usable pool.
    pub probe_pool_ports: Vec<u16>,
    pub incarnation: String,
    pub applied_revision: u64,
    pub effective_digest: String,
    pub control_revision: u64,
    pub network_canary: Option<ObservedNetworkCanary>,
}

pub enum MeasurementTargets {
    Boot(ColdMeasurementBinding),
    Legacy {
        saved_digest: String,
        targets: BTreeMap<String, String>,
    },
    Hot(Option<ColdMeasurementBinding>),
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyMeasurementCapture {
    saved_digest: String,
    targets: BTreeMap<String, String>,
    api_port: u16,
    probe_port: u16,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MeasurementObservation {
    generation: u64,
    capture: Option<LegacyMeasurementCapture>,
    binding: Option<ColdMeasurementBinding>,
    hot: Option<bool>,
    api_port: Option<u16>,
    probe_port: Option<u16>,
    probe_pool_ports: Option<Vec<u16>>,
    incarnation: String,
    applied_revision: String,
    effective_digest: String,
    control_revision: String,
    network_canary: Option<serde_json::Value>,
}

async fn observe_current_provider(
    include_measurement: bool,
    include_network_canary: bool,
) -> Result<(ObservedSessionReceipt, Option<MeasurementObservation>), String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Observation {
        observation_nonce: String,
        snapshot: TunnelStatus,
        measurement: Option<MeasurementObservation>,
    }
    let generation = || -> Result<u64, String> {
        Ok(state()
            .lock()
            .map_err(|_| "iOS VPN state lock poisoned")?
            .generation())
    };
    let before = generation()?;
    let nonce = fresh_request_id()?;
    let observed: Observation = call(
        "observeCurrentSession",
        serde_json::json!({"observationNonce": nonce, "includeMeasurement": include_measurement,
            "includeNetworkCanary": include_network_canary}),
        12,
        None,
        None,
    )
    .await
    .map_err(NativeCallFailure::message)?;
    if observed.observation_nonce != nonce
        || generation()? != before
        || observed.measurement.is_some() != include_measurement
    {
        return Err("ReadyUnknown: Current native observation was superseded".into());
    }
    Ok((
        ObservedSessionReceipt::from_live(&observed.snapshot)?,
        observed.measurement,
    ))
}

pub async fn observe_current_session() -> Result<ObservedSessionReceipt, String> {
    observe_current_provider(false, false)
        .await
        .map(|(session, _)| session)
}

#[derive(Clone, PartialEq, Eq)]
pub struct IosTrafficHistoryOwner {
    pub session_id: String,
    pub request_id: String,
    pub config_digest: String,
    pub extension_generation: u64,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IosTrafficHistoryCursor {
    pub source_epoch: String,
    pub sequence: u64,
}

pub struct IosTrafficHistory {
    pub source_epoch: String,
    pub now_monotonic_ms: u64,
    pub samples: Vec<IosTrafficHistorySample>,
    pub encrypted_dns_state: i32,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IosTrafficHistorySample {
    pub sequence: u64,
    pub monotonic_ms: u64,
    pub observed_at_ms: u64,
    pub total_upload: u64,
    pub total_download: u64,
    #[serde(skip_serializing)]
    pub active_connections: u32,
    pub reprime: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IosTrafficHistoryReply {
    observation_nonce: String,
    identity: IosTrafficHistoryIdentity,
    extension_generation: u64,
    history: IosTrafficWindowReply,
    #[serde(default)]
    encrypted_dns_state: i32,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IosTrafficHistoryIdentity {
    #[serde(rename = "sessionID")]
    session_id: String,
    #[serde(rename = "requestID")]
    request_id: String,
    config_digest: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IosTrafficWindowReply {
    source_epoch: String,
    now_monotonic_ms: u64,
    samples: Vec<IosTrafficHistorySample>,
}

/// Read the current extension's own sampling clock and already retained points.
/// This neither establishes a new VPN owner nor samples the host gRPC stream.
pub async fn read_traffic_history(
    owner: &IosTrafficHistoryOwner,
    after: Option<&IosTrafficHistoryCursor>,
) -> Result<IosTrafficHistory, String> {
    let generation = || -> Result<u64, String> {
        Ok(state()
            .lock()
            .map_err(|_| "iOS VPN state lock poisoned")?
            .generation())
    };
    let before = generation()?;
    let nonce = fresh_request_id()?;
    let observed: IosTrafficHistoryReply = call(
        "observeTrafficHistory",
        serde_json::json!({"sessionID": owner.session_id, "requestID": owner.request_id,
            "configDigest": owner.config_digest, "extensionGeneration": owner.extension_generation,
            "observationNonce": nonce, "after": after}),
        4,
        None,
        None,
    )
    .await
    .map_err(NativeCallFailure::message)?;
    if generation()? != before {
        return Err("Traffic history observation was superseded".into());
    }
    observed.validate(owner, &nonce, after)
}

impl IosTrafficHistoryReply {
    fn validate(
        self,
        owner: &IosTrafficHistoryOwner,
        nonce: &str,
        after: Option<&IosTrafficHistoryCursor>,
    ) -> Result<IosTrafficHistory, String> {
        let IosTrafficWindowReply {
            source_epoch,
            now_monotonic_ms,
            samples,
        } = self.history;
        if self.observation_nonce != nonce
            || self.identity.session_id != owner.session_id
            || self.identity.request_id != owner.request_id
            || self.identity.config_digest != owner.config_digest
            || self.extension_generation != owner.extension_generation
            || source_epoch.is_empty()
            || source_epoch.len() > 64
            || samples.first().is_some_and(|first| {
                after.is_some_and(|after| {
                    after.source_epoch == source_epoch && first.sequence <= after.sequence
                })
            })
        {
            return Err("Traffic history did not match the active VPN sample window".into());
        }
        Ok(IosTrafficHistory {
            source_epoch,
            now_monotonic_ms,
            samples,
            encrypted_dns_state: self.encrypted_dns_state,
        })
    }
}

#[cfg(test)]
#[test]
fn ios_traffic_history_delivers_dns_state_without_samples() {
    let owner = IosTrafficHistoryOwner {
        session_id: "session".into(),
        request_id: "request".into(),
        config_digest: "digest".into(),
        extension_generation: 7,
    };
    let after = IosTrafficHistoryCursor {
        source_epoch: "source".into(),
        sequence: 9,
    };
    let legacy = serde_json::json!({
        "observationNonce": "nonce",
        "identity": {"sessionID": "session", "requestID": "request", "configDigest": "digest"},
        "extensionGeneration": 7,
        "history": {"sourceEpoch": "source", "nowMonotonicMs": 1200, "samples": []}
    });
    let decode = |data| {
        serde_json::from_value::<IosTrafficHistoryReply>(data)
            .unwrap()
            .validate(&owner, "nonce", Some(&after))
    };
    assert_eq!(decode(legacy.clone()).unwrap().encrypted_dns_state, 0);
    for state in [2, 1, 0, 3] {
        let mut reply = legacy.clone();
        reply["encryptedDnsState"] = state.into();
        let observed = decode(reply).unwrap();
        assert!(observed.samples.is_empty());
        assert_eq!(observed.encrypted_dns_state, state);
    }
    let mut retired = legacy;
    retired["extensionGeneration"] = 6.into();
    retired["encryptedDnsState"] = 2.into();
    assert!(decode(retired).is_err());
}

pub async fn observe_current_measurement(
    include_network_canary: bool,
) -> Result<ObservedMeasurement, String> {
    let (session, view) = observe_current_provider(true, include_network_canary).await?;
    let view = view.ok_or("ReadyUnknown: The original VPN did not attest its measurement graph")?;
    let digest = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    let revision = |value: &str| {
        value
            .parse::<u64>()
            .ok()
            .filter(|revision| revision.to_string() == value)
    };
    let (targets, api_port, probe_port) = match (
        view.capture,
        view.binding,
        view.hot,
        view.api_port,
        view.probe_port,
    ) {
        (Some(old), None, None, None, None) if digest(&old.saved_digest) => (
            MeasurementTargets::Legacy {
                saved_digest: old.saved_digest,
                targets: old.targets,
            },
            old.api_port,
            old.probe_port,
        ),
        (None, Some(binding), None, Some(api), Some(probe)) if digest(&binding.targets_digest) => {
            (MeasurementTargets::Boot(binding), api, probe)
        }
        (None, binding, Some(true), Some(api), Some(probe))
            if binding
                .as_ref()
                .is_none_or(|value| digest(&value.targets_digest)) =>
        {
            (MeasurementTargets::Hot(binding), api, probe)
        }
        _ => return Err("ReadyUnknown: The VPN measurement projection is unsupported".into()),
    };
    if view.generation != session.extension_generation()
        || view.incarnation.trim().is_empty()
        || view.incarnation.len() > 256
        || !digest(&view.effective_digest)
        || api_port == 0
        || probe_port == 0
        || api_port == probe_port
    {
        return Err("ReadyUnknown: The original VPN measurement observation changed".into());
    }
    let mut used = BTreeSet::from([0, api_port, probe_port]);
    let probe_pool_ports = view
        .probe_pool_ports
        .filter(|ports| ports.iter().all(|port| used.insert(*port)))
        .unwrap_or_default();
    Ok(ObservedMeasurement {
        session,
        targets,
        api_port,
        probe_port,
        probe_pool_ports,
        incarnation: view.incarnation,
        applied_revision: revision(&view.applied_revision)
            .filter(|revision| *revision > 0)
            .ok_or("ReadyUnknown: The VPN measurement revision is invalid")?,
        effective_digest: view.effective_digest,
        control_revision: revision(&view.control_revision)
            .ok_or("ReadyUnknown: The VPN measurement control revision is invalid")?,
        network_canary: view
            .network_canary
            .and_then(|value| serde_json::from_value::<ObservedNetworkCanary>(value).ok())
            .filter(|canary| {
                canary.port != 0
                    && canary.port != api_port
                    && canary.port != probe_port
                    && match (&canary.mapping_digest, &canary.conditions_digest, view.hot) {
                        (Some(value), None, None) | (None, Some(value), Some(true)) => {
                            digest(value)
                        }
                        _ => false,
                    }
            }),
    })
}

pub fn started() -> bool {
    state().lock().map(|state| state.running()).unwrap_or(false)
}

pub fn observed_running() -> Option<bool> {
    state().lock().ok()?.observed_running()
}

#[cfg(test)]
mod retirement_tests;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TLSFingerprintCapabilitiesResponse {
    pub document: Option<String>,
    pub binary_sha256: String,
}

/// Queries the actual PacketTunnel extension; disconnected/old extensions are unknown.
pub async fn tls_fingerprint_capabilities() -> Result<TLSFingerprintCapabilitiesResponse, String> {
    call(
        "tlsFingerprintCapabilities",
        serde_json::json!({}),
        5,
        None,
        None,
    )
    .await
    .map_err(NativeCallFailure::message)
}

#[cfg(test)]
mod directory_retirement_tests;
