//! 进程监管 owner：受管核的杀停（直起 / helper 两腿）、启动期 stale-core 清扫与 root 孤儿提权清扫，
//! 以及 pid 层的观测原语（信号 / 探活 / 进程身份令牌）。
//!
//! [`pid_alive`] / [`send_signal`] 被 `proxy` 外部消费（`speedtest.rs` / `tailscale_login_core.rs`），
//! façade 必须 `pub(crate) use` 再导出（§B.3）。

pub(in crate::runtime::proxy) mod direct_custody;
mod direct_stop;
pub(in crate::runtime::proxy) mod owner_proof;
pub(crate) use direct_custody::DirectCoreSlot;
use direct_custody::WorkerNonce;
pub(super) use direct_custody::{HelperStartToken, HelperStopNonce};
pub(super) use direct_stop::DirectStopIo;
use direct_stop::NativeStopIo;

use std::future::poll_fn;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use crate::runtime::core_child::Child;
use polaris_core_supervisor::{scan_running_cores, stale_cores, CoreProcess, Signal, StaleCores};

use polaris_helper_proto::Platform;

use crate::runtime::helper::{HelperStopOps, HelperStopTarget};

use super::{code, ProxyRuntime, StartError};

#[cfg(target_os = "ios")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IosSystemVpnPhase {
    Starting,
    Ready,
    Closing,
    Unavailable,
}

#[cfg(target_os = "ios")]
enum IosStartupObservationError {
    Unavailable,
    StopUnconfirmed(&'static str),
}

/// A private comparison view. Only the native receipt adapter supplies it in
/// production; a matching census never asserts global resource disposal.
#[cfg(any(target_os = "ios", test))]
#[derive(Clone)]
pub(super) struct WriterRunScope {
    pub(super) nonce: String,
    pub(super) digest: String,
    pub(super) terminal: bool,
    pub(super) complete: bool,
    pub(super) no_store: bool,
    pub(super) nodes: Vec<WriterNodeScope>,
}

#[cfg(any(target_os = "ios", test))]
#[derive(Clone)]
pub(super) struct WriterNodeScope {
    pub(super) tag: String,
    pub(super) directory: String,
    pub(super) file: String,
    pub(super) terminal: bool,
}

#[cfg(any(target_os = "ios", test))]
type WriterNodeSet = std::collections::BTreeSet<(String, String, String)>;

#[cfg(any(target_os = "ios", test))]
type WriterIndex = std::collections::BTreeMap<String, (WriterRunScope, WriterNodeSet)>;

#[cfg(any(target_os = "ios", test))]
fn writer_census_index(runs: &[WriterRunScope]) -> Result<WriterIndex, String> {
    use std::collections::BTreeSet;
    let unknown = || "nativeRetirementUnknown".to_owned();
    let hex = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let mut result = WriterIndex::new();
    for run in runs {
        let mut nodes = WriterNodeSet::new();
        let mut tags = BTreeSet::new();
        let mut directories = BTreeSet::new();
        for node in &run.nodes {
            if node.tag.is_empty()
                || !std::path::Path::new(&node.directory).is_absolute()
                || std::path::Path::new(&node.directory).join("tailscaled.state")
                    != std::path::Path::new(&node.file)
                || !tags.insert(&node.tag)
                || !directories.insert(&node.directory)
                || !nodes.insert((node.tag.clone(), node.directory.clone(), node.file.clone()))
            {
                return Err(unknown());
            }
        }
        if !hex(&run.nonce)
            || !hex(&run.digest)
            || result
                .insert(run.nonce.clone(), (run.clone(), nodes))
                .is_some()
        {
            return Err(unknown());
        }
    }
    Ok(result)
}

#[cfg(any(target_os = "ios", test))]
pub(super) fn verify_writer_census(
    original: &[WriterRunScope],
    retired: &[WriterRunScope],
    anchor: (&str, Option<&str>),
    main_scope: &[(String, String, String)],
    submitted_runtime_digests: &std::collections::BTreeSet<String>,
    unobserved_submission: bool,
) -> Result<(), String> {
    let unknown = || "nativeRetirementUnknown".to_owned();
    let before = writer_census_index(original)?;
    let after = writer_census_index(retired)?;
    let expected: WriterNodeSet = main_scope.iter().cloned().collect();
    if before.is_empty() || expected.len() != main_scope.len() {
        return Err(unknown());
    }
    for (nonce, (run, nodes)) in &after {
        if !run.complete
            || !run.terminal
            || run.nodes.iter().any(|node| !node.terminal)
            || (!before.contains_key(nonce)
                && (!submitted_runtime_digests.contains(&run.digest)
                    || (unobserved_submission && (!run.no_store || !nodes.is_subset(&expected)))))
        {
            return Err(unknown());
        }
    }
    let mut owns_current = false;
    let mut current_candidates = 0;
    for (nonce, (run, nodes)) in &before {
        let (terminal, terminal_nodes) = after.get(nonce).ok_or_else(unknown)?;
        if run.digest != terminal.digest || nodes != terminal_nodes {
            return Err(unknown());
        }
        // Historical runs keep their own exact scope. A logical profile can
        // select P and later L without changing its digest; only the current
        // nonterminal original run anchors the currently reserved main scope.
        if !run.terminal
            && anchor
                .1
                .map_or(run.digest == anchor.0, |nonce| run.nonce == nonce)
        {
            current_candidates += 1;
            owns_current = nodes == &expected;
        }
    }
    // A hot Stop already matched the active union against the registry before
    // dispatch. Legacy Stop still needs the single original live anchor.
    if (anchor.1.is_some() && current_candidates != 1)
        || (anchor.1.is_none()
            && submitted_runtime_digests.is_empty()
            && (!owns_current || current_candidates != 1))
    {
        return Err(unknown());
    }
    Ok(())
}

/// A failed original Start has no Ready baseline. Its trusted final Go
/// constructor census must instead match every node in the original claim.
/// This permits only local token removal, never SDK profile mutation.
#[cfg(any(target_os = "ios", test))]
pub(super) fn verify_pre_ready_writer_census(
    retired: &[WriterRunScope],
    digest: &str,
    main_scope: &[(String, String, String)],
) -> Result<(), String> {
    let indexed = writer_census_index(retired)?;
    let expected: WriterNodeSet = main_scope.iter().cloned().collect();
    if indexed.is_empty() || expected.is_empty() || expected.len() != main_scope.len() {
        return Err("nativeRetirementUnknown".into());
    }
    if indexed.values().any(|(run, nodes)| {
        run.digest != digest
            || !run.complete
            || !run.terminal
            || nodes != &expected
            || run.nodes.iter().any(|node| !node.terminal)
    }) {
        return Err("nativeRetirementUnknown".into());
    }
    Ok(())
}

#[cfg(target_os = "ios")]
fn native_writer_scopes(
    runs: &[polaris_ios_services::TailscaleStoreRetirementInstance],
) -> Vec<WriterRunScope> {
    use polaris_ios_services::TailscaleWriterState;
    let terminal = |state| {
        matches!(
            state,
            TailscaleWriterState::SealedDrained | TailscaleWriterState::NoStoreConstruction
        )
    };
    runs.iter()
        .map(|run| WriterRunScope {
            nonce: run.run_nonce.clone(),
            digest: run.config_digest.clone(),
            terminal: terminal(run.terminal),
            complete: run.census_complete,
            no_store: run.terminal == TailscaleWriterState::NoStoreConstruction,
            nodes: run
                .nodes
                .iter()
                .map(|node| WriterNodeScope {
                    tag: node.tag.clone(),
                    directory: node.state_directory.clone(),
                    file: node.state_file.clone(),
                    terminal: terminal(node.writer_state),
                })
                .collect(),
        })
        .collect()
}

/// A detached Android Stop can finish after its waiter is cancelled. Drop
/// ends only the local booking; uncertainty remains sticky across retries.
pub(super) struct AndroidStopBooking<'a> {
    custody: &'a std::sync::Mutex<Option<super::AndroidGlobalCustody>>,
    birth: super::AndroidRequestBirth,
    nonce: Arc<()>,
    was_certain: bool,
    completed: bool,
    #[cfg(target_os = "android")]
    runtime_tailscale: Vec<Arc<super::android_bridge::tailscale_store::RuntimeMainWriter>>,
}

impl AndroidStopBooking<'_> {
    fn birth(&self) -> super::AndroidRequestBirth {
        self.birth.clone()
    }

    pub(super) fn finish_with_gate(
        self,
        result: Result<(), String>,
        mesh: &crate::runtime::mesh::MeshRuntime,
        gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), String> {
        self.finish(result, |token| {
            mesh.release_tailscale_main_states_if_token(token, gate)
        })
    }

    pub(super) fn finish_without_main(self, result: Result<(), String>) -> Result<(), String> {
        self.finish(result, |_| {
            Err("Android global Stop lacks the TS gate for a main claim".into())
        })
    }

    fn finish(
        mut self,
        result: Result<(), String>,
        release_main: impl FnOnce(
            &crate::runtime::tailscale_login_core::MainBirthToken,
        ) -> Result<bool, String>,
    ) -> Result<(), String> {
        let mut guard = self
            .custody
            .lock()
            .map_err(|_| "Android global custody poisoned after Stop".to_string())?;
        let attempt = guard
            .as_mut()
            .filter(|attempt| {
                attempt.birth.same(&self.birth)
                    && attempt
                        .stop_inflight
                        .as_ref()
                        .is_some_and(|nonce| Arc::ptr_eq(nonce, &self.nonce))
            })
            .ok_or("Android global Stop custody changed")?;
        // A definite rejection (for example Busy while native close is still
        // owned) adds no uncertainty; a later certain ACK may still release.
        if self.was_certain
            && !attempt.historic_unknown
            && result
                .as_ref()
                .is_err_and(|error| error.starts_with(super::android_bridge::STOP_REJECTED))
        {
            attempt.stop_inflight = None;
            self.completed = true;
            return result;
        }
        if !self.was_certain || attempt.historic_unknown || result.is_err() {
            attempt.stop_inflight = None;
            attempt.historic_unknown = true;
            self.completed = true;
            return result.and_then(|()| {
                Err(
                    "Android global cleanup-unknown: earlier detached Stop may still complete"
                        .into(),
                )
            });
        }
        if let Some(token) = &self.birth.main_token {
            match release_main(token) {
                Ok(true) => {}
                Ok(false) => {
                    attempt.stop_inflight = None;
                    attempt.historic_unknown = true;
                    self.completed = true;
                    return Err("Android main Stop ACK did not match its registry birth".into());
                }
                Err(error) => {
                    attempt.stop_inflight = None;
                    attempt.historic_unknown = true;
                    self.completed = true;
                    return Err(error);
                }
            }
        }
        // This is the same mutex critical section as nonce validation and
        // registry compare-remove. No new Start can observe an unbooked gap.
        *guard = None;
        self.completed = true;
        Ok(())
    }
}

impl Drop for AndroidStopBooking<'_> {
    fn drop(&mut self) {
        if !self.completed {
            if let Ok(mut guard) = self.custody.lock() {
                if let Some(attempt) = guard.as_mut().filter(|attempt| {
                    attempt.birth.same(&self.birth)
                        && attempt
                            .stop_inflight
                            .as_ref()
                            .is_some_and(|nonce| Arc::ptr_eq(nonce, &self.nonce))
                }) {
                    attempt.stop_inflight = None;
                    attempt.historic_unknown = true;
                }
            }
        }
    }
}

/// The blocking Stop returns this non-cloneable permit with its ACK. It stays
/// booked through final Child→pid validation; Drop only releases booking.
pub(super) struct HelperStopPermit {
    child: Arc<std::sync::Mutex<DirectCoreSlot>>,
    attempt: HelperStartToken,
    target: HelperStopTarget,
    nonce: HelperStopNonce,
}

impl HelperStopPermit {
    pub(super) fn new(
        child: Arc<std::sync::Mutex<DirectCoreSlot>>,
        attempt: HelperStartToken,
        target: HelperStopTarget,
        nonce: HelperStopNonce,
    ) -> Self {
        Self {
            child,
            attempt,
            target,
            nonce,
        }
    }

    pub(super) fn nonce(&self) -> &HelperStopNonce {
        &self.nonce
    }

    fn attempt(&self) -> &HelperStartToken {
        &self.attempt
    }

    fn target(&self) -> HelperStopTarget {
        self.target
    }
}

impl Drop for HelperStopPermit {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            child.finish_helper_stop_ipc(&self.attempt, &self.nonce);
        }
    }
}

/// Owns only the ordinary direct Stop booking. The Child never leaves the
/// slot, including when its native wait future is cancelled or errors.
struct NativeStopBooking {
    slot: Arc<std::sync::Mutex<DirectCoreSlot>>,
    identity: RunIdentity,
    nonce: WorkerNonce,
}

impl NativeStopBooking {
    fn poll_wait(
        &self,
        cx: &mut Context<'_>,
        io: &dyn DirectStopIo,
    ) -> Poll<Result<std::process::ExitStatus, String>> {
        match self.slot.lock() {
            Ok(mut slot) => slot.poll_native_wait(&self.identity, &self.nonce, cx, |child, cx| {
                io.poll_wait(child, cx)
            }),
            Err(_) => Poll::Ready(Err(
                "direct Child custody poisoned during native wait".into()
            )),
        }
    }

