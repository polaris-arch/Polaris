//! Direct desktop Child custody. Ordinary Stop retains its Child through
//! cancellation/errors.

use std::io;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use crate::runtime::core_child::Child;
use crate::runtime::helper::HelperStopTarget;
use crate::runtime::proxy::process_supervision::owner_proof::{
    LocalNativeTerminal, NativeExited, ProducerCell, SealedNativeMembers,
};
use crate::runtime::proxy::process_supervision::{DirectCoreRun, RunIdentity};
use polaris_core_supervisor::ChildObservation;
use polaris_helper_proto::{HelperBirthTarget, StartNotAdmitted};

#[cfg(test)]
type ObservationWait = Box<dyn FnMut(&mut Child) -> io::Result<Option<ExitStatus>> + Send>;

pub(crate) struct DirectCoreSlot {
    instance: Arc<SlotInstance>,
    backend: BackendFence,
    helper_start: Option<HelperStartAttempt>,
    helper_terminal: Option<LocalHelperTerminal>,
    state: SlotState,
    last_unknown_log: Option<Instant>,
    #[cfg(test)]
    observation_wait: Option<ObservationWait>,
}

impl Default for DirectCoreSlot {
    fn default() -> Self {
        Self {
            instance: Arc::new(SlotInstance),
            backend: BackendFence::DirectOnly,
            helper_start: None,
            helper_terminal: None,
            state: SlotState::Empty,
            last_unknown_log: None,
            #[cfg(test)]
            observation_wait: None,
        }
    }
}

pub(in crate::runtime::proxy) struct SlotInstance;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackendFence {
    DirectOnly,
    HelperTouched,
}

/// A helper Start remains owned even when its async waiter disappears. Only
/// an exact acknowledged Stop may retire the same opaque attempt.
#[derive(Clone, Debug)]
pub(in crate::runtime::proxy) struct HelperStartToken(Arc<()>, u64);

impl HelperStartToken {
    fn new(generation: u64) -> Self {
        Self(Arc::new(()), generation)
    }

    pub(in crate::runtime::proxy) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) && self.1 == other.1
    }
}

#[derive(Clone)]
struct HelperAttemptScope {
    runtime: Weak<Mutex<DirectCoreSlot>>,
    pid_custody: Weak<Mutex<Option<u32>>>,
    slot: Arc<SlotInstance>,
    generation: u64,
}

#[derive(Clone)]
enum HelperStartWorker {
    Unregistered,
    // Observation only: this handle is never used to abort the original task.
    Original(tokio::task::AbortHandle),
    #[cfg(test)]
    ReturnedFixture,
}

impl HelperStartWorker {
    fn returned(&self) -> bool {
        match self {
            Self::Unregistered => false,
            Self::Original(task) => task.is_finished(),
            #[cfg(test)]
            Self::ReturnedFixture => true,
        }
    }
}

/// One exact, already closed helper transaction. This grants neither direct
/// admission nor global NoOwner. Retained under the original runtime's Child lock.
pub(in crate::runtime::proxy) struct LocalHelperTerminal {
    scope: HelperAttemptScope,
    attempt: HelperStartToken,
    target: HelperBirthTarget,
    stop_nonce: HelperStopNonce,
    _main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    start_worker: HelperStartWorker,
}

struct HelperStartAttempt {
    token: HelperStartToken,
    main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    phase: HelperStartPhase,
    /// CoreId echoed by this attempt's `BirthStarted` receipt; never set by `BirthRejected`.
    started_core: Option<polaris_helper_proto::core_manifest::CoreId>,
    stop_inflight: Option<HelperStopNonce>,
    scope: HelperAttemptScope,
    start_worker: HelperStartWorker,
}

/// Non-cloneable Stop booking identity. The permit owns this nonce until an
/// ACK is checked under Child→pid or the blocking task is fully gone.
pub(in crate::runtime::proxy) struct HelperStopNonce(Arc<()>);

impl HelperStopNonce {
    fn new() -> Self {
        Self(Arc::new(()))
    }

    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

enum HelperStartPhase {
    Inflight,
    Known(HelperStopTarget),
    /// The current Start spawned nothing, but adopted exact custody of an
    /// earlier Linux helper birth that still blocks admission.
    NotAdmitted(HelperStopTarget),
    Unconfirmed,
}

impl HelperStartPhase {
    fn exact_stop_target(&self) -> Option<HelperStopTarget> {
        match self {
            Self::Known(HelperStopTarget::Legacy(0))
            | Self::NotAdmitted(HelperStopTarget::Legacy(0)) => None,
            Self::Known(target) | Self::NotAdmitted(target) => Some(*target),
            Self::Inflight | Self::Unconfirmed => None,
        }
    }
}

#[derive(Clone)]
pub(in crate::runtime::proxy) struct WorkerNonce(Arc<()>);

impl WorkerNonce {
    pub(super) fn new() -> Self {
        Self(Arc::new(()))
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn fixture_for_test() -> Self {
        Self::new()
    }
}

/// Holds an exclusive borrow of a proven Empty slot through synchronous spawn.
/// The spawned Child can then be installed without a rejection/drop path.
pub(in crate::runtime::proxy) struct EmptyDirectSlot<'a> {
    slot: &'a mut DirectCoreSlot,
}

impl EmptyDirectSlot<'_> {
    /// Only this actual returned-Child path can attach the one-member native seal.
    pub(in crate::runtime::proxy) fn spawn_native(
        self,
        producer: &Arc<ProducerCell>,
        birth_generation: u64,
        factory_call: impl FnOnce() -> Result<Child, polaris_core_supervisor::SpawnError>,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
        before_factory: impl FnOnce(),
    ) -> Result<(u32, RunIdentity), crate::runtime::proxy::StartError> {
        let identity = RunIdentity::new();
        // TokioSpawner invokes Drain after cmd.spawn and before returning. Entered
        // is retained even if that synchronous callback panics with a Child born.
        let factory = producer.enter_factory(identity.clone(), birth_generation)?;
        before_factory();
        let child = match factory_call() {
            Ok(child) => child,
            Err(error) => {
                // Only a returned native spawn Err proves this invocation born no Child.
                factory.returned_no_child();
                return Err(crate::runtime::proxy::StartError::from(error.to_string()));
            }
        };
        let pid = child.id().unwrap_or(0);
        let mut run = DirectCoreRun::with_identity(child, identity.clone());
        run.native_members = Some(SealedNativeMembers::attached(
            factory,
            Arc::clone(&self.slot.instance),
            main_token.clone(),
        ));
        run.main_token = main_token;
        self.slot.state = SlotState::Running(run);
        Ok((pid, identity))
    }
}

#[derive(Default)]
enum SlotState {
    #[default]
    Empty,
    Running(DirectCoreRun),
    Stopping(DirectStoppingCustody),
}

struct DirectStoppingCustody {
    run: DirectCoreRun,
    phase: StopPhase,
}

enum StopPhase {
    /// Ordinary Stop keeps the Child here while its cancellable waiter owns
    /// only the nonce. Native wait success stays cached through commit errors.
    NativeWait {
        nonce: WorkerNonce,
        inflight: bool,
        exit: Option<ExitStatus>,
        native_exit: Option<NativeExited>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime::proxy) enum SlotAdmissionError {
    Busy,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime::proxy) enum TakeRunningError {
    Stopping,
}

impl DirectCoreSlot {
    #[cfg(test)]
    pub(in crate::runtime::proxy) fn replace_instance_for_test(&mut self) {
        self.instance = Arc::new(SlotInstance);
    }

    /// Must be called under the real Child mutex before a helper IPC can be
    /// queued. This fence is monotone even when that IPC is cancelled or fails.
    pub(in crate::runtime::proxy) fn touch_helper(&mut self) -> Result<(), SlotAdmissionError> {
        if matches!(self.state, SlotState::Stopping(_)) {
            return Err(SlotAdmissionError::Busy);
        }
        self.backend = BackendFence::HelperTouched;
        Ok(())
    }