    fn signal(&self, signal: impl FnOnce(&mut Child) -> std::io::Result<()>) -> Result<(), String> {
        self.slot
            .lock()
            .map_err(|_| "direct Child custody poisoned before stop signal".to_owned())?
            .signal_native_stop(&self.identity, &self.nonce, signal)
    }
}

impl Drop for NativeStopBooking {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.slot.lock() {
            slot.finish_native_stop_booking(&self.identity, &self.nonce);
        }
    }
}

/// Identity of one locally spawned core. The token is minted before spawn and
/// attached only to the resulting Child, so neither a reused PID nor a later
/// lifecycle request can impersonate that run.
#[derive(Clone)]
pub(super) struct RunIdentity(pub(super) Arc<RunToken>);

pub(super) struct RunToken {
    /// Opaque test evidence correlation, minted once per actual direct Child.
    /// The Arc is still the live instance proof.
    #[cfg(test)]
    persisted_ref: String,
}

impl RunIdentity {
    pub(super) fn new() -> Self {
        Self(Arc::new(RunToken {
            #[cfg(test)]
            persisted_ref: format!("direct-{}", uuid::Uuid::new_v4()),
        }))
    }

    pub(super) fn same_run(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    #[cfg(test)]
    pub(super) fn persisted_ref(&self) -> &str {
        &self.0.persisted_ref
    }
}

pub(super) struct DirectCoreRun {
    child: Option<Child>,
    #[cfg(unix)]
    lost_wait_ownership: bool,
    pub(super) identity: RunIdentity,
    pub(super) main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    pub(super) native_members: Option<owner_proof::SealedNativeMembers>,
}

impl DirectCoreRun {
    #[cfg(test)]
    pub(super) fn new(child: impl Into<Child>) -> Self {
        Self::with_identity(child.into(), RunIdentity::new())
    }

    pub(super) fn with_identity(child: Child, identity: RunIdentity) -> Self {
        Self {
            child: Some(child),
            #[cfg(unix)]
            lost_wait_ownership: false,
            identity,
            main_token: None,
            native_members: None,
        }
    }

    fn wait_allowed(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        if self.lost_wait_ownership {
            return Err(std::io::Error::from_raw_os_error(
                nix::errno::Errno::ECHILD as i32,
            ));
        }
        Ok(())
    }

    fn retain_wait_error(&mut self, error: &std::io::Error) {
        #[cfg(unix)]
        if error.raw_os_error() == Some(nix::errno::Errno::ECHILD as i32) {
            self.lost_wait_ownership = true;
        }
        #[cfg(not(unix))]
        let _ = error;
    }

    pub(super) fn try_wait_with(
        &mut self,
        wait: impl FnOnce(&mut Child) -> std::io::Result<Option<std::process::ExitStatus>>,
    ) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.wait_allowed()?;
        let result = wait(self.child.as_mut().expect("custody Child retained"));
        if let Err(error) = &result {
            self.retain_wait_error(error);
        }
        result
    }

    pub(super) fn poll_wait_with(
        &mut self,
        cx: &mut Context<'_>,
        wait: impl FnOnce(
            &mut Child,
            &mut Context<'_>,
        ) -> Poll<std::io::Result<std::process::ExitStatus>>,
    ) -> Poll<std::io::Result<std::process::ExitStatus>> {
        if let Err(error) = self.wait_allowed() {
            return Poll::Ready(Err(error));
        }
        let result = wait(self.child.as_mut().expect("custody Child retained"), cx);
        if let Poll::Ready(Err(error)) = &result {
            self.retain_wait_error(error);
        }
        result
    }

    pub(super) fn signal_with(
        &mut self,
        signal: impl FnOnce(&mut Child) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        self.wait_allowed()?;
        signal(self.child.as_mut().expect("custody Child retained"))
    }

    #[cfg(test)]
    pub(super) fn child_id_for_test(&self) -> Option<u32> {
        self.child.as_ref().expect("custody Child retained").id()
    }

    #[cfg(test)]
    pub(super) fn into_child_for_test(mut self) -> Child {
        self.wait_allowed()
            .expect("test cannot extract lost native identity");
        self.child.take().expect("custody Child retained")
    }

    #[cfg(test)]
    pub(super) fn child_for_test(&mut self) -> &mut Child {
        self.child.as_mut().expect("custody Child retained")
    }

    #[cfg(test)]
    pub(super) fn with_main_token(
        child: Child,
        identity: RunIdentity,
        token: crate::runtime::tailscale_login_core::MainBirthToken,
    ) -> Self {
        let mut run = Self::with_identity(child, identity);
        run.main_token = Some(token);
        run
    }
}

// Tokio's Unix Child Drop may wait again or enqueue the old PID. ECHILD
// permanently loses that authority: isolate just this wrapper, once per birth.
// The slot and logical owner stay Unknown; this is not cleanup or NoOwner.
#[cfg(unix)]
impl Drop for DirectCoreRun {
    fn drop(&mut self) {
        if self.lost_wait_ownership {
            if let Some(child) = self.child.take() {
                std::mem::forget(child);
            }
        }
    }
}

/// SIGTERM→SIGKILL 宽限期（上游 `stopSingBoxProcess` 的 5s 优雅窗口，:5230）。
pub(super) const STOP_GRACE: Duration = Duration::from_secs(5);

/// stale-core 清扫 SIGTERM→SIGKILL 宽限期（对齐 上游 `killOrphanedProcessesLinux` 的 1.5s，:1132）。
pub(super) const STALE_KILL_GRACE: Duration = Duration::from_millis(1_500);

impl ProxyRuntime {
    fn book_android_global_start_locked(
        custody: &mut Option<super::AndroidGlobalCustody>,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    ) -> Result<super::AndroidRequestBirth, String> {
        if custody.is_some() {
            return Err("Android global Start/Stop request is still owned".into());
        }
        let birth = super::AndroidRequestBirth {
            identity: Arc::new(()),
            main_token,
        };
        *custody = Some(super::AndroidGlobalCustody {
            birth: birth.clone(),
            exact_target: None,
            stop_only: false,
            start_confirmed: false,
            historic_unknown: false,
            stop_inflight: None,
            #[cfg(target_os = "android")]
            runtime_tailscale: None,
        });
        Ok(birth)
    }

    /// The TS gate is held by start_inner. Read the real generation while
    /// holding the same Android custody mutex that explicit Start holds across
    /// its generation claim; an older attempt cannot book after being replaced.
    pub(super) fn book_android_global_start_for_generation(
        &self,
        my_gen: u64,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    ) -> Result<Option<super::AndroidRequestBirth>, String> {
        #[cfg(target_os = "android")]
        let closing = self
            .desktop_shutdown
            .lock()
            .map_err(|_| "proxy shutdown admission poisoned")?;
        #[cfg(target_os = "android")]
        if *closing {
            return Ok(None);
        }
        let mut custody = self
            .android_main_token
            .lock()
            .map_err(|_| "Android global custody poisoned".to_string())?;
        if self.gate.generation() != my_gen {
            return Ok(None);
        }
        Self::book_android_global_start_locked(&mut custody, main_token).map(Some)
    }

    #[cfg(test)]
    pub(super) fn book_android_global_start(
        &self,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    ) -> Result<super::AndroidRequestBirth, String> {
        let mut custody = self
            .android_main_token
            .lock()
            .map_err(|_| "Android global custody poisoned".to_string())?;
        Self::book_android_global_start_locked(&mut custody, main_token)
    }

    pub(super) fn confirm_android_global_start(
        &self,
        birth: &super::AndroidRequestBirth,
        exact_target: super::android_bridge::AndroidExactTarget,
    ) -> Result<(), String> {
        if !exact_target.is_valid() {
            return Err("Android global Start receipt has invalid exact target".into());
        }
        let mut custody = self
            .android_main_token
            .lock()
            .map_err(|_| "Android global custody poisoned after Start".to_string())?;
        let attempt = custody
            .as_mut()
            .filter(|attempt| attempt.birth.same(birth) && !attempt.stop_only)
            .ok_or("Android global Start custody changed")?;
        if attempt
            .exact_target
            .as_ref()
            .is_some_and(|current| current != &exact_target)
        {
            return Err("Android global Start exact target changed".into());
        }
        attempt.exact_target = Some(exact_target);
        attempt.start_confirmed = true;
        Ok(())
    }

    /// 认领世代并把系统起的核记到本运行时名下，之后的停核凭这份归属走同一条路。
    #[cfg(any(target_os = "android", test))]
    pub(super) fn claim_android_system_core(
        &self,
        generation: u64,
        target: &super::android_bridge::AndroidExactTarget,
    ) -> Option<u64> {
        let mut crash = self.crash_lock();
        let mut custody = self.android_main_token.lock().ok()?;
        if custody.is_some() {
            return None;
        }
        let my_gen = self.claim_generation(
            Some(generation),
            polaris_core_supervisor::LifecycleKind::Start,
        )?;
        crash.reset_user_aborted();
        let birth = Self::book_android_global_start_locked(&mut custody, None).ok()?;
        drop(custody);
        self.confirm_android_global_start(&birth, target.clone())
            .ok()?;
        #[cfg(target_os = "android")]
        super::android_bridge::confirm_system_start(target);
        Some(my_gen)
    }

    /// 接管没有完成：核仍归系统，不留归属。
    #[cfg(target_os = "android")]
    pub(super) fn release_unadopted_android_core(
        &self,
        target: &super::android_bridge::AndroidExactTarget,
    ) {
        if self.core_running() {
            return;
        }
        super::android_bridge::abandon_system_start(target);
        if let Ok(mut custody) = self.android_main_token.lock() {
            if custody.as_ref().is_some_and(|attempt| {
                attempt.exact_target.as_ref() == Some(target) && attempt.stop_inflight.is_none()
            }) {
                *custody = None;
            }
        }
    }

    /// 核已被系统侧（小组件、磁贴、系统设置、别的 VPN）停掉：收掉旧会话的本地状态，之后改设置、
    /// 再连接和接管系统起的新核都照常。
    #[cfg(target_os = "android")]
    pub(crate) async fn retire_closed_android_core(self: &Arc<Self>) {
        let generation = self.gate.generation();
        if self.core_running()
            || self.core_lifecycle_busy()
            || !self.status.read().is_ok_and(|status| status.running)
            || !self.android_core_closed().await
        {
            return;
        }
        log::info!("Android 主核已由系统侧停掉，收掉旧会话（世代 {generation}）");
        if let Err(error) = self
            .stop_inner(super::lifecycle::StopClaim::Request(Some(generation)))
            .await
        {
            log::warn!("Android 旧会话收尾失败：{error}");
        }
    }

    /// Kotlin 已确认本运行时那一轮核退出。
    #[cfg(target_os = "android")]
    async fn android_core_closed(&self) -> bool {
        let target = self.android_main_token.lock().ok().and_then(|custody| {
            custody
                .as_ref()
                .and_then(|attempt| attempt.exact_target.clone())
        });
        let Some(target) = target else {
            return false;
        };
        super::android_bridge::main_core_exact_status(&target)
            .await
            .is_ok_and(|receipt| receipt.confirms_closed())
    }

    /// Only the typed Kotlin pre-dispatch rejection proves no native owner was
    /// created. Release this exact request's booking so its next allocation can
    /// retry; all unknown/late failures retain custody for safety.
    pub(super) fn abandon_android_global_start_without_birth(
        &self,
        birth: &super::AndroidRequestBirth,
    ) -> Result<(), String> {
        let mut custody = self
            .android_main_token
            .lock()
            .map_err(|_| "Android global custody poisoned after no-birth rejection".to_string())?;
        match custody.as_ref() {
            Some(attempt)
                if attempt.birth.same(birth)
                    && !attempt.start_confirmed
                    && attempt.exact_target.is_none()
                    && !attempt.stop_only
                    && !attempt.historic_unknown
                    && attempt.stop_inflight.is_none() =>
            {
                *custody = None;
                Ok(())
            }
            _ => Err("Android no-birth rejection changed custody; refusing port retry".into()),
        }
    }

    /// An ordinary Start failure cannot prove that no native owner exists, so
    /// this birth stays booked. It becomes Stop-only: a later Stop delivers to
    /// native, and only its certain ACK releases the TS claim and custody.
    pub(super) fn retain_failed_android_start_for_stop(&self, birth: &super::AndroidRequestBirth) {
        if let Ok(mut custody) = self.android_main_token.lock() {
            if let Some(attempt) = custody
                .as_mut()
                .filter(|attempt| attempt.birth.same(birth) && !attempt.start_confirmed)
            {
                attempt.stop_only = true;
            }
        }
    }