    pub(crate) fn touch_helper_for_registry(&mut self) -> Result<(), String> {
        self.touch_helper()
            .map_err(|error| format!("helper mutation rejected by Child custody: {error:?}"))
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn begin_helper_start(
        &mut self,
    ) -> Result<HelperStartToken, SlotAdmissionError> {
        self.begin_helper_start_with_main(None)
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn begin_helper_start_with_main(
        &mut self,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    ) -> Result<HelperStartToken, SlotAdmissionError> {
        let token = self.begin_bound_helper_start(main_token, Weak::new(), Weak::new(), 0)?;
        self.mark_helper_start_worker_returned_for_test(&token);
        Ok(token)
    }

    pub(in crate::runtime::proxy) fn begin_bound_helper_start(
        &mut self,
        main_token: Option<crate::runtime::tailscale_login_core::MainBirthToken>,
        runtime: Weak<Mutex<DirectCoreSlot>>,
        pid_custody: Weak<Mutex<Option<u32>>>,
        generation: u64,
    ) -> Result<HelperStartToken, SlotAdmissionError> {
        self.touch_helper()?;
        if self.helper_start.is_some() {
            return Err(SlotAdmissionError::Busy);
        }
        let token = HelperStartToken::new(generation);
        // A newly admitted helper owner replaces only the previous closed transaction.
        // Every old completion still has to match the new active opaque token.
        self.helper_terminal = None;
        self.helper_start = Some(HelperStartAttempt {
            token: token.clone(),
            main_token,
            phase: HelperStartPhase::Inflight,
            started_core: None,
            stop_inflight: None,
            scope: HelperAttemptScope {
                runtime,
                pid_custody,
                slot: Arc::clone(&self.instance),
                generation,
            },
            start_worker: HelperStartWorker::Unregistered,
        });
        Ok(token)
    }

    pub(in crate::runtime::proxy) fn bind_helper_start_worker(
        &mut self,
        token: &HelperStartToken,
        worker: tokio::task::AbortHandle,
    ) -> bool {
        let Some(attempt) = &mut self.helper_start else {
            return false;
        };
        if !attempt.token.same(token)
            || matches!(attempt.start_worker, HelperStartWorker::Original(_))
        {
            return false;
        }
        attempt.start_worker = HelperStartWorker::Original(worker);
        true
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn mark_helper_start_worker_returned_for_test(
        &mut self,
        token: &HelperStartToken,
    ) {
        let attempt = self.helper_start.as_mut().expect("helper fixture attempt");
        assert!(attempt.token.same(token));
        assert!(!matches!(
            attempt.start_worker,
            HelperStartWorker::Original(_)
        ));
        attempt.start_worker = HelperStartWorker::ReturnedFixture;
    }

    pub(in crate::runtime::proxy) fn locally_closed_helper_attempt(
        &self,
        runtime: &Arc<Mutex<DirectCoreSlot>>,
        pid_custody: &Arc<Mutex<Option<u32>>>,
        recorded_pid: Option<u32>,
        current_generation: u64,
    ) -> Option<HelperStartToken> {
        let terminal = self.helper_terminal.as_ref()?;
        if self.helper_start.is_some()
            || !self.is_empty()
            || recorded_pid.is_some()
            || !Weak::ptr_eq(&terminal.scope.runtime, &Arc::downgrade(runtime))
            || !Weak::ptr_eq(&terminal.scope.pid_custody, &Arc::downgrade(pid_custody))
            || !Arc::ptr_eq(&terminal.scope.slot, &self.instance)
            || terminal.scope.generation != terminal.attempt.1
            || current_generation < terminal.scope.generation
            || !terminal.start_worker.returned()
        {
            return None;
        }
        // The later Stop's generation is independent of this original birth generation.
        // Its outer lifecycle claim and TS gate still govern every subsequent effect.
        Some(terminal.attempt.clone())
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn has_local_helper_terminal_for_test(&self) -> bool {
        self.helper_terminal.is_some()
    }

    /// Freeze the token from the actual backend custody before Stop takes or
    /// retires that custody. An empty slot provides no authority to release.
    #[cfg(any(not(any(target_os = "ios", target_os = "android")), test))]
    pub(in crate::runtime::proxy) fn main_token_for_stop(
        &self,
        via_helper: bool,
    ) -> Option<crate::runtime::tailscale_login_core::MainBirthToken> {
        if via_helper {
            self.helper_start.as_ref()?.main_token.clone()
        } else {
            match &self.state {
                SlotState::Running(run) => run.main_token.clone(),
                SlotState::Stopping(custody)
                    if matches!(custody.phase, StopPhase::NativeWait { .. }) =>
                {
                    custody.run.main_token.clone()
                }
                SlotState::Stopping(_) | SlotState::Empty => None,
            }
        }
    }

    pub(in crate::runtime::proxy) fn helper_main_claim_for_stop(
        &self,
    ) -> Option<(
        HelperStartToken,
        Option<crate::runtime::tailscale_login_core::MainBirthToken>,
    )> {
        let attempt = self.helper_start.as_ref()?;
        Some((attempt.token.clone(), attempt.main_token.clone()))
    }

    /// Called from the blocking Start worker, including after its async
    /// caller was cancelled. The caller holds Child then pid while publishing.
    pub(in crate::runtime::proxy) fn finish_helper_start(
        &mut self,
        token: &HelperStartToken,
        pid: Option<u32>,
    ) -> bool {
        let Some(attempt) = &mut self.helper_start else {
            return false;
        };
        if !attempt.token.same(token) || !matches!(attempt.phase, HelperStartPhase::Inflight) {
            return false;
        }
        attempt.phase = match pid {
            Some(pid) => HelperStartPhase::Known(HelperStopTarget::Legacy(pid)),
            None => HelperStartPhase::Unconfirmed,
        };
        true
    }

    pub(in crate::runtime::proxy) fn finish_helper_birth_start(
        &mut self,
        token: &HelperStartToken,
        target: HelperBirthTarget,
        started_core: Option<polaris_helper_proto::core_manifest::CoreId>,
    ) -> bool {
        let Some(attempt) = &mut self.helper_start else {
            return false;
        };
        if !attempt.token.same(token) || !matches!(attempt.phase, HelperStartPhase::Inflight) {
            return false;
        }
        attempt.phase = HelperStartPhase::Known(HelperStopTarget::Birth(target));
        attempt.started_core = started_core;
        true
    }

    pub(in crate::runtime::proxy) fn finish_helper_start_not_admitted(
        &mut self,
        token: &HelperStartToken,
        blocker: StartNotAdmitted,
    ) -> bool {
        let Some(attempt) = &mut self.helper_start else {
            return false;
        };
        if !attempt.token.same(token) || !matches!(attempt.phase, HelperStartPhase::Inflight) {
            return false;
        }
        attempt.phase = HelperStartPhase::NotAdmitted(HelperStopTarget::Legacy(blocker.pid()));
        true
    }

    pub(in crate::runtime::proxy) fn finish_helper_birth_not_admitted(
        &mut self,
        token: &HelperStartToken,
        target: Option<HelperBirthTarget>,
    ) -> bool {
        let Some(attempt) = &mut self.helper_start else {
            return false;
        };
        if !attempt.token.same(token) || !matches!(attempt.phase, HelperStartPhase::Inflight) {
            return false;
        }
        attempt.phase = target.map_or(HelperStartPhase::Unconfirmed, |target| {
            HelperStartPhase::NotAdmitted(HelperStopTarget::Birth(target))
        });
        true
    }

    pub(in crate::runtime::proxy) fn helper_start_inflight(
        &self,
        token: &HelperStartToken,
    ) -> bool {
        self.helper_start.as_ref().is_some_and(|attempt| {
            attempt.token.same(token) && matches!(attempt.phase, HelperStartPhase::Inflight)
        })
    }

    pub(in crate::runtime::proxy) fn helper_stop_target(
        &self,
    ) -> Option<(HelperStartToken, HelperStopTarget)> {
        let attempt = self.helper_start.as_ref()?;
        let target = attempt.phase.exact_stop_target()?;
        Some((attempt.token.clone(), target))
    }

    /// The exact target plus the CoreId its own `BirthStarted` receipt echoed.
    /// Set once from Inflight, so it cannot change while the token is unchanged.
    #[cfg(desktop)]
    pub(in crate::runtime::proxy) fn helper_started_birth(
        &self,
    ) -> Option<(
        HelperStartToken,
        HelperStopTarget,
        Option<polaris_helper_proto::core_manifest::CoreId>,
    )> {
        let attempt = self.helper_start.as_ref()?;
        let target = attempt.phase.exact_stop_target()?;
        Some((attempt.token.clone(), target, attempt.started_core.clone()))
    }

    /// Reserve the only helper Stop IPC for this attempt before queuing its
    /// blocking worker. A cancelled async caller cannot admit a second Stop
    /// while the first request could still reach the daemon.
    pub(in crate::runtime::proxy) fn begin_helper_stop(
        &mut self,
    ) -> Option<(HelperStartToken, HelperStopTarget, HelperStopNonce)> {
        let attempt = self.helper_start.as_mut()?;
        let target = attempt.phase.exact_stop_target()?;
        if !attempt.start_worker.returned() || attempt.stop_inflight.is_some() {
            return None;
        }
        let nonce = HelperStopNonce::new();
        attempt.stop_inflight = Some(HelperStopNonce(Arc::clone(&nonce.0)));
        Some((attempt.token.clone(), target, nonce))
    }

    pub(in crate::runtime::proxy) fn begin_exact_helper_stop(
        &mut self,
        token: &HelperStartToken,
        target: HelperStopTarget,
    ) -> Option<HelperStopNonce> {
        let Some(attempt) = &mut self.helper_start else {
            return None;
        };
        if !attempt.token.same(token)
            || attempt.phase.exact_stop_target() != Some(target)
            || !attempt.start_worker.returned()
            || attempt.stop_inflight.is_some()
        {
            return None;
        }
        let nonce = HelperStopNonce::new();
        attempt.stop_inflight = Some(HelperStopNonce(Arc::clone(&nonce.0)));
        Some(nonce)
    }

    pub(in crate::runtime::proxy) fn finish_helper_stop_ipc(
        &mut self,
        token: &HelperStartToken,
        nonce: &HelperStopNonce,
    ) {
        if let Some(attempt) = &mut self.helper_start {
            if attempt.token.same(token)
                && attempt
                    .stop_inflight
                    .as_ref()
                    .is_some_and(|reserved| reserved.same(nonce))
            {
                attempt.stop_inflight = None;
            }
        }
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn confirm_helper_stop(
        &mut self,
        token: &HelperStartToken,
        target: HelperStopTarget,
        nonce: &HelperStopNonce,
    ) -> bool {
        let Some(terminal) = self.prepare_helper_terminal(token, target, nonce) else {
            return false;
        };
        self.commit_helper_terminal(terminal);
        true
    }

    pub(in crate::runtime::proxy) fn helper_attempt_scope_matches(
        &self,
        token: &HelperStartToken,
        runtime: &Arc<Mutex<DirectCoreSlot>>,
        pid_custody: &Arc<Mutex<Option<u32>>>,
    ) -> bool {
        self.helper_start.as_ref().is_some_and(|attempt| {
            attempt.token.same(token)
                && Weak::ptr_eq(&attempt.scope.runtime, &Arc::downgrade(runtime))
                && Weak::ptr_eq(&attempt.scope.pid_custody, &Arc::downgrade(pid_custody))
                && Arc::ptr_eq(&attempt.scope.slot, &self.instance)
                && attempt.scope.generation == token.1
        })
    }

    pub(in crate::runtime::proxy) fn prepare_helper_terminal(
        &self,
        token: &HelperStartToken,
        target: HelperStopTarget,
        nonce: &HelperStopNonce,
    ) -> Option<LocalHelperTerminal> {
        let HelperStopTarget::Birth(target) = target else {
            return None;
        };
        if !self.helper_stop_matches(token, HelperStopTarget::Birth(target), nonce) {
            return None;
        }
        let attempt = self.helper_start.as_ref()?;
        if !attempt.start_worker.returned()
            || !Arc::ptr_eq(&attempt.scope.slot, &self.instance)
            || attempt.scope.generation != token.1
        {
            return None;
        }
        Some(LocalHelperTerminal {
            scope: attempt.scope.clone(),
            attempt: token.clone(),
            target,
            stop_nonce: HelperStopNonce(Arc::clone(&nonce.0)),
            _main_token: attempt.main_token.clone(),
            start_worker: attempt.start_worker.clone(),
        })
    }

    pub(in crate::runtime::proxy) fn commit_helper_terminal(
        &mut self,
        terminal: LocalHelperTerminal,
    ) {
        assert!(self.helper_stop_matches(
            &terminal.attempt,
            HelperStopTarget::Birth(terminal.target),
            &terminal.stop_nonce,
        ));
        // Prepared before registry release. Only infallible moves follow it;
        // publish the retained terminal before discarding the active attempt.
        self.helper_terminal = Some(terminal);
        self.helper_start = None;
    }

    pub(in crate::runtime::proxy) fn helper_stop_matches(
        &self,
        token: &HelperStartToken,
        target: HelperStopTarget,
        nonce: &HelperStopNonce,
    ) -> bool {
        self.helper_start.as_ref().is_some_and(|attempt| {
            attempt.token.same(token)
                && attempt.phase.exact_stop_target() == Some(target)
                && attempt
                    .stop_inflight
                    .as_ref()
                    .is_some_and(|reserved| reserved.same(nonce))
        })
    }

    pub(in crate::runtime::proxy) fn helper_pid_bookkeeping_matches(
        &self,
        token: &HelperStartToken,
        target: HelperStopTarget,
        recorded_pid: Option<u32>,
    ) -> bool {
        let Some(attempt) = &self.helper_start else {
            return false;
        };
        if !attempt.token.same(token) {
            return false;
        }
        match attempt.phase {
            HelperStartPhase::Known(known) => known == target && recorded_pid == Some(target.pid()),
            HelperStartPhase::NotAdmitted(blocker) => blocker == target && recorded_pid.is_none(),
            HelperStartPhase::Inflight | HelperStartPhase::Unconfirmed => false,
        }
    }

    pub(in crate::runtime::proxy) fn has_helper_start(&self) -> bool {
        self.helper_start.is_some()
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn helper_stop_inflight_for_test(&self) -> bool {
        self.helper_start
            .as_ref()
            .is_some_and(|attempt| attempt.stop_inflight.is_some())
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn helper_start_not_admitted_for_test(&self) -> bool {
        self.helper_start
            .as_ref()
            .is_some_and(|attempt| matches!(attempt.phase, HelperStartPhase::NotAdmitted(_)))
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn known_helper_start_for_test(
        &mut self,
        pid: u32,
    ) -> HelperStartToken {
        let token = self.begin_helper_start().expect("helper start fixture");
        assert!(self.finish_helper_start(&token, Some(pid)));
        token
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn helper_touched_for_test(&self) -> bool {
        self.backend == BackendFence::HelperTouched
    }

    pub(in crate::runtime::proxy) fn is_empty(&self) -> bool {
        matches!(self.state, SlotState::Empty)
    }

    #[cfg(feature = "native-production-verification")]
    pub(in crate::runtime::proxy) fn terminate_for_native_verification(
        &mut self,
    ) -> std::io::Result<()> {
        match &mut self.state {
            SlotState::Running(run) => run.signal_with(|child| child.start_kill()),
            _ => Err(std::io::Error::other(
                "no original running Child for failure injection",
            )),
        }
    }

    pub(in crate::runtime::proxy) fn empty_for_install(&mut self) -> Option<EmptyDirectSlot<'_>> {
        if self.is_empty() {
            Some(EmptyDirectSlot { slot: self })
        } else {
            None
        }
    }

    /// A rejected install returns ownership of the still-live Child to the
    /// caller; neither Running nor Stopping can be overwritten.
    #[cfg(test)]
    pub(in crate::runtime::proxy) fn install_running(
        &mut self,
        run: DirectCoreRun,
    ) -> Result<(), Box<DirectCoreRun>> {
        if !self.is_empty() {
            return Err(Box::new(run));
        }
        self.last_unknown_log = None;
        self.state = SlotState::Running(run);
        Ok(())
    }

    /// Ordinary Stop may retry its own retained custody, but never admits two
    /// waiters for the same native handle.
    pub(in crate::runtime::proxy) fn begin_native_stop(
        &mut self,
    ) -> Result<Option<(RunIdentity, WorkerNonce)>, String> {
        if self.helper_start.is_some() {
            return Err("direct Stop blocked by helper Start custody".into());
        }
        let nonce = WorkerNonce::new();
        match &mut self.state {
            SlotState::Empty => return Ok(None),
            SlotState::Stopping(custody) => match &mut custody.phase {
                StopPhase::NativeWait {
                    nonce: booked,
                    inflight,
                    ..
                } if !*inflight => {
                    *booked = nonce.clone();
                    *inflight = true;
                    return Ok(Some((custody.run.identity.clone(), nonce)));
                }
                _ => return Err("direct Child is reserved in Stopping custody".into()),
            },
            SlotState::Running(_) => {}
        }
        let SlotState::Running(run) = std::mem::replace(&mut self.state, SlotState::Empty) else {
            unreachable!("the same mutable slot was just checked as Running");
        };
        let identity = run.identity.clone();
        self.state = SlotState::Stopping(DirectStoppingCustody {
            run,
            phase: StopPhase::NativeWait {
                nonce: nonce.clone(),
                inflight: true,
                exit: None,
                native_exit: None,
            },
        });
        Ok(Some((identity, nonce)))
    }

    fn native_stop_custody(
        &mut self,
        expected: &RunIdentity,
        nonce: &WorkerNonce,
    ) -> Result<&mut DirectStoppingCustody, String> {
        let SlotState::Stopping(custody) = &mut self.state else {
            return Err("direct Stop custody changed".into());
        };
        if !custody.run.identity.same_run(expected)
            || !matches!(&custody.phase, StopPhase::NativeWait {
                nonce: booked, inflight: true, ..
            } if booked.same(nonce))
        {
            return Err("direct Stop run or booking changed".into());
        }
        Ok(custody)
    }

    /// Poll one cancellation-safe Tokio Child wait under the short slot lock.
    /// The Child and successful native exit fact outlive the caller's future.
    pub(in crate::runtime::proxy) fn poll_native_wait(
        &mut self,
        expected: &RunIdentity,
        nonce: &WorkerNonce,
        cx: &mut Context<'_>,
        poll: impl FnOnce(&mut Child, &mut Context<'_>) -> Poll<io::Result<ExitStatus>>,
    ) -> Poll<Result<ExitStatus, String>> {
        let custody = match self.native_stop_custody(expected, nonce) {
            Ok(custody) => custody,
            Err(error) => return Poll::Ready(Err(error)),
        };
        let StopPhase::NativeWait {
            exit, native_exit, ..
        } = &mut custody.phase;
        if let Some(status) = *exit {
            return Poll::Ready(Ok(status));
        }
        match custody.run.poll_wait_with(cx, poll) {
            Poll::Ready(Ok(status)) => {
                *native_exit = custody
                    .run
                    .native_members
                    .as_ref()
                    .map(|members| members.observe_exit(status, nonce.clone()));
                *exit = Some(status);
                Poll::Ready(Ok(status))
            }
            Poll::Ready(Err(error)) => {
                Poll::Ready(Err(format!("direct Child native wait failed: {error}")))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    pub(in crate::runtime::proxy) fn signal_native_stop(
        &mut self,
        expected: &RunIdentity,
        nonce: &WorkerNonce,
        signal: impl FnOnce(&mut Child) -> io::Result<()>,
    ) -> Result<(), String> {
        let custody = self.native_stop_custody(expected, nonce)?;
        if matches!(&custody.phase, StopPhase::NativeWait { exit: Some(_), .. }) {
            return Ok(());
        }
        custody
            .run
            .signal_with(signal)
            .map_err(|error| format!("direct Child stop signal failed: {error}"))
    }

    /// Caller holds TS (when releasing main), then Child→pid. Registry
    /// compare-remove is the last fallible step, before custody is made Empty.
    /// This consumes only a local owned-Child exit, not platform NoOwner proof.
    pub(in crate::runtime::proxy) fn retire_native_stop(
        &mut self,
        expected: &RunIdentity,
        nonce: &WorkerNonce,
        release_main: impl FnOnce(
            &crate::runtime::tailscale_login_core::MainBirthToken,
        ) -> Result<(), String>,
    ) -> Result<Option<LocalNativeTerminal>, String> {
        let instance = Arc::clone(&self.instance);
        let custody = self.native_stop_custody(expected, nonce)?;
        let StopPhase::NativeWait {
            exit: Some(status),
            native_exit,
            ..
        } = &custody.phase
        else {
            return Err("direct Child exit is not confirmed by native wait".into());
        };
        let validation = match (&custody.run.native_members, native_exit) {
            (Some(members), Some(fact)) if fact.status() == *status => {
                Some(members.consume_native_exit(
                    fact,
                    &instance,
                    &custody.run.identity,
                    custody.run.main_token.as_ref(),
                )?)
            }
            // Existing unbound synthetic fixtures retain ordinary behavior only;
            // they issue neither a NativeExited nor a LocalNativeTerminal.
            #[cfg(test)]
            (None, None) => None,
            _ => return Err("direct Child native birth binding is missing or inconsistent".into()),
        };
        if let Some(token) = &custody.run.main_token {
            release_main(token)?;
        }
        // Last fallible step succeeded. No lock/allocation/Err follows this mark.
        let terminal = validation.map(|validation| validation.retire());
        self.state = SlotState::Empty;
        Ok(terminal)
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn native_exit_for_test(&self) -> bool {
        matches!(
            &self.state,
            SlotState::Stopping(DirectStoppingCustody {
                phase: StopPhase::NativeWait {
                    native_exit: Some(_),
                    ..
                },
                ..
            })
        )
    }

    /// Cancellation/error relinquishes only this waiter. The Child, main
    /// claim and cached exit stay reserved, so a later Stop can safely retry.
    pub(in crate::runtime::proxy) fn finish_native_stop_booking(
        &mut self,
        expected: &RunIdentity,
        nonce: &WorkerNonce,
    ) {
        if let Ok(custody) = self.native_stop_custody(expected, nonce) {
            let StopPhase::NativeWait { inflight, .. } = &mut custody.phase;
            *inflight = false;
        }
    }

    /// The legacy Stop path may only extract a Running Child. A Stopping Child
    /// must stay in custody.
    #[cfg(test)]
    pub(in crate::runtime::proxy) fn take_running_legacy(
        &mut self,
    ) -> Result<Option<DirectCoreRun>, TakeRunningError> {
        match self.state {
            SlotState::Empty => Ok(None),
            SlotState::Stopping(_) => Err(TakeRunningError::Stopping),
            SlotState::Running(_) => {
                let SlotState::Running(run) = std::mem::replace(&mut self.state, SlotState::Empty)
                else {
                    unreachable!("the same mutable slot was just checked as Running");
                };
                Ok(Some(run))
            }
        }
    }

    pub(in crate::runtime::proxy) fn observe_running(
        &mut self,
        expected: &RunIdentity,
    ) -> ChildObservation {
        self.observe_running_with(Some(expected), Child::try_wait)
    }

    pub(in crate::runtime::proxy) fn startup_observation(&mut self) -> ChildObservation {
        self.observe_running_with(None, Child::try_wait)
    }

    // Startup and the running monitor consume the same observation. The injected
    // wait is also the test seam; it cannot extract or signal the retained Child.
    pub(in crate::runtime::proxy) fn observe_running_with(
        &mut self,
        expected: Option<&RunIdentity>,
        wait: impl FnOnce(&mut Child) -> io::Result<Option<ExitStatus>>,
    ) -> ChildObservation {
        match &mut self.state {
            SlotState::Running(run)
                if expected.is_none_or(|identity| run.identity.same_run(identity)) =>
            {
                #[cfg(test)]
                let result = match self.observation_wait.as_mut() {
                    Some(injected) => run.try_wait_with(injected),
                    None => run.try_wait_with(wait),
                };
                #[cfg(not(test))]
                let result = run.try_wait_with(wait);
                match result {
                    Ok(status) => {
                        if status.is_some() {
                            ChildObservation::Exited
                        } else {
                            ChildObservation::Alive
                        }
                    }
                    Err(error) => {
                        if self
                            .last_unknown_log
                            .is_none_or(|last| last.elapsed() >= Duration::from_secs(5))
                        {
                            log::warn!(
                                "direct native observation unknown; retaining run state: {error}"
                            );
                            self.last_unknown_log = Some(Instant::now());
                        }
                        ChildObservation::Unknown
                    }
                }
            }
            SlotState::Empty | SlotState::Running(_) | SlotState::Stopping(_) => {
                ChildObservation::Absent
            }
        }
    }

    #[cfg(any(desktop, test))]
    pub(in crate::runtime::proxy) fn running_matches(&self, expected: &RunIdentity) -> bool {
        matches!(&self.state, SlotState::Running(run) if run.identity.same_run(expected))
    }

    pub(in crate::runtime::proxy) fn running_exit_proven(
        &mut self,
        expected: &RunIdentity,
    ) -> bool {
        match &mut self.state {
            SlotState::Running(run) if run.identity.same_run(expected) => {
                matches!(run.try_wait_with(Child::try_wait), Ok(Some(_)))
            }
            SlotState::Empty | SlotState::Running(_) | SlotState::Stopping(_) => false,
        }
    }

    #[cfg(all(desktop, test))]
    pub(in crate::runtime::proxy) fn inject_observation_wait_for_test(
        &mut self,
        wait: ObservationWait,
    ) {
        self.observation_wait = Some(wait);
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn install_running_for_test(&mut self, run: DirectCoreRun) {
        assert!(self.install_running(run).is_ok(), "test slot must be empty");
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn take_running_for_test(&mut self) -> Option<DirectCoreRun> {
        self.take_running_legacy()
            .expect("test cannot extract a Stopping Child")
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn running_for_test(&mut self) -> Option<&mut DirectCoreRun> {
        match &mut self.state {
            SlotState::Running(run) => Some(run),
            SlotState::Empty | SlotState::Stopping(_) => None,
        }
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn is_stopping_for_test(&self) -> bool {
        matches!(&self.state, SlotState::Stopping(_))
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn stopping_run_for_test(
        &mut self,
    ) -> Option<&mut DirectCoreRun> {
        match &mut self.state {
            SlotState::Stopping(custody) => Some(&mut custody.run),
            SlotState::Empty | SlotState::Running(_) => None,
        }
    }

    #[cfg(test)]
    pub(in crate::runtime::proxy) fn stopping_child_for_test(&mut self) -> Option<&mut Child> {
        match &mut self.state {
            SlotState::Stopping(custody) => Some(custody.run.child_for_test()),
            SlotState::Empty | SlotState::Running(_) => None,
        }
    }
}