    pub(super) fn begin_android_stop_booking(
        &self,
        allow_main: bool,
    ) -> Result<AndroidStopBooking<'_>, String> {
        let mut guard = self
            .android_main_token
            .lock()
            .map_err(|_| "Android global custody poisoned".to_string())?;
        let nonce = Arc::new(());
        match guard.as_mut() {
            Some(attempt)
                if (allow_main || attempt.birth.main_token.is_none())
                    && (attempt.start_confirmed || attempt.stop_only)
                    && attempt.stop_inflight.is_none() =>
            {
                let was_certain = !attempt.historic_unknown;
                attempt.stop_inflight = Some(Arc::clone(&nonce));
                Ok(AndroidStopBooking {
                    custody: &self.android_main_token,
                    birth: attempt.birth.clone(),
                    nonce,
                    was_certain,
                    completed: false,
                    #[cfg(target_os = "android")]
                    runtime_tailscale: attempt
                        .runtime_tailscale
                        .as_ref()
                        .map(|history| history.writers.clone())
                        .unwrap_or_default(),
                })
            }
            Some(_) => Err(
                "Android global cleanup-unknown: a Start or Stop request may still complete".into(),
            ),
            None => {
                // Cold system-started core cleanup is also a global Stop.
                // It must book an independent birth before delivery.
                let birth = super::AndroidRequestBirth {
                    identity: Arc::new(()),
                    main_token: None,
                };
                *guard = Some(super::AndroidGlobalCustody {
                    birth: birth.clone(),
                    exact_target: None,
                    stop_only: true,
                    start_confirmed: false,
                    historic_unknown: false,
                    stop_inflight: Some(Arc::clone(&nonce)),
                    #[cfg(target_os = "android")]
                    runtime_tailscale: None,
                });
                Ok(AndroidStopBooking {
                    custody: &self.android_main_token,
                    birth,
                    nonce,
                    was_certain: true,
                    completed: false,
                    #[cfg(target_os = "android")]
                    runtime_tailscale: Vec::new(),
                })
            }
        }
    }

    /// The caller holds the real TS gate across this entire existing stop leg.
    /// Registry removal is only a local bookkeeping consequence of its ACK.
    pub(super) async fn kill_core_and_release_main(
        &self,
        ts_gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), String> {
        let platform = Platform::current();
        if platform == Platform::Android {
            #[cfg(target_os = "android")]
            if self.android_idle_exit_confirmed()? {
                return Ok(());
            }
            // Stop booking spans the detached request, registry compare-remove,
            // and global custody removal. The latter two share one short
            // Android-custody→registry critical section under the TS gate.
            super::android_bridge::main_start_dispatch_available().map_err(|(msg, _)| msg)?;
            let booking = self.begin_android_stop_booking(true)?;
            // Nothing is left to stop, and a global Stop would take down a system core started since.
            #[cfg(target_os = "android")]
            let closed = self.android_core_closed().await;
            #[cfg(not(target_os = "android"))]
            let closed = false;
            let result = if closed {
                Ok(())
            } else {
                super::android_bridge::stop_core_with_birth(booking.birth()).await
            };
            #[cfg(target_os = "android")]
            let result = match result {
                Ok(()) => tokio::time::timeout(Duration::from_secs(5), async {
                    for writer in &booking.runtime_tailscale {
                        writer.require_closed().await?;
                    }
                    Ok(())
                })
                .await
                .unwrap_or_else(|_| Err("nativeRetirementUnknown".into())),
                error => error,
            };
            return booking.finish_with_gate(result, &self.mesh, ts_gate);
        }
        #[cfg(target_os = "ios")]
        if platform == Platform::Ios {
            let owner = self
                .ios_ready_session
                .read()
                .map_err(|_| "nativeRetirementUnknown")?
                .clone();
            let Some(mut owner) = owner else {
                // An ordinary Stop without the original birth cannot release a TS claim.
                return polaris_ios_services::stop().await.map(|_| ());
            };
            // Only a lost control channel can mean that another session took over.
            if self.runtime_api_closed() {
                if let Ok(session) = polaris_ios_services::status().await {
                    if self.release_replaced_ios_owner(&session, ts_gate)? {
                        return Ok(());
                    }
                }
            }
            if owner.main_token.is_none() && polaris_ios_services::observed_running() == Some(false)
            {
                let session = polaris_ios_services::status().await?;
                if self.clear_exited_ios_owner(&session)? {
                    return Ok(());
                }
            }
            // A successfully consumed original Stop already retired this owner.
            // Keep its exact target/receipt for journal retry; do not re-observe a
            // stopped provider or manufacture a new terminal census.
            if owner.main_token.is_none() && owner.stopped.is_some() {
                return Ok(());
            }
            if let super::IosMainOrigin::LocalStart(start) = &owner.origin {
                if start
                    .no_store_terminal()
                    .is_some_and(|receipt| receipt.belongs_to(start))
                {
                    if let Some(token) = &owner.main_token {
                        if !self
                            .mesh
                            .release_tailscale_main_states_if_token(token, ts_gate)?
                        {
                            return Err("nativeRetirementUnknown".into());
                        }
                    }
                    let mut current = self
                        .ios_ready_session
                        .write()
                        .map_err(|_| "nativeRetirementUnknown")?;
                    let current = current
                        .as_mut()
                        .filter(|current| current.same_origin(&owner))
                        .ok_or("nativeRetirementUnknown")?;
                    current.main_token = None;
                    return Ok(());
                }
            }
            // Keep Stop-only custody across native dispatch failures. It never
            // revives Ready. Fresh census is optional cleanup evidence: native
            // falls back to the bound original owner when observation fails.
            let original_owner = owner.clone();
            let runtime_digests = owner
                .ready
                .as_ref()
                .map(|ready| ready.submitted_runtime_digests())
                .transpose()?
                .unwrap_or_default();
            let hot = !runtime_digests.is_empty();
            let target = match &owner.stop_target {
                Some(target) => Some((**target).clone()),
                None => match (&owner.ready, &owner.origin) {
                    (Some(ready), _) => {
                        Some(polaris_ios_services::prepare_ready_stop(ready).await?)
                    }
                    (None, super::IosMainOrigin::Observed(observed)) => {
                        Some(polaris_ios_services::prepare_observed_stop(observed).await?)
                    }
                    (None, super::IosMainOrigin::LocalStart(_)) => None,
                },
            };
            owner.stop_target = target.map(|target| {
                if let Some(token) = &owner.main_token {
                    let initial_managed_scope = owner
                        .ready
                        .as_ref()
                        .is_some_and(|ready| !hot && ready.matches_managed_cold_stop(&target));
                    if target.cleanup_proof_eligible() && !initial_managed_scope {
                        match self.mesh.bind_tailscale_main_actual_scope(
                            token,
                            ts_gate,
                            target.config_digest(),
                            target.original_instances(),
                            hot || target.reload_parent_nonce().is_some(),
                        ) {
                            Ok(false) => {}
                            Ok(true) => return Arc::new(target.requiring_writer_proof()),
                            Err(_) => return Arc::new(target.without_cleanup_proof()),
                        }
                    }
                }
                Arc::new(target)
            });
            {
                let mut slot = self
                    .ios_ready_session
                    .write()
                    .map_err(|_| "nativeRetirementUnknown")?;
                let current = slot
                    .as_mut()
                    .filter(|current| current.same_origin(&original_owner))
                    .ok_or("nativeRetirementUnknown")?;
                *current = owner.clone();
            }
            let stopped = match owner.stop_target.as_ref() {
                Some(target) => polaris_ios_services::stop_target(target).await?,
                None => match &owner.origin {
                    super::IosMainOrigin::LocalStart(start) => {
                        polaris_ios_services::stop_start(start).await?
                    }
                    _ => return Err("nativeRetirementUnknown".into()),
                },
            };
            let ordinary_observed_stop = matches!(&owner.origin, super::IosMainOrigin::Observed(_))
                && owner.stop_target.as_ref().is_some_and(|target| {
                    stopped.retirement().is_none()
                        && target.confirms_ordinary_stop(stopped.snapshot())
                });
            // Ordinary Stop has been submitted, but uncertainty cannot release
            // the registry claim, store a positive stopped receipt, or advance
            // a deletion journal. Retain the target for a safe same-owner retry.
            if owner
                .stop_target
                .as_ref()
                .is_some_and(|target| !target.cleanup_proof_eligible())
                && !ordinary_observed_stop
                && !(owner.main_token.is_none()
                    && matches!(&owner.origin, super::IosMainOrigin::LocalStart(_))
                    && stopped.snapshot().has_confirmed_stop()
                    && stopped.snapshot().request_id.as_deref() == Some(owner.request_id())
                    && stopped.snapshot().config_digest.as_deref()
                        == Some(owner.config_digest.as_str()))
            {
                return Err("nativeRetirementUnknown".into());
            }
            match &owner.origin {
                super::IosMainOrigin::Observed(_) if ordinary_observed_stop => {}
                super::IosMainOrigin::Observed(_) => {
                    let observed = owner
                        .stop_target
                        .as_ref()
                        .ok_or("nativeRetirementUnknown")?;
                    let receipt = stopped.retirement().ok_or("nativeRetirementUnknown")?;
                    if receipt.start_request_id() != observed.request_id()
                        || receipt.config_digest() != observed.config_digest()
                        || receipt.session_id() != observed.session_id()
                        || receipt.source_extension_generation() != observed.extension_generation()
                    {
                        return Err("nativeRetirementUnknown".into());
                    }
                    let original = native_writer_scopes(observed.original_instances());
                    let parent = observed.reload_parent_nonce();
                    let expected: Vec<_> = if parent.is_none() {
                        let mut anchors = original
                            .iter()
                            .filter(|run| run.digest == owner.config_digest && !run.terminal);
                        let current = anchors.next().ok_or("nativeRetirementUnknown")?;
                        if anchors.next().is_some() {
                            return Err("nativeRetirementUnknown".into());
                        }
                        current
                            .nodes
                            .iter()
                            .map(|node| {
                                (node.tag.clone(), node.directory.clone(), node.file.clone())
                            })
                            .collect()
                    } else {
                        // There is no local registry on a cold host. Native
                        // parent custody plus the full before/after census is
                        // the only authority, including physical children.
                        Vec::new()
                    };
                    verify_writer_census(
                        &original,
                        &native_writer_scopes(receipt.instances()),
                        (&owner.config_digest, parent),
                        &expected,
                        &runtime_digests,
                        false,
                    )?;
                }
                super::IosMainOrigin::LocalStart(start) => {
                    if let Some(token) = &owner.main_token {
                        let expected = self.mesh.tailscale_main_scope_if_token(token, ts_gate)?;
                        if let Some(receipt) = stopped.retirement() {
                            if receipt.start_request_id() != start.request_id()
                                || receipt.config_digest() != owner.config_digest
                            {
                                return Err("nativeRetirementUnknown".into());
                            }
                            let retired = native_writer_scopes(receipt.instances());
                            if let Some(ready) = &owner.stop_target {
                                if receipt.session_id() != ready.session_id()
                                    || receipt.source_extension_generation()
                                        != ready.extension_generation()
                                {
                                    return Err("nativeRetirementUnknown".into());
                                }
                                if let Some(cold) = owner
                                    .ready
                                    .as_ref()
                                    .filter(|cold| !hot && cold.matches_managed_cold_stop(ready))
                                {
                                    cold.verify_managed_cold_retirement(ready, receipt)?;
                                } else {
                                    let originals = ready.original_instances();
                                    let parent = ready.reload_parent_nonce();
                                    let unresolved = hot
                                        && self.mesh.bind_tailscale_main_actual_scope(
                                            token,
                                            ts_gate,
                                            ready.config_digest(),
                                            originals,
                                            true,
                                        )?;
                                    verify_writer_census(
                                        &native_writer_scopes(originals),
                                        &retired,
                                        (&owner.config_digest, parent),
                                        &expected,
                                        &runtime_digests,
                                        unresolved,
                                    )?;
                                }
                            } else {
                                verify_pre_ready_writer_census(
                                    &retired,
                                    &owner.config_digest,
                                    &expected,
                                )?;
                            }
                        } else if !hot
                            || !expected.is_empty()
                            || !owner.stop_target.as_ref().is_some_and(|target| {
                                target.confirms_ordinary_stop(stopped.snapshot())
                            })
                        {
                            // A rejected first edit can leave an empty local
                            // claim. Only the exact no-writer Stop releases it.
                            return Err("nativeRetirementUnknown".into());
                        }
                        if !self
                            .mesh
                            .release_tailscale_main_states_if_token(token, ts_gate)?
                        {
                            return Err("nativeRetirementUnknown".into());
                        }
                    }
                }
            }
            let mut current = self
                .ios_ready_session
                .write()
                .map_err(|_| "nativeRetirementUnknown")?;
            let current = current
                .as_mut()
                .filter(|current| current.same_origin(&owner))
                .ok_or("nativeRetirementUnknown")?;
            current.main_token = None;
            current.stopped = Some(Arc::new(stopped));
            return Ok(());
        }
        if self.core_via_helper.load(Ordering::SeqCst) {
            return self
                .kill_core_via_helper_with_main(
                    Arc::clone(&self.helper) as Arc<dyn HelperStopOps>,
                    Some(ts_gate),
                )
                .await
                .map(|_| ());
        }
        self.kill_direct_core_with_io(Some(ts_gate), &NativeStopIo)
            .await
    }

    /// The birth token retained by backend custody; a connected apply
    /// reserves Tailscale nodes under it. Empty slots grant no authority.
    #[cfg(any(not(any(target_os = "ios", target_os = "android")), test))]
    pub(super) fn main_token_for_stop(
        &self,
    ) -> Result<Option<crate::runtime::tailscale_login_core::MainBirthToken>, String> {
        if cfg!(target_os = "android") {
            return self
                .android_main_token
                .lock()
                .map(|custody| {
                    custody.as_ref().and_then(|attempt| {
                        (attempt.start_confirmed
                            && !attempt.historic_unknown
                            && attempt.stop_inflight.is_none())
                        .then(|| attempt.birth.main_token.clone())
                        .flatten()
                    })
                })
                .map_err(|_| "Android global custody poisoned".into());
        }
        self.child
            .lock()
            .map(|child| child.main_token_for_stop(self.core_via_helper.load(Ordering::SeqCst)))
            .map_err(|_| "direct Child token custody poisoned".into())
    }

    /// Register every helper start/stop/cleanup before its blocking IPC is
    /// queued. Child is the serialization point for the direct-stop bridge.
    pub(crate) fn register_helper_backend(&self) -> Result<(), String> {
        self.helper.register_core_mutation()
    }

    #[cfg(test)]
    pub(super) fn register_helper_start_backend(&self) -> Result<HelperStartToken, String> {
        self.register_helper_start_backend_with_main(None)
    }

    #[cfg(test)]
    pub(super) fn register_helper_start_backend_with_main(
        &self,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    ) -> Result<HelperStartToken, String> {
        let token =
            self.register_helper_start_backend_in_generation(main_token, self.gate.generation())?;
        self.child
            .lock()
            .unwrap()
            .mark_helper_start_worker_returned_for_test(&token);
        Ok(token)
    }

    pub(super) fn register_helper_start_backend_in_generation(
        &self,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
        generation: u64,
    ) -> Result<HelperStartToken, String> {
        self.register_helper_backend()?;
        let mut child = self
            .child
            .lock()
            .map_err(|_| "child lock poisoned".to_string())?;
        let token = child
            .begin_bound_helper_start(
                main_token,
                Arc::downgrade(&self.child),
                Arc::downgrade(&self.pid),
                generation,
            )
            .map_err(|error| format!("helper IPC rejected by direct Child custody: {error:?}"))?;
        self.core_via_helper.store(true, Ordering::SeqCst);
        Ok(token)
    }

    /// 杀核：SIGTERM → 宽限 → owned Child SIGKILL，并确认 native wait。
    ///
    /// Empty = no-op；普通 Stopping 可重试；exact worker 的 Stopping 保持独占。
    /// native wait 错误或取消保留 Child/记账，调用方不得继续清运行态或起第二个核。
    pub(super) async fn kill_core(&self) -> Result<(), String> {
        // Android：核在**本进程内**（libbox），没有 child 可杀、没有 pid 可发信号 —— 停核 = 请
        // `VpnService` 拆隧道。与 `kill_core_via_helper` 同构：**要确定回执**，停不掉就返 Err，
        // 调用方不得据此继续清运行态或起第二个核（tun fd 由 `VpnService.prepare()` 仲裁，
        // 同一时刻只授权一个应用，前一条没拆干净就起第二个必然打架）。
        let platform = Platform::current();
        if platform == Platform::Android {
            // Stale/system-core cleanup has no TS claim to retire, but its
            // global Stop still needs a nonce and sticky detached-task fence.
            super::android_bridge::main_start_dispatch_available().map_err(|(msg, _)| msg)?;
            let booking = self.begin_android_stop_booking(false)?;
            let result = super::android_bridge::stop_core_with_birth(booking.birth()).await;
            return booking.finish_without_main(result);
        }
        #[cfg(target_os = "ios")]
        if platform == Platform::Ios {
            return polaris_ios_services::stop().await.map(|_| ());
        }
        // C6-5：经 helper 起的核 → 经 helper stop（对称）。daemon 摘其受管 child → SIGTERM→宽限→SIGKILL
        // 收割（app 无本地 child 句柄）。阻塞 IPC 挪出 async worker。
        if self.core_via_helper.load(Ordering::SeqCst) {
            return self
                .kill_core_via_helper(Arc::clone(&self.helper) as Arc<dyn HelperStopOps>)
                .await
                .map(|_| ());
        }
        self.kill_direct_core_with_io(None, &NativeStopIo).await
    }

    /// Normal direct Stop uses the same native Child custody on every retry.
    /// No PID liveness result or signal acknowledgement can retire this run.
    pub(super) async fn kill_direct_core_with_io(
        &self,
        ts_gate: Option<&tokio::sync::MutexGuard<'_, ()>>,
        io: &dyn DirectStopIo,
    ) -> Result<(), String> {
        let booked = self
            .child
            .lock()
            .map_err(|_| "direct Child custody poisoned before Stop".to_owned())?
            .begin_native_stop()?;
        let Some((identity, nonce)) = booked else {
            return Ok(());
        };
        let booking = NativeStopBooking {
            slot: Arc::clone(&self.child),
            identity,
            nonce,
        };
        // Every possible signal stays inside this future; cancellation leaves
        // no detached PID escalation that could later hit a replacement run.
        let _stop_lease = self.config.retain_active_legacy_start_lease();
        let initial = poll_fn(|cx| Poll::Ready(booking.poll_wait(cx, io))).await;
        let exit = match initial {
            Poll::Ready(result) => result?,
            Poll::Pending => {
                booking.signal(|child| io.terminate(child))?;
                match tokio::time::timeout(STOP_GRACE, poll_fn(|cx| booking.poll_wait(cx, io)))
                    .await
                {
                    Ok(result) => result?,
                    Err(_) => {
                        booking.signal(|child| io.start_kill(child))?;
                        tokio::time::timeout(STOP_GRACE, poll_fn(|cx| booking.poll_wait(cx, io)))
                            .await
                            .map_err(|_| {
                                "direct Child native wait timed out; Stop custody retained"
                                    .to_owned()
                            })??
                    }
                }
            }
        };
        // No await follows native exit: TS→Child→pid→registry is the normal
        // main-Stop order. Slot identity/nonce is checked before clearing pid.
        // A registry error keeps the reaped Child and claim for a later retry.
        {
            let mut slot = self
                .child
                .lock()
                .map_err(|_| "direct Child custody poisoned after native wait".to_owned())?;
            let mut pid = self
                .pid
                .lock()
                .map_err(|_| "direct pid bookkeeping poisoned after native wait".to_owned())?;
            slot.retire_native_stop(&booking.identity, &booking.nonce, |token| {
                let gate = ts_gate.ok_or_else(|| {
                    "direct Child exited; main claim release requires TS gate".to_owned()
                })?;
                if !self
                    .mesh
                    .release_tailscale_main_states_if_token(token, gate)?
                {
                    return Err("direct Child main claim no longer matches its birth".into());
                }
                Ok(())
            })?;
            *pid = None;
        }
        // Metadata reclamation is outside Child/pid/registry custody and cannot undo retire.
        self.prune_normal_producers();
        log::info!("停核完成：owned Child 已退出并收割（exit={exit}）");
        Ok(())
    }

    /// [`kill_core`](Self::kill_core) 的 helper 分支：**带身份**请 daemon 停它自己的受管 child。
    ///
    /// `ops` 参数化（生产传 [`HelperRuntime`](crate::runtime::helper::HelperRuntime)）是为了让本腿可注入替身 —— 否则「请求带没带身份 pid」
    /// 「IPC 期间被接管时记账动没动」两条都只能靠读代码推理，没法变成有牙的门。
    ///
    /// **身份先于 await 取定**（根因）：`stop_inner` 的换代守卫只能在 `kill_core` **返回之后**让位，
    /// 够不着这条 IPC 内部 —— 而经 helper 停核是同步阻塞往返（socket 已删 / daemon 无响应时可以挂
    /// 很久），期间用户完全可能重装 helper 并起了新核。不带身份下发，daemon 就按「停我当前受管的
    /// 那个」执行 = 杀掉用户刚连上的新核（现象：刚连上就被静默断开，且酷似核自己崩了）。
    pub(super) async fn kill_core_via_helper(
        &self,
        ops: Arc<dyn HelperStopOps>,
    ) -> Result<HelperStartToken, String> {
        self.kill_core_via_helper_with_main(ops, None).await
    }

    pub(super) async fn kill_core_via_helper_with_main(
        &self,
        ops: Arc<dyn HelperStopOps>,
        ts_gate: Option<&tokio::sync::MutexGuard<'_, ()>>,
    ) -> Result<HelperStartToken, String> {
        self.register_helper_backend()?;
        {
            let child = self
                .child
                .lock()
                .map_err(|_| "child lock poisoned".to_owned())?;
            let pid = self
                .pid
                .lock()
                .map_err(|_| "pid lock poisoned".to_owned())?;
            if let Some(attempt) = child.locally_closed_helper_attempt(
                &self.child,
                &self.pid,
                *pid,
                self.gate.generation(),
            ) {
                // Local, same-runtime idempotence only. No new IPC or claim release,
                // and no change to the historical helper/direct admission fence.
                return Ok(attempt);
            }
        }
        let (attempt, intended, nonce) = self
            .child
            .lock()
            .map_err(|_| "child lock poisoned".to_string())?
            .begin_helper_stop()
            .ok_or_else(|| {
                "helper cleanup-unknown: no confirmed idle Start attempt; refusing Stop(None) or concurrent Stop".to_string()
            })?;
        let permit =
            HelperStopPermit::new(Arc::clone(&self.child), attempt.clone(), intended, nonce);
        let intended_pid = intended.pid();
        // 阻塞 IPC 挪出 async worker。
        // An updater/restart may be cancelled while this blocking stop still
        // runs. Retain its existing legacy lease in the closure; a normal Stop
        // owns no such lease and must remain available in managed mode.
        let blocking_lease = self.config.retain_active_legacy_start_lease();
        let (result, permit) = match tokio::task::spawn_blocking(move || {
            let _blocking_lease = blocking_lease;
            (ops.stop_managed_core(intended), permit)
        })
        .await
        {
            Ok(pair) => pair,
            Err(e) => {
                let error = format!("helper 停核任务 join 失败：{e}");
                log::error!("{error}");
                return Err(error);
            }
        };
        // The permit remains booked while the ACK is checked and consumed.
        let outcome = match result {
            Ok(()) => self
                .clear_helper_core_bookkeeping_with_main(&permit, |token| {
                    let gate = ts_gate.ok_or_else(|| {
                        "helper cleanup-unknown: native exit needs TS gate to release main claim"
                            .to_owned()
                    })?;
                    if !self
                        .mesh
                        .release_tailscale_main_states_if_token(token, gate)?
                    {
                        return Err("helper cleanup-unknown: main claim birth changed".into());
                    }
                    Ok(())
                })
                .and_then(|cleared| {
                    if cleared {
                        log::info!("经 helper 本地 birth 停核完成（pid={intended_pid}）");
                        Ok(attempt.clone())
                    } else {
                        Err("helper cleanup-unconfirmed: Stop receipt but attempt changed".into())
                    }
                }),
            Err(error) => {
                log::warn!("经 helper 停核未完成：{error}");
                Err(error)
            }
        };
        drop(permit);
        outcome
    }

    /// helper 停核腿的记账收口：**只清自己那笔**（[`kill_core`](Self::kill_core) 的 helper 分支专用）。
    ///
    /// `intended` = 本腿进 IPC 前拿到的受管 pid。IPC 往返期间 `self.pid` 可能已被**新会话**写成另一个
    /// pid（这正是身份判据要防的那条时序）。此时把它清成 `None` 的后果不是「多清一次」而是让新核**失联**：
    /// `status()` 的 helper 腿据 `self.pid` 探活、诊断据它报 pid、`cleanup_stale_cores` 的「受管 pid 排除表」
    /// 也据它——排除表里少了新核，下一次起核的孤儿清扫就会把它当孤儿杀掉（换个地方杀错进程）。
    ///
    /// 本方法只接受 helper exact birth native-reap 回执；legacy ACK 不是退出事实。
    /// 必须仍持有
    /// 同一 Child 的唯一 Stop permit，且 attempt、pid、nonce 全相同才清账。
    /// 通信失败、取消或任何身份变动均保留 helper route。
    pub(super) fn clear_helper_core_bookkeeping_with_main(
        &self,
        permit: &HelperStopPermit,
        release_main: impl FnOnce(
            &crate::runtime::tailscale_login_core::MainBirthToken,
        ) -> Result<(), String>,
    ) -> Result<bool, String> {
        if matches!(permit.target(), HelperStopTarget::Legacy(_)) {
            return Err(
                "helper cleanup-unknown: legacy Stop ACK lacks same-birth native exit proof; custody retained"
                    .into(),
            );
        }
        if !Arc::ptr_eq(&permit.child, &self.child) {
            return Ok(false);
        }
        let Ok(mut child) = self.child.lock() else {
            log::error!("child lock poisoned：跳过 helper 停核记账收口");
            return Ok(false);
        };
        let Ok(mut g) = self.pid.lock() else {
            log::error!("pid lock poisoned：跳过 helper 停核记账收口");
            return Ok(false);
        };
        let current = *g;
        if !child.helper_pid_bookkeeping_matches(permit.attempt(), permit.target(), current)
            || !child.helper_stop_matches(permit.attempt(), permit.target(), permit.nonce())
            || !child.helper_attempt_scope_matches(permit.attempt(), &self.child, &self.pid)
        {
            log::warn!(
                "helper 停核腿收口时发现受管 attempt/birth 记账已换人（{:?}→{current:?}）→ \
                 整段记账属新会话，不动它（清它等于让新核在 status/诊断/孤儿清扫排除表里集体失联）",
                permit.target()
            );
            return Ok(false);
        }
        let Some(terminal) =
            child.prepare_helper_terminal(permit.attempt(), permit.target(), permit.nonce())
        else {
            return Ok(false);
        };
        if let Some((_, Some(token))) = child.helper_main_claim_for_stop() {
            release_main(&token)?;
        }
        // Same locked attempt/nonce was checked above. No await or fallible
        // operation follows successful registry compare-remove.
        child.commit_helper_terminal(terminal);
        *g = None;
        // The exact ACK proves that this runtime's only helper attempt was natively reaped,
        // so the slot may host a direct core again; unconfirmed stops never reach here and
        // keep the helper route. It does not prove that helper-owned side effects or births
        // outside this runtime are absent, so it is still no managed/no-owner proof.
        self.core_via_helper.store(false, Ordering::SeqCst);
        Ok(true)
    }

    /// **起核前**的 stale-core 清扫：杀掉遗留的**本 app** 孤儿核。跑在**每一次** `start()` 上
    /// （不是只在 app 启动期一次；孤儿也来自本会话中途失败的起核，见 `stale_sweep_disabled` 字段文档）。
    ///
    /// **安全第一性**：只杀命令行形如 `<…/核文件名> run -c <本 app 配置目录>/<x>.json`、且属主是
    /// 本用户或 root / SYSTEM 的进程（core-supervisor [`stale_cores`]，判据与理由见
    /// `polaris_core_supervisor::stale_core` 模块文档），并排除
    /// [`sweep_exclusions`](Self::sweep_exclusions) 给出的「不是孤儿」的那些 pid
    /// （当前受管主核 + 在飞测速临时核 + 在飞 Tailscale 登录核）。**绝不 `pkill sing-box`**——用户
    /// 机器上可能装有无关的 sing-box。形状相同但属主是别人的进程不是本 app 的：只留一行日志，
    /// 不结束、不升级、不阻断起核（[`sweep_scanned_cores`](Self::sweep_scanned_cores)）。
    ///
    /// 判据**不看核二进制住在哪**：安装位置跨会话不稳定（AppImage 挂载点、macOS 转移运行时、
    /// 升级换目录），而配置目录稳定。于是上一会话在另一个路径上留下的孤儿、上一版模型留在用户
    /// 目录里的孤儿、提权助手起的那一份，都认得出来。扫描返空的平台（移动端）→ 无事可做。
    ///
    /// Windows 上主程序直起的核另有作业对象兜着（主程序一消失内核就结束它们，见
    /// `polaris_core_supervisor::job_object`），本清扫收的是那之外的：起核与纳入作业之间的窗口、
    /// 没能纳入作业的那几次，以及读得到命令行的提权助手遗留核。
    /// True skips the deletion journal when iOS admits Start without a Stop receipt.
    pub(super) async fn cleanup_stale_cores(
        &self,
        _ts_gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<bool, StartError> {
        // 实跑计数：置于所有早退腿之前 —— 计的是「清扫这条腿被走到几次」，而非「杀掉几个孤儿」。
        self.stale_sweep_runs.fetch_add(1, Ordering::SeqCst);
        // ── Android 腿：孤儿的形态是「系统拉起的核」，不是进程（见 [`Self::stop_system_started_core`]）──
        if cfg!(target_os = "android") {
            return self.stop_system_started_core().await.map(|()| false);
        }
        if cfg!(target_os = "ios") {
            #[cfg(target_os = "ios")]
            {
                let session = polaris_ios_services::status()
                    .await
                    .map_err(|error| StartError::coded(error, super::code::STARTUP_FAILED))?;
                if session.confirms_removed_profile_run_end() {
                    self.release_removed_ios_owner(&session, _ts_gate)?;
                    // A successor can start; this evidence does not retire files.
                    return Ok(true);
                }
                let error_code = if session.active {
                    super::code::IOS_SESSION_ACTIVE
                } else {
                    super::code::IOS_PREVIOUS_OPERATION_UNCONFIRMED
                };
                if session.permits_start_after_provider_exit() {
                    if session.permits_start_after_failed_stop() {
                        let mut slot = self.ios_ready_session.write().map_err(|_| {
                            StartError::coded("iOS main custody poisoned", code::STARTUP_FAILED)
                        })?;
                        if slot
                            .as_ref()
                            .is_some_and(|owner| owner.can_yield_to_failed_stop_successor(&session))
                        {
                            // Start-only handoff of a read-only observation, never Stop success.
                            *slot = None;
                        }
                    }
                    self.require_ios_successor_custody()?;
                    polaris_ios_services::fence_unpublished_recovery(&session)
                        .await
                        .map_err(|error| StartError::coded(error, code::STARTUP_FAILED))?;
                    return Ok(true);
                }
                session
                    .require_idle()
                    .map_err(|error| StartError::coded(error, error_code))?;
                self.clear_exited_ios_owner(&session)
                    .map_err(|error| StartError::coded(error, super::code::STARTUP_FAILED))?;
                return Ok(false);
            }
        }
        let candidates = scan_running_cores();
        // 排除表（受管主核 + 两种在飞瞬态核）**必须读在扫描之后**，顺序契约见 `sweep_exclusions`。
        let exclude = self.sweep_exclusions();
        self.sweep_scanned_cores(candidates, &exclude, &NativeStaleCoreIo)
            .await?;
        #[cfg(target_os = "linux")]
        if crate::runtime::mesh::legacy_linux_exit_may_remain(&self.runtime_config_path())
            && !crate::runtime::mesh::verify_linux_exit_route_absent().await
        {
            return Err(StartError::coded(
                "Previous Core stopped; legacy Tailscale routes remain unconfirmed",
                code::STARTUP_FAILED,
            ));
        }
        Ok(false)
    }

    /// [`cleanup_stale_cores`](Self::cleanup_stale_cores) 扫描之后的全部动作：按形状与属主选出清扫
    /// 对象 → 结束 → 复核 → 杀不动的升级到提权清扫。
    ///
    /// 扫描结果与对进程动手的两个原语（[`StaleCoreIo`]）都由调用方给，所以整条判定链 ——
    /// 包括「别的用户的同形进程不阻断起核」—— 可以用构造的候选验，不起进程、不发信号。
    /// 返回成功只表示已确认属主的清扫对象已处理；归属未知者单列留痕，不是全局无孤儿证明。
    pub(super) async fn sweep_scanned_cores(
        &self,
        candidates: Vec<CoreProcess>,
        exclude: &[u32],
        io: &dyn StaleCoreIo,
    ) -> Result<(), StartError> {
        let config_dir = self.config.dir();
        let core_filename = crate::runtime::core_paths::core_filename();
        // 命令行读不准的内核进程判不了归属：不清它，但必须留痕，否则「清扫失效」与「没有孤儿」
        // 在日志里长得一样。
        let unreadable = polaris_core_supervisor::unreadable_core_rows(&candidates, core_filename);
        if unreadable > 0 {
            log::warn!(
                "stale 清扫：有 {unreadable} 个内核进程的命令行含无法还原的字节（非 UTF-8 或被 \
                 进程表转义），无法判定是否属于本应用，未清理；若随后起核报端口或 TUN 被占用，\
                 多半是它们"
            );
        }
        let StaleCores {
            sweep: victims,
            foreign,
            unknown,
        } = stale_cores(&candidates, core_filename, config_dir, exclude);
        // 其余候选到此用完。Windows 上每个候选都留着一把进程句柄，不带着它们过下面的等待。
        drop(candidates);
        if !foreign.is_empty() {
            log::warn!(
                "stale 清扫：{} 个进程的命令行与本应用的内核同形（运行着 {} 下的配置），但属主不是\
                 当前用户也不是 root / SYSTEM：{foreign:?}。它们不是本应用起的，\
                 未清理，起核继续",
                foreign.len(),
                config_dir.display()
            );
        }
        if !unknown.is_empty() {
            log::warn!(
                "stale 清扫：{} 个同形进程的属主无法确认：{unknown:?}。未清理，归属仍未决，\
                 不将它们记为其他用户或已清扫；保留既有起核行为",
                unknown.len()
            );
        }
        if victims.is_empty() {
            return Ok(());
        }
        let unresolved: Vec<u32> = victims
            .iter()
            .filter(|process| !io.has_identity(process))
            .map(|process| process.pid)
            .collect();
        if !unresolved.is_empty() {
            // No signal and no escalation to a broader helper sweep without exact custody.
            let message = format!("无法确认遗留内核进程的身份（PID {unresolved:?}），未发送终止信号。请关闭相关程序或重启系统后重试。");
            self.set_error(&message, code::STARTUP_FAILED);
            return Err(StartError::coded(message, code::STARTUP_FAILED));
        }
        let pids = |cores: &[CoreProcess]| cores.iter().map(|core| core.pid).collect::<Vec<_>>();
        let victim_pids = pids(&victims);
        log::warn!(
            "发现 {} 个上次遗留的孤儿核（运行着 {} 下的配置），清理：{victim_pids:?}",
            victims.len(),
            config_dir.display()
        );
        // SIGTERM → 宽限 → SIGKILL 存活者（对齐 上游 killOrphanedProcessesLinux）。
        for victim in &victims {
            io.end(victim, Signal::Sigterm);
        }
        tokio::time::sleep(STALE_KILL_GRACE).await;
        for victim in &victims {
            if io.alive(victim) {
                log::warn!("孤儿核 pid={} 宽限期未退 → SIGKILL", victim.pid);
                io.end(victim, Signal::Sigkill);
            }
        }
        // **T3 二次确认**：SIGKILL 后仍存活 = 用户态根本杀不动（结束 root / SYSTEM 的进程被系统
        // 拒绝，而结束原语不回报成败）。故只能靠再探一次活来判定。
        tokio::time::sleep(STALE_KILL_GRACE).await;
        let survivors: Vec<CoreProcess> = victims.into_iter().filter(|v| io.alive(v)).collect();
        if survivors.is_empty() {
            log::info!("孤儿核清理完成：{victim_pids:?}");
            return Ok(());
        }
        #[cfg(unix)]
        {
            // Generic helper Cleanup is a broad process sweep and cannot carry pidfd
            // authority. Keep unresolved custody rather than widening the target set.
            let message = format!(
                "遗留内核进程仍未退出（PID {:?}），已停止清理。请关闭相关程序或重启系统后重试。",
                pids(&survivors)
            );
            self.set_error(&message, code::ROOT_ORPHAN_BLOCKED);
            Err(StartError::coded(message, code::ROOT_ORPHAN_BLOCKED))
        }
        #[cfg(not(unix))]
        self.escalate_root_orphans(&survivors, io).await
    }

    #[cfg(target_os = "ios")]
    fn require_ios_successor_custody(&self) -> Result<(), StartError> {
        let slot = self
            .ios_ready_session
            .read()
            .map_err(|_| StartError::coded("iOS main custody poisoned", code::STARTUP_FAILED))?;
        if slot.as_ref().is_some_and(|owner| !owner.allows_successor()) {
            return Err(StartError::coded(
                "nativeRetirementUnknown",
                code::IOS_RETIREMENT_UNKNOWN,
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "ios")]
    pub(super) async fn prepare_ios_legacy_recovery(
        &self,
        ts_gate: &tokio::sync::MutexGuard<'_, ()>,
        generation: u64,
    ) -> Result<Option<String>, StartError> {
        use polaris_ios_services::LegacyRecoveryPreparation;
        let unavailable =
            |error| StartError::coded(error, super::code::IOS_LEGACY_RECOVERY_UNAVAILABLE);
        let custody_unknown = || {
            StartError::coded(
                "nativeRetirementUnknown",
                super::code::IOS_RETIREMENT_UNKNOWN,
            )
        };
        let session = polaris_ios_services::status().await.map_err(unavailable)?;
        if self.gate.generation() != generation {
            return Err(StartError::from("superseded".to_owned()));
        }
        let pending = self
            .ios_ready_session
            .read()
            .map_err(|_| custody_unknown())?
            .as_ref()
            .filter(|owner| !owner.allows_successor())
            .cloned();
        if session.permits_start_after_provider_exit() || session.require_idle().is_ok() {
            return Ok(None);
        }
        if pending.as_ref().is_some_and(|owner| {
            !matches!(&owner.origin, super::IosMainOrigin::LocalStart(_))
                || owner.ready.is_some()
                || owner.stop_target.is_some()
                || owner.stopped.is_some()
                || Some(owner.request_id()) != session.request_id.as_deref()
        }) {
            return Err(custody_unknown());
        }
        let preparation = polaris_ios_services::prepare_legacy_recovery(
            &session,
            pending.as_ref().map(|owner| owner.request_id()),
        )
        .await;
        if self.gate.generation() != generation {
            return Err(StartError::from("superseded".to_owned()));
        }
        match preparation {
            Ok(LegacyRecoveryPreparation::Ready {
                report_digest,
                fenced_request_id,
            }) => {
                if let Some(previous) = pending {
                    let mut slot = self
                        .ios_ready_session
                        .write()
                        .map_err(|_| custody_unknown())?;
                    let current = slot
                        .as_ref()
                        .filter(|current| {
                            current.same_origin(&previous)
                                && current.ready.is_none()
                                && current.stop_target.is_none()
                                && current.stopped.is_none()
                                && Some(current.request_id()) == fenced_request_id.as_deref()
                        })
                        .ok_or_else(custody_unknown)?;
                    if let Some(token) = &current.main_token {
                        if !self
                            .mesh
                            .release_tailscale_main_states_if_token(token, ts_gate)
                            .map_err(StartError::from)?
                        {
                            return Err(custody_unknown());
                        }
                    }
                    *slot = None;
                }
                self.require_ios_successor_custody()?;
                Ok(Some(report_digest))
            }
            Ok(LegacyRecoveryPreparation::Armed) => Err(StartError::coded(
                "Legacy VPN recovery was registered on this iPhone.",
                super::code::IOS_LEGACY_RECOVERY_ARMED,
            )),
            Ok(LegacyRecoveryPreparation::ExitUnproven) => Err(StartError::coded(
                "Exit of the earlier VPN extension remains unproven.",
                super::code::IOS_LEGACY_RECOVERY_EXIT_UNPROVEN,
            )),
            Err(error) => Err(unavailable(error)),
        }
    }

    #[cfg(target_os = "ios")]
    fn release_removed_ios_owner(
        &self,
        session: &polaris_ios_services::TunnelStatus,
        ts_gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<(), StartError> {
        let unknown = || StartError::coded("nativeRetirementUnknown", code::IOS_RETIREMENT_UNKNOWN);
        let mut slot = self.ios_ready_session.write().map_err(|_| unknown())?;
        let Some(owner) = slot.as_ref().filter(|owner| !owner.allows_successor()) else {
            return Ok(());
        };
        if session.request_id.as_deref() != Some(owner.request_id())
            || session.config_digest.as_deref() != Some(owner.config_digest.as_str())
        {
            return Err(unknown());
        }
        if let Some(token) = &owner.main_token {
            if !self
                .mesh
                .release_tailscale_main_states_if_token(token, ts_gate)
                .map_err(StartError::from)?
            {
                return Err(unknown());
            }
        }
        *slot = None;
        Ok(())
    }

    /// Drop a retired owner without addressing the session that replaced it.
    #[cfg(target_os = "ios")]
    fn release_replaced_ios_owner(
        &self,
        session: &polaris_ios_services::TunnelStatus,
        ts_gate: &tokio::sync::MutexGuard<'_, ()>,
    ) -> Result<bool, String> {
        let mut slot = self
            .ios_ready_session
            .write()
            .map_err(|_| "nativeRetirementUnknown")?;
        let Some(owner) = slot.as_ref().filter(|owner| owner.is_replaced_by(session)) else {
            return Ok(false);
        };
        if let Some(token) = &owner.main_token {
            if !self
                .mesh
                .release_tailscale_main_states_if_token(token, ts_gate)?
            {
                return Err("nativeRetirementUnknown".into());
            }
        }
        *slot = None;
        Ok(true)
    }

    /// A start outside the App (Settings or a system control) can replace the
    /// session this App owns. Retire the local view; the caller then adopts the
    /// new session exactly like a cold host.
    #[cfg(target_os = "ios")]
    pub(crate) async fn retire_replaced_ios_session(self: &Arc<Self>) {
        // A failed Stop advances the generation but keeps the old baseline.
        let generation = self.gate.generation();
        if !self.runtime_api_closed() || self.gate.is_busy() || !self.core_running() {
            return;
        }
        let Ok(session) = polaris_ios_services::status().await else {
            return;
        };
        let replaced = self.ios_ready_session.read().is_ok_and(|slot| {
            slot.as_ref()
                .is_some_and(|owner| owner.is_replaced_by(&session))
        });
        if replaced {
            log::info!("iOS VPN 会话已由系统侧重新连接，改为旁观（世代 {generation}）");
            if let Err(error) = self
                .stop_inner(super::lifecycle::StopClaim::Request(Some(generation)))
                .await
            {
                log::warn!("iOS 旧会话收尾失败：{error}");
            }
        }
    }

    #[cfg(target_os = "ios")]
    fn clear_exited_ios_owner(
        &self,
        session: &polaris_ios_services::TunnelStatus,
    ) -> Result<bool, String> {
        let mut slot = self
            .ios_ready_session
            .write()
            .map_err(|_| "nativeRetirementUnknown")?;
        let matches = slot.as_ref().is_some_and(|owner| {
            if owner.main_token.is_some() {
                return false;
            }
            if session.provider_exited_without_stores {
                return session.request_id.as_deref() == Some(owner.request_id())
                    && session.config_digest.as_deref() == Some(owner.config_digest.as_str());
            }
            matches!(&owner.origin, super::IosMainOrigin::Observed(observed)
                if owner.stopped.is_none()
                    && observed.confirms_ordinary_stop(session)
                    && owner.stop_target.as_ref().is_none_or(|target| target.confirms_ordinary_stop(session)))
        });
        if matches {
            // This admits a successor without granting directory cleanup authority.
            *slot = None;
        }
        Ok(matches)
    }

    #[cfg(target_os = "ios")]
    pub(crate) async fn remove_ios_vpn_profile(
        &self,
        expected_generation: Option<u64>,
    ) -> Result<(), String> {
        let generation = self.gate.generation();
        let _tailscale_gate = self.mesh.tailscale_state_gate().await;
        let status = self.status();
        if expected_generation.is_some_and(|expected| expected != generation)
            || status.main_generation != generation
            || status.running
            || status.starting
            || self.core_lifecycle_busy()
        {
            return Err("A VPN operation is already in progress".into());
        }
        if self
            .ios_ready_session
            .read()
            .map_err(|_| "nativeRetirementUnknown")?
            .as_ref()
            .is_some_and(|owner| !owner.allows_successor())
        {
            return Err("The previous VPN session still has unresolved cleanup".into());
        }
        polaris_ios_services::remove_disconnected_profile().await?;
        // The profile readback only settles its UI warning. Keep native
        // lifecycle evidence and original-session custody for their own paths.
        let _publication = self.gate.lock_generation_publication();
        if self.gate.generation() == generation
            && status.error_code.as_deref() == Some(code::IOS_PREVIOUS_OPERATION_UNCONFIRMED)
        {
            self.clear_nonfatal_error_if(code::IOS_PREVIOUS_OPERATION_UNCONFIRMED);
        }
        Ok(())
    }

    /// A config writer or a new provider may also make the old read unavailable.
    /// Only an explicit Closing for the same observed exit can retain its label.
    #[cfg(target_os = "ios")]
    pub(crate) fn ios_observation_closing(&self, epoch: &str) -> bool {
        self.ios_ready_session.read().is_ok_and(|slot| {
            slot.as_ref()
                .and_then(|owner| owner.closing_epoch.as_deref())
                == Some(epoch)
        })
    }

    /// Project the actual iOS system tunnel separately from host Ready.
    #[cfg(target_os = "ios")]
    pub(crate) async fn ios_system_vpn_phase(
        &self,
    ) -> Option<(u64, Result<IosSystemVpnPhase, StartError>)> {
        let generation = self.gate.generation();
        if self.core_running() || self.core_lifecycle_busy() {
            return None;
        }
        let measurement = self
            .ios_ready_session
            .read()
            .ok()
            .and_then(|slot| slot.as_ref()?.measurement.clone());
        let phase = match polaris_ios_services::status().await {
            Ok(session) if session.is_closing() => Some(Ok(IosSystemVpnPhase::Closing)),
            Ok(session)
                if session.status == 1
                    && !session.active
                    && session.stop_cleanup_failed
                    && !(session.permits_start_after_failed_stop()
                        && self.ios_ready_session.read().is_ok_and(|slot| {
                            slot.as_ref().is_none_or(|owner| {
                                owner.allows_successor()
                                    || owner.can_yield_to_failed_stop_successor(&session)
                            })
                        })) =>
            {
                Some(Err(StartError::coded(
                    "The VPN is disconnected, but the extension reported a cleanup failure.",
                    code::IOS_STOP_CLEANUP_FAILED,
                )))
            }
            Ok(session) if !session.active => None,
            Ok(session) => Some(match session.status {
                2 | 4 => Ok(IosSystemVpnPhase::Starting),
                3 => self
                    .confirm_observed_ios_session(generation, &session)
                    .await
                    .map(|()| IosSystemVpnPhase::Ready),
                _ => Err(StartError::coded(
                    "iOS reported an unknown phase for the active Polaris VPN session.",
                    code::IOS_SESSION_ACTIVE,
                )),
            }),
            Err(_) => Some(Err(StartError::coded(
                "Unable to read the iOS VPN status. Reopen Polaris to check the connection.",
                code::STARTUP_FAILED,
            ))),
        };
        self.with_idle_core_generation(generation, || {
            if let Some(measurement) =
                measurement.filter(|_| !matches!(&phase, Some(Ok(IosSystemVpnPhase::Ready))))
            {
                if let Ok(mut slot) = self.ios_ready_session.write() {
                    if let Some(owner) = slot
                        .as_mut()
                        .filter(|owner| owner.has_measurement(&measurement))
                    {
                        owner.closing_epoch =
                            matches!(&phase, Some(Ok(IosSystemVpnPhase::Closing)))
                                .then(|| measurement.epoch().to_owned());
                        owner.measurement = None;
                    }
                }
            }
            phase.map(|phase| (generation, phase))
        })
        .flatten()
    }

    /// A nonce-bound live receipt grants an exact Stop target, with no local Start proof.
    #[cfg(target_os = "ios")]
    async fn confirm_observed_ios_session(
        &self,
        generation: u64,
        session: &polaris_ios_services::TunnelStatus,
    ) -> Result<(), StartError> {
        let unknown = || {
            StartError::coded(
                "Unable to confirm the identity of the active Polaris VPN session.",
                code::IOS_SESSION_ACTIVE,
            )
        };
        session.require_ready().map_err(|_| unknown())?;
        let matches_owner = |owner: &super::IosMainCustody| {
            // A failed host Stop can advance the host epoch while the exact
            // observed provider remains healthy and available for scoped retry.
            owner.stopped.is_none()
                && matches!(&owner.origin, super::IosMainOrigin::Observed(observed)
                    if observed.matches_running_status(session))
        };
        let replaced = |owner: &super::IosMainCustody| {
            owner.main_token.is_none() && owner.is_replaced_by(session)
        };
        if let Some(owner) = self
            .ios_ready_session
            .read()
            .map_err(|_| unknown())?
            .as_ref()
            .filter(|owner| !replaced(owner))
        {
            return if matches_owner(owner) {
                Ok(())
            } else {
                Err(unknown())
            };
        }
        let live_unavailable = || {
            StartError::coded(
                "The active Polaris VPN session did not confirm that it is ready.",
                code::IOS_SESSION_ACTIVE,
            )
        };
        let observed = polaris_ios_services::observe_current_session()
            .await
            .map_err(|_| live_unavailable())?;
        if !observed.matches_running_status(session) {
            return Err(unknown());
        }
        let ts_gate = self.mesh.tailscale_state_gate().await;
        self.mesh
            .assert_tailscale_main_claims_drained(&ts_gate)
            .map_err(|_| unknown())?;
        self.with_idle_core_generation(generation, || {
            let mut slot = self.ios_ready_session.write().map_err(|_| unknown())?;
            if let Some(owner) = slot.as_ref().filter(|owner| !replaced(owner)) {
                return if matches_owner(owner) {
                    Ok(())
                } else {
                    Err(unknown())
                };
            }
            *slot = Some(super::IosMainCustody::observed(generation, observed));
            self.clear_nonfatal_error_if(code::IOS_SESSION_ACTIVE);
            Ok(())
        })
        .ok_or_else(unknown)?
    }

    #[cfg(target_os = "ios")]
    async fn observe_ios_startup_stop(
        &self,
        generation: u64,
    ) -> Result<polaris_ios_services::TunnelStatus, IosStartupObservationError> {
        use polaris_ios_services::{status, TunnelStatus};
        use tokio::time::{sleep, timeout_at, Instant};
        use IosStartupObservationError::{StopUnconfirmed, Unavailable};

        let initial = status().await.map_err(|_| Unavailable)?;
        if !initial.is_closing() {
            return Ok(initial);
        }
        // Observe an existing Stop for at most the provider's stopTunnel
        // completion budget. The normal two-second startup delay runs separately.
        let deadline = Instant::now() + Duration::from_secs(15);

        // Native status selects the single Polaris profile and attests this
        // run's tuple against the extension report. Stop advances that report
        // generation once before publishing both "stopping" and "stopped".
        let exact = |session: &TunnelStatus| {
            session.profile_exists
                && session.ownership == "ownedSessionReported"
                && session
                    .session_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty())
                && session
                    .request_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty())
                && session
                    .config_digest
                    .as_deref()
                    .is_some_and(|id| !id.is_empty())
        };
        let stop_report = |session: &TunnelStatus| match session.lifecycle.as_deref() {
            Some("stopping" | "stopped") => Ok(true),
            Some("starting" | "running" | "reloadAccepted") => Ok(false),
            _ => Err(StopUnconfirmed("iOS VPN 扩展没有可确认的停止状态")),
        };
        let previous_generation = initial
            .extension_generation
            .filter(|value| *value > 0)
            .filter(|_| exact(&initial))
            .ok_or(StopUnconfirmed("无法确认正在停止的 iOS VPN 会话"))?;
        let mut stop_report_seen = stop_report(&initial)?;
        let stop_generation = if stop_report_seen {
            previous_generation
        } else {
            previous_generation
                .checked_add(1)
                .ok_or(StopUnconfirmed("iOS VPN 扩展代次无效"))?
        };

        loop {
            if self.gate.generation() != generation {
                return Err(Unavailable);
            }
            let current = timeout_at(deadline, async {
                sleep(Duration::from_millis(250)).await;
                status().await
            })
            .await
            .map_err(|_| StopUnconfirmed("等待 iOS VPN 停止超时，未确认清理完成"))?
            .map_err(|_| StopUnconfirmed("无法再次读取正在停止的 iOS VPN 会话"))?;
            let stopping_or_stopped = stop_report(&current)?;
            if !exact(&current)
                || current.session_id != initial.session_id
                || current.request_id != initial.request_id
                || current.config_digest != initial.config_digest
                || current.extension_generation
                    != Some(if stopping_or_stopped {
                        stop_generation
                    } else {
                        previous_generation
                    })
                || (stop_report_seen && !stopping_or_stopped)
            {
                return Err(StopUnconfirmed(
                    "iOS VPN 会话或扩展代次已改变，无法确认原停止已完成",
                ));
            }
            stop_report_seen |= stopping_or_stopped;
            if current.status == 1 && current.has_confirmed_stop() {
                return Ok(current);
            }
            if !current.is_closing() {
                return Err(StopUnconfirmed("iOS VPN 缺少同一会话完成清理的停止报告"));
            }
        }
    }

    /// A cold host preserves the live NE session and may acquire exact Stop custody.
    /// Return whether the system state permits the delayed automatic Start.
    #[cfg(target_os = "ios")]
    pub(crate) async fn reconcile_ios_session_on_startup(&self) -> bool {
        let generation = self.gate.generation();
        let observed = self.observe_ios_startup_stop(generation).await;
        if generation != self.gate.generation() {
            return false; // a user start/stop superseded this cold-host observation
        }
        match observed {
            Ok(session) => {
                log::info!(
                    "iOS NE 对账：status={} active={} ownership={} runtimeStopped={:?} cleanupEvidence={} lifecycle={:?} generation={:?} stopCleanupFailed={} settingsUncertain={} recoveryBlocker={:?}",
                    session.status,
                    session.active,
                    session.ownership,
                    session.runtime_stopped,
                    session.cleanup_evidence,
                    session.lifecycle,
                    session.extension_generation,
                    session.stop_cleanup_failed,
                    session.uncertain_settings_generation.is_some(),
                    session.failed_stop_recovery_blocker
                );
                if let Some(reason) = &session.system_disconnect_error {
                    log::warn!("iOS 系统报告 VPN 断开原因：{reason}");
                }
                if session.active {
                    if session.status == 3 {
                        if let Err(error) = self
                            .confirm_observed_ios_session(generation, &session)
                            .await
                        {
                            log::warn!("iOS NE 对账：{error}");
                        }
                    }
                    polaris_ios_services::notify_vpn_status_changed();
                    return false;
                } else if session.permits_start_after_provider_exit() {
                    if let Err(error) = self.require_ios_successor_custody() {
                        self.set_nonfatal_error(
                            &error.message,
                            error.code.unwrap_or(code::STARTUP_FAILED),
                        );
                        return false;
                    }
                } else if let Err(error) = session.require_idle() {
                    self.set_nonfatal_error(
                        &error,
                        super::code::IOS_PREVIOUS_OPERATION_UNCONFIRMED,
                    );
                    return false;
                }
                true
            }
            Err(IosStartupObservationError::StopUnconfirmed(reason)) => {
                log::warn!("iOS NE 对账：{reason}，跳过自动连接");
                self.set_nonfatal_error(reason, super::code::IOS_PREVIOUS_OPERATION_UNCONFIRMED);
                polaris_ios_services::notify_vpn_status_changed();
                false
            }
            Err(IosStartupObservationError::Unavailable) => {
                log::warn!("iOS NE 对账：无法读取系统 VPN 状态，跳过自动连接");
                polaris_ios_services::notify_vpn_status_changed();
                false
            }
        }
    }

    /// [`Self::cleanup_stale_cores`] 的 Android 腿。
    ///
    /// 核在本进程内（libbox），没有二进制可解析、没有 cmdline 可扫；但「上次会话留下、本运行时不认识
    /// 的核」这件事照样存在：always-on / 开机自动连接在**没有 Rust** 时由系统拉起的那个（配置是上次
    /// 落盘的）。同一个处置：起核前先停掉它，再由本次 start 按当前配置起 —— 不停的话 Kotlin 桥判
    /// 「已在运行」直接拒收这次起核，用户点连接永远连不上。本运行时自己起的核（`core_started`）
    /// 不是孤儿，不碰。停不掉 ⇒ 有码失败（隧道还在，不许在它上面起第二个）。
    async fn stop_system_started_core(&self) -> Result<(), StartError> {
        if super::android_bridge::core_started()
            || !super::android_bridge::system_started_core_running().await
        {
            return Ok(());
        }
        log::warn!("起核前发现系统拉起的核（本运行时未持有）→ 先停掉，再按当前配置起核");
        self.kill_core()
            .await
            .map_err(|e| StartError::coded(e, code::STARTUP_FAILED))
    }

    /// 清扫的**排除表** = 当前受管主核 pid + 此刻在飞的**测速临时核** pid + 此刻在飞的
    /// **Tailscale 瞬态登录核** pid。
    ///
    /// # 为什么这两种瞬态核都必须在这里
    ///
    /// 临时核的 argv 是 `<resolve_core_binary()> run -c <配置目录>/<临时配置> --disable-color`
    /// （`SpawnRequest::argv` + `speedtest.rs` 的 `extra_args`）—— 与主核同形：核文件名 + `run -c` +
    /// 本 app 配置目录下的一份 `.json` ⇒ [`is_our_core`](polaris_core_supervisor::is_our_core) 必然命中：它在候选集里长得跟
    /// 「上次会话遗留的孤儿」一模一样，而清扫这条腿跑在**每一次** `start()` 上（不是只在 app 启动期，
    /// 见 `lifecycle.rs` 的调用点）。于是「测速到一半点连接 / 开 TUN」这条用户日常操作序列必然撞上：
    ///
    /// 1. SIGTERM 掐死正在测的临时核 ⇒ 剩余节点整批作废（且核是被外部杀的，测速侧只看到「核没了」）；
    /// 2. 起核腿白等两段 [`STALE_KILL_GRACE`]（+3.0s）——用户报的「测速中启动 TUN，启动明显变慢」；
    /// 3. 万一那一刻用户态杀不动（EPERM 被 `send_signal` 的 `let _` 吞掉），还会升级到
    ///    [`code::ROOT_ORPHAN_BLOCKED`] 把这次起核**直接判死**。
    ///
    /// **Tailscale 瞬态登录核是同一个缺陷的姊妹腿**（`tailscale_login_core.rs` 的模块文档早就把它
    /// 登记在案、当时以「需要 mesh↔proxy 反向耦合」为由未修）：它同样走
    /// [`resolve_core_binary`](super::core_binary::resolve_core_binary) + `SpawnRequest`，argv 逐字同形。用户序列是「点了 Tailscale 登录、
    /// 正等着扫码，顺手去开 TUN」⇒ 登录核被掐死、登录 URL 作废，前端只看到「登录没反应」。
    /// 耦合方向本来就是现成的：`self.mesh` 已在手，`MeshRuntime` 已持有 `LoginCoreRegistry`，
    /// 缺的只是注册表里的 pid 字段（本批补上）。
    ///
    /// # 顺序契约（调用点持有）：本表必须读在 `scan_running_cores()` **之后**
    ///
    /// - 扫描之后才起的瞬态核 ⇒ 不在候选集里 ⇒ 本就杀不到它；
    /// - 扫描之前起的瞬态核 ⇒ 此刻要么仍在表里（被排除），要么已经退出并注销
    ///   （测速的 `TempCorePidGuard` 在收割后出表；登录核在确认 close/reap 后出表）。
    ///
    /// 反过来「先读表再扫描」就漏了一格：读表 → 瞬态核 spawn → 扫描，该 pid 既在候选集又不在表快照里。
    /// 测速腿仍依赖此读取顺序；登录腿另由 `start_guarded` 持有同一 TS state gate 覆盖
    /// 扫描到主核 spawn，登录 spawn/登记和旧实例关闭不会与清扫并发。
    ///
    /// # 两条腿各自的残余窗口（如实登记，别当成全覆盖）
    ///
    /// - **测速临时核**：spawn 返回到登记入表之间那一小段**同步**代码（起点其实是 fork），与主核
    ///   「spawn 完再记 `self.pid`」的窗口同构，是本仓既有的取舍。
    /// - **登录核**：已改为 spawn 后先登记、再 await STATUS；cancel 先确认 close/reap，后出表。
    ///   与起核前持有的 TS state gate 合起来封住本腿的扫描/登记窗口。
    /// - Frozen stale victims now carry native identity through both grace periods. Linux
    ///   pidfd and Windows handles never signal a replacement PID; missing custody fails closed.
    pub(super) fn sweep_exclusions(&self) -> Vec<u32> {
        let mut exclude: Vec<u32> = self.pid.lock().ok().and_then(|g| *g).into_iter().collect();
        let temp: Vec<u32> = crate::runtime::speedtest::inflight_temp_core_pids();
        let login: Vec<u32> = self.mesh.inflight_login_core_pids();
        // 有在飞瞬态核时留一行：否则「这次清扫到底排除了谁」在事后只能靠猜，而猜正是本条腿
        // 上一次失守的方式。两种瞬态核都不在飞时（绝大多数起核）不打，不给日志添恒常噪音。
        if !temp.is_empty() || !login.is_empty() {
            log::info!(
                "stale 清扫排除表纳入 {} 个在飞测速临时核 {temp:?} + {} 个在飞 Tailscale 登录核 \
                 {login:?}（受管主核 {exclude:?}）",
                temp.len(),
                login.len()
            );
        }
        exclude.extend(temp);
        exclude.extend(login);
        exclude
    }

    /// **T3**：用户态杀不动的 root 孤儿核 → 经 helper 提权清扫；清不掉则落诚实终态。
    ///
    /// 对齐 上游 `escalateKillRootOrphans` + `ROOT_ORPHAN_BLOCKED`。**为什么必须阻断起核而不是继续**：
    /// 活着的 root 孤儿一直独占 `<userData>/cache.db`，此时起任何新核都会
    /// `initialize cache-file: timeout`，**连切回 systemProxy 模式也起不来**——继续放行只会让用户撞上
    /// 一串无从归因的启动失败。报 [`code::ROOT_ORPHAN_BLOCKED`] 才指得出真正的动作。
    #[cfg(not(unix))]
    async fn escalate_root_orphans(
        &self,
        orphans: &[CoreProcess],
        io: &dyn StaleCoreIo,
    ) -> Result<(), StartError> {
        let survivors: Vec<u32> = orphans.iter().map(|orphan| orphan.pid).collect();
        log::warn!(
            "{} 个孤儿核用户态杀不动（root / SYSTEM 所有）：{survivors:?} → 尝试经 helper 提权清扫",
            survivors.len()
        );
        // helper 未装 → 无提权腿，直接落终态（不假装尝试过）。
        if self.helper.status().installed {
            self.register_helper_backend()
                .map_err(|message| StartError::coded(message, code::ROOT_ORPHAN_BLOCKED))?;
            let helper = Arc::clone(&self.helper);
            // `cleanup_cores` 是同步阻塞 IPC → 挪出 async worker 线程（同 start_core/stop_core）。
            let blocking_lease = self.config.retain_active_legacy_start_lease();
            match tokio::task::spawn_blocking(move || {
                let _blocking_lease = blocking_lease;
                helper.cleanup_cores()
            })
            .await
            {
                Ok(Ok(())) => {
                    tokio::time::sleep(STALE_KILL_GRACE).await;
                    let still: Vec<u32> = orphans
                        .iter()
                        .filter(|orphan| io.alive(orphan))
                        .map(|orphan| orphan.pid)
                        .collect();
                    if still.is_empty() {
                        log::info!("经 helper 提权清扫已清掉 root 孤儿核：{survivors:?}");
                        return Ok(());
                    }
                    // daemon 返成功但进程仍在 → 照实报，不采信回执（结果以探活为准）。
                    log::error!("helper 清扫返回成功，但 {still:?} 仍存活");
                }
                Ok(Err(e)) => log::error!("helper 提权清扫失败：{e}"),
                Err(e) => log::error!("helper 清扫任务 join 失败：{e}"),
            }
        } else {
            log::error!("未安装 Polaris 提权助手，无法清理仍以管理员身份运行的内核 {survivors:?}");
        }
        let msg = format!(
            "上次遗留的 sing-box 核（pid {survivors:?}）以管理员权限运行且无法清理，\
             它占用着内核缓存文件，任何模式都无法启动。请安装/修复 Helper 后重试，\
             或{}",
            manual_orphan_kill_hint(self.helper.platform(), &survivors)
        );
        self.set_error(&msg, code::ROOT_ORPHAN_BLOCKED);
        Err(StartError::coded(msg, code::ROOT_ORPHAN_BLOCKED))
    }
}

/// 清不掉的提权孤儿核：给用户的手动收拾办法（按平台，纯函数）。
///
/// Windows 上没有 `sudo` 也没有 `kill`：要在管理员终端里用系统自带的 `taskkill`，每个 pid 各带
/// 一个 `/PID`。
#[cfg(any(not(unix), test))]
pub(super) fn manual_orphan_kill_hint(platform: Platform, pids: &[u32]) -> String {
    let join = |prefix: &str| {
        pids.iter()
            .map(|pid| format!("{prefix}{pid}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    match platform {
        Platform::Win => {
            format!(
                "在「以管理员身份运行」的终端里执行：taskkill /F {}",
                join("/PID ")
            )
        }
        // 移动端与未知平台没有可扫的核进程，走不到这里；写进 Unix 一侧只为穷举。
        Platform::Linux | Platform::Mac | Platform::Android | Platform::Ios | Platform::Other => {
            format!("手动执行：sudo kill -9 {}", join(""))
        }
    }
}

/// 清扫对一个候选进程做的两件事。生产实现每个平台一份（[`NativeStaleCoreIo`]）；单测换成记录桩，
/// 不起进程、不发信号。
pub(super) trait StaleCoreIo: Send + Sync {
    /// Production requires retained native custody; inert test doubles own their model rows.
    fn has_identity(&self, _process: &CoreProcess) -> bool {
        true
    }
    /// 请它结束。不回报成败：结束不了的（root / SYSTEM 的进程）由随后的 [`alive`](Self::alive) 看出来。
    fn end(&self, process: &CoreProcess, signal: Signal);
    /// 它是否还在。
    fn alive(&self, process: &CoreProcess) -> bool;
}

pub(super) struct NativeStaleCoreIo;

/// Unix: retained pidfd (Linux) or re-checked start time (macOS); platforms without exact
/// stale custody refuse before signaling.
#[cfg(unix)]
impl StaleCoreIo for NativeStaleCoreIo {
    fn has_identity(&self, process: &CoreProcess) -> bool {
        process.hold.has_identity()
    }
    fn end(&self, process: &CoreProcess, signal: Signal) {
        if !process.hold.signal(signal) {
            log::warn!(
                "stale core pid={}: retained-identity signal not confirmed",
                process.pid
            );
        }
    }

    fn alive(&self, process: &CoreProcess) -> bool {
        process.hold.is_running().unwrap_or(true)
    }
}

/// Windows：没有信号，两级都是「结束这一个进程」，认的是扫描时留住的那把句柄而不是 pid。
///
/// 此前是 `taskkill /PID <n> /F /T`，三处都不对：按号码结束，宽限期里 pid 被复用就杀到别的进程；
/// `/T` 连带结束它的整棵子进程树；`taskkill` 不带路径，系统先在本程序所在目录里找它。现在结束
/// 之前复核创建时间（`ProcessHold::terminate`），只结束这一个，不起任何外部程序。
///
/// 候选没带句柄（不是扫描出来的）时不结束它，探活退回按 pid。
#[cfg(windows)]
impl StaleCoreIo for NativeStaleCoreIo {
    fn has_identity(&self, process: &CoreProcess) -> bool {
        process.hold.has_identity()
    }
    fn end(&self, process: &CoreProcess, _signal: Signal) {
        let _ = process.hold.terminate();
    }

    fn alive(&self, process: &CoreProcess) -> bool {
        process
            .hold
            .is_running()
            .unwrap_or_else(|| pid_alive(process.pid))
    }
}

/// 发信号给 pid（core-supervisor [`polaris_core_supervisor::ProcessKiller`] 的注入点）。
///
/// unix：`nix::sys::signal::kill`（safe wrapper，本文件 `forbid(unsafe_code)` 下不可直接 libc FFI）。
#[cfg(unix)]
pub(crate) fn send_signal(pid: u32, sig: Signal) {
    use nix::sys::signal::{kill, Signal as NixSignal};
    let nix_sig = match sig {
        Signal::Sigterm => NixSignal::SIGTERM,
        Signal::Sigkill => NixSignal::SIGKILL,
    };
    // 对已退出进程为安全 no-op（ESRCH）——吞掉。非法 pid 直接不发（见 checked_pid）。
    if let Some(p) = checked_pid(pid) {
        let _ = kill(p, nix_sig);
    }
}

/// `u32` pid → `nix::Pid`，**只放行真实单进程 pid**（`1..=i32::MAX`），否则 `None`。
///
/// **为什么必须有（安全，非洁癖）**：`pid as i32` 对 `pid > i32::MAX` 会**回绕成负数**，而 POSIX
/// `kill` 的负数/零 pid 是**广播语义**：`-1` = 给「本用户有权发信号的所有进程」发，`0` = 给整个
/// 当前进程组发。落到 [`send_signal`] 就是 `SIGKILL` 全场——把 app 自己和用户所有进程一起杀掉。
/// 落到 [`pid_alive`] 则是 `kill(-1,0)` 恒 `Ok` → 任何越界 pid 都被判「存活」，孤儿清扫永远收不了尾。
#[cfg(unix)]
fn checked_pid(pid: u32) -> Option<nix::unistd::Pid> {
    (pid >= 1 && pid <= i32::MAX as u32).then(|| nix::unistd::Pid::from_raw(pid as i32))
}

/// `kill(pid, 0)` 的 errno → 存活判定（纯逻辑，穷举各 errno 语义；探活的真值在此）。
///
/// **判定方向恒为「无死亡证据即判存活」**——五个消费点（起核门 / 就绪门 / 崩溃监测 /
/// 停核升级 / 孤儿清扫）里，误判「死」全是破坏性的（虚报起核失败、无谓重启、漏发 SIGKILL），
/// 误判「活」最多多发一次信号（对已死进程是 no-op）。故只有确证不存在才判不活。
// nix 是 unix-only 依赖，故必须 cfg(unix)——`test` cfg 在 windows `cargo test` 也为真，
// 若含 test 会在 windows 编入却找不到 nix crate（E0433）。测试端一并 cfg(unix)。
#[cfg(unix)]
pub(super) fn alive_from_probe(r: Result<(), nix::errno::Errno>) -> bool {
    use nix::errno::Errno;
    match r {
        // 有权发信号且进程在 → 存活。
        Ok(()) => true,
        // **EPERM = 进程存在，只是不属本用户**（helper 以 root 起的核，app 以普通用户探活）。
        // 把它当「不存在」正是 TUN 提权路径下「helper 报告已启动但进程不存在」的根因。
        Err(Errno::EPERM) => true,
        // ESRCH = 内核确认无此进程 → 唯一的「不活」判据。
        Err(Errno::ESRCH) => false,
        // 其余 errno（EINVAL 等）非死亡证据 → 保守判活，绝不据此宣告核已崩。
        Err(_) => true,
    }
}

/// pid 是否存活（宽限期到点的二次确认，防 race 误杀）。
#[cfg(unix)]
pub(crate) fn pid_alive(pid: u32) -> bool {
    use nix::sys::signal::kill;
    // 非法 pid（0 / 越 i32 回绕）不是「不确定」而是「压根不是个进程」→ 判不活，且**绝不**让它
    // 走到 kill 的广播语义上去（见 [`checked_pid`]）。
    let Some(p) = checked_pid(pid) else {
        return false;
    };
    // signal 0 = 仅探活不发信号。
    alive_from_probe(kill(p, None))
}

/// **进程身份令牌**：回答「这个 pid 上挂的还是不是原来那个进程」。
///
/// # 为什么需要它
///
/// helper 腿（三平台的 TUN 一律经 helper，见 `should_start_via_helper`）没有本地 child 句柄，
/// 崩溃监测只能靠 [`pid_alive`] —— 而 `kill(pid, 0)` / Win32 探活只回答「这个号码上有进程吗」，
/// **不回答「是不是我那个」**。核死后 pid 被系统复用，探活恒真 ⇒ 崩溃自愈永不触发，
/// 用户看到 `running: true` 而代理全断。直起腿不受影响（`child.try_wait()` 认的是句柄不是号码）。
///
/// # 为什么不用可执行文件路径判定进程身份
///
/// linux 的 `/proc/<pid>/exe` 对 root / setuid 降权后的进程，普通用户读会 `EACCES`
/// （helper 腿的核正是这两类）；同一路径也不能区分复用同一个 pid 的两个进程。
///
/// # 各平台取什么（性质相同：**活着期间恒定不变，换了进程必不同**）
///
/// - **linux**：`/proc/<pid>/stat` 的 starttime（第 22 字段）。该文件**世界可读**，不受属主与
///   dumpable 影响 —— 正是 exe 那条路取不到时仍取得到的那一格。
/// - **macos**：`ps -p <pid> -o lstart=`（跨用户可读的创建时间）。
/// - **windows**：`OpenProcess + GetProcessTimes` 的创建时间。它比旧 `tasklist` 映像名更强（同名
///   进程复用 PID 也能识别），且不再为每次探活启动一个约 3.5s 的外部进程。
/// - **其余平台**：`None` ⇒ 判 [`PidIdentity::Unobservable`]，只跳过、**绝不**据此报崩溃。
pub(super) fn process_identity(pid: u32) -> Option<String> {
    // pid=0 = 还没拿到真 pid → 没有可观测对象。
    if pid == 0 {
        return None;
    }
    process_identity_impl(pid)
}

#[cfg(target_os = "linux")]
fn process_identity_impl(pid: u32) -> Option<String> {
    parse_proc_stat_starttime(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

#[cfg(target_os = "macos")]
fn process_identity_impl(pid: u32) -> Option<String> {
    let out =
        polaris_core_supervisor::macos_ps::command(&["-p", &pid.to_string(), "-o", "lstart="])
            .output()
            .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    // 进程已退出时 ps 可能成功但无输出 → 别把空串当成一个令牌。
    (!line.is_empty()).then_some(line)
}

#[cfg(windows)]
fn process_identity_impl(pid: u32) -> Option<String> {
    crate::runtime::windows_process::creation_identity(pid)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn process_identity_impl(_pid: u32) -> Option<String> {
    None
}

/// `/proc/<pid>/stat` → starttime（第 22 字段，纯逻辑）。
///
/// **必须从最后一个 `)` 之后切**：第 2 字段 comm 被括号包着，且**可含空格与右括号**
/// （进程名由用户控制）⇒ 直接按空白切分会在这类进程上整体错位，取到一个恒变或恒不变的错字段。
/// 切完后首 token 是第 3 字段 state ⇒ starttime 是其中第 20 个（下标 19）。
#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_proc_stat_starttime(stat: &str) -> Option<String> {
    let tail = &stat[stat.rfind(')')? + 1..];
    tail.split_whitespace().nth(19).map(str::to_owned)
}

/// pid 身份复核的三态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PidIdentity {
    Match,
    Mismatch,
    Unobservable,
}

/// 基线令牌 × 当前令牌 → 三态（纯逻辑）。
///
/// **「没观测到」绝不折成「不匹配」**：取不到材料（平台不支持 / 读失败 / 进程刚好在这一刻消失）
/// 一律 [`PidIdentity::Unobservable`]。折成 `Mismatch` 会把一次读失败变成一次**假崩溃**，
/// 而假崩溃的下游是自动重启，因此没观测到不能当作原进程已经退出。
pub(super) fn pid_identity_verdict(baseline: Option<&str>, current: Option<&str>) -> PidIdentity {
    match (baseline, current) {
        (Some(a), Some(b)) if a == b => PidIdentity::Match,
        (Some(_), Some(_)) => PidIdentity::Mismatch,
        _ => PidIdentity::Unobservable,
    }
}

#[cfg(windows)]
pub(crate) fn pid_alive(pid: u32) -> bool {
    crate::runtime::windows_process::is_alive(pid)
}

// Inventory resolves selected candidate data, then admits TlsInventory only.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl ProxyRuntime {
    pub(super) fn tls_capability_selection(
        &self,
    ) -> Result<super::core_binary::CoreSelectionObservation, String> {
        #[cfg(not(test))]
        {
            super::core_binary::resolve_core_candidate_observation()
        }
        #[cfg(test)]
        {
            self.core_binary_for_start()
                .map(super::core_binary::CoreSelectionObservation::fixture)
        }
    }
}

#[cfg(test)]
mod tests;
