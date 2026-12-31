//! Home's view of the existing saved configuration transaction. Only the
//! runtime's private confirmation or recovery receipt can authorize a follow-up.
use std::time::{Duration, Instant};

use polaris_slint_desktop_surface::{
    pages::{PageIntent, PendingIntent},
    ConnectionAction, Dashboard, PendingAction, PendingModel,
};
use slint::{Model, ModelRc, SharedString, VecModel};
use tokio::{runtime::Handle, sync::oneshot};

use super::{
    actions::{self, PageActionError, PendingOperation, PendingReceipt},
    view::{runtime, Owner},
    words,
};
use crate::ui_read::pending::PendingStamp;
use crate::{
    i18n::{self, Lang},
    runtime::{
        proxy::{
            runtime_config::{
                host_effects::HostEffectKind, selector_retirement_session, RuntimeApplyResult,
            },
            PendingChangesSummary, PendingReadback, PendingRestartExpectation, PendingRestartState,
        },
        AppRuntime,
    },
};

mod details;
mod drafts;

#[cfg(desktop)]
use crate::runtime::proxy::runtime_config::host_effects::{effect_accepted, HostRetryOwner};

// Deadline for the UI receipt only. An in-flight startup still owns the lifecycle.
const READY_DEADLINE: Duration = Duration::from_secs(12);

#[derive(Default)]
pub(super) struct PendingView {
    open: bool,
    ticket: u64,
    request: Option<oneshot::Receiver<Completion>>,
    summary: Option<PendingChangesSummary>,
    choice: Option<Choice>,
    draft: drafts::DraftReview,
    restart: Option<(PendingRestartExpectation, Instant)>,
    persistence: Option<String>,
    core: Option<Check>,
    host: Option<Check>,
    status: Option<Status>,
    painted: Option<(u64, Lang, bool, bool)>,
    #[cfg(desktop)]
    takeover_corrected: bool,
    summary_stamp: Option<PendingStamp>,
    #[cfg(desktop)]
    host_retry: Option<HostRetryOwner>,
}

enum Choice {
    Restart {
        token: String,
        keys: Vec<&'static str>,
    },
    Impact {
        token: String,
        keys: Vec<&'static str>,
        blocked: bool,
    },
    Revert(String),
}

enum Completion {
    Draft(drafts::DraftResult),
    Summary(PendingStamp, PendingChangesSummary, Option<String>),
    Apply(Result<PendingReceipt, PageActionError>, bool),
    #[cfg(desktop)]
    Takeover(Result<(PendingReceipt, bool), PageActionError>),
    Revert(bool),
    Listeners(PendingChangesSummary),
}

enum Status {
    ConnectionError(String),
    RestartUnconfirmed,
    RestartRetry {
        generation: u64,
        message: &'static str,
    },
    Text(&'static str, &'static str),
    #[cfg(desktop)]
    Partial(&'static str, Vec<&'static str>),
    Unsaved,
}

/// The view's existing refresh tick drives both independent status reads.
/// A closed/replaced view drops the receivers and never replays the edit.
struct Check {
    owner: PendingReadback,
    due: Option<Instant>,
    response: Option<oneshot::Receiver<RuntimeApplyResult>>,
}

impl Check {
    fn new(owner: PendingReadback, automatic: bool) -> Self {
        Self {
            owner,
            due: automatic.then(|| Instant::now() + Duration::from_secs(2)),
            response: None,
        }
    }

    fn poll(&mut self, runtime: &AppRuntime, executor: &Handle) -> Option<RuntimeApplyResult> {
        if let Some(receiver) = &mut self.response {
            match receiver.try_recv() {
                Err(oneshot::error::TryRecvError::Empty) => return None,
                result => {
                    self.response = None;
                    self.due = Some(Instant::now() + Duration::from_secs(2));
                    return result.ok().filter(|result| self.owner.owns(result));
                }
            }
        }
        if self.due.is_some_and(|at| at <= Instant::now()) {
            let proxy = runtime.proxy.clone();
            let owner = self.owner.clone();
            let (send, receive) = oneshot::channel();
            self.response = Some(receive);
            executor.spawn(async move {
                if !send.is_closed() && owner.current(&proxy) {
                    let _ = send.send(owner.read(&proxy).await);
                }
            });
        }
        None
    }
}

impl PendingView {
    pub(super) fn refresh(&mut self, ui: &Dashboard, owner: &AppRuntime, executor: &Handle) {
        if let Some(request) = self.request.as_mut() {
            let complete = match request.try_recv() {
                Ok(result) => Some(result),
                Err(oneshot::error::TryRecvError::Closed) => Some(Completion::Apply(
                    Err(PageActionError {
                        code: None,
                        message: "No receipt from the pending action owner.".into(),
                    }),
                    false,
                )),
                Err(oneshot::error::TryRecvError::Empty) => None,
            };
            if let Some(complete) = complete {
                self.request = None;
                if !matches!(&complete, Completion::Summary(stamp, ..) if *stamp != PendingStamp::read(owner))
                {
                    self.complete(complete, owner);
                }
                self.changed();
            }
        }
        if let Some((expectation, since)) = self.restart.as_mut() {
            let in_flight = owner.proxy().core_lifecycle_busy();
            let (outcome, generation) = owner.proxy().observe_pending_restart(expectation);
            let elapsed = since.elapsed();
            self.observe_restart(outcome, elapsed, generation, in_flight);
        } else if self
            .retry_generation()
            .is_some_and(|g| g != owner.proxy().core_generation())
        {
            self.status = text("pendingHotConflict");
            self.changed();
        }

        if self.request.is_none() && self.restart.is_none() && self.choice.is_none() {
            for host in [false, true] {
                let slot = if host { &mut self.host } else { &mut self.core };
                let Some(check) = slot.as_mut() else { continue };
                if !check.owner.current(owner.proxy()) {
                    *slot = None;
                    if !host {
                        self.persistence = None;
                    }
                    self.status = text("pendingHotConflict");
                    self.changed();
                } else if let Some(result) = check.poll(owner, executor) {
                    *slot = None;
                    self.accept(result, false);
                    self.changed();
                }
            }
        }

        if self.draft.sync(owner, ui.get_privacy_covered()) {
            if self.restart.is_none()
                && self.retry_generation().is_some()
                && owner.config().has_staged_pending()
            {
                self.status = Some(Status::Unsaved);
            }
            self.changed();
        }
        self.refresh_review(owner, executor, ui.get_privacy_covered());
        let lang = i18n::runtime_lang(Some(owner));
        let live = actions::pending_mutation_allowed(owner);
        let authority = !owner.config().has_staged_pending()
            && (live || (self.retry_generation().is_some() && can_connect(ui, owner)));
        let key = (self.ticket, lang, authority, live);
        if self.painted != Some(key) {
            self.painted = Some(key);
            ui.set_pending_model(self.model(lang, authority, live));
        }
    }

    fn can_dismiss_restart(&self) -> bool {
        matches!(
            self.status,
            Some(Status::RestartUnconfirmed | Status::RestartRetry { .. })
        )
    }

    fn retry_generation(&self) -> Option<u64> {
        match self.status {
            Some(Status::RestartRetry { generation, .. }) => Some(generation),
            _ => None,
        }
    }

    fn observe_restart(
        &mut self,
        outcome: PendingRestartState,
        elapsed: Duration,
        generation: u64,
        in_flight: bool,
    ) {
        use PendingRestartState::*;
        self.status = match outcome {
            Awaiting if elapsed < READY_DEADLINE => {
                self.status = text("pendingReconnectScheduled");
                return;
            }
            Awaiting if in_flight => {
                // Keep following the original claim until the startup settles.
                if !matches!(self.status, Some(Status::RestartUnconfirmed)) {
                    self.status = Some(Status::RestartUnconfirmed);
                    self.changed();
                }
                return;
            }
            Awaiting if self.retry_generation() == Some(generation) => return,
            Failed | Awaiting => Some(Status::RestartRetry {
                generation,
                message: if outcome == Failed {
                    "pendingApplyFailed"
                } else {
                    "pendingHotUnconfirmed"
                },
            }),
            Ready => text("pendingNativeSavedActive"),
            Superseded => text("pendingHotConflict"),
        };
        // A UI timeout permits a retry but never settles the original request.
        // Keep observing its exact receipt until it settles or the user acts.
        if outcome != Awaiting {
            self.restart = None;
        }
        self.changed();
    }

    fn refresh_review(&mut self, owner: &AppRuntime, executor: &Handle, covered: bool) {
        // An empty diff after teardown is not a restart receipt. Don't queue
        // another summary in front of the user's explicit retry.
        if !self.open || covered || self.retry_generation().is_some() {
            return;
        }
        #[cfg(desktop)]
        {
            let retry = owner.proxy().host_retry_offer();
            if self.host_retry != retry {
                self.host_retry = retry;
                self.changed();
            }
        }
        if self.request.is_some() || self.restart.is_some() || self.choice.is_some() {
            return;
        }
        let stamp = PendingStamp::read(owner);
        if self.summary_stamp != Some(stamp) {
            self.summary_stamp = Some(stamp);
            self.summary = None;
            let proxy = owner.proxy.clone();
            self.queue_completion(executor, async move {
                Completion::Summary(
                    stamp,
                    proxy.pending_changes(),
                    proxy.persistence_retry_offer(),
                )
            });
            self.changed();
        }
    }

    #[cfg(desktop)]
    pub(super) fn apply_confirmed_takeover(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        services: &super::services::Services,
        request: actions::ConfirmedTakeover,
    ) {
        if ui.get_privacy_covered() {
            return;
        }
        self.open = true;
        if self.request.is_none() && self.restart.is_none() && self.choice.is_none() {
            self.takeover_corrected = false;
            self.status = text("pendingApplying");
            self.summary = None;
            let services = services.clone();
            self.queue(owner, executor, async move |owner| {
                Completion::Takeover(
                    Box::pin(actions::apply_confirmed_takeover(
                        &runtime(&owner),
                        &services,
                        request,
                    ))
                    .await,
                )
            });
        }
        self.changed();
        self.refresh(ui, &runtime(owner), executor);
    }

    pub(super) fn connect_with_edits(&mut self, ui: &Dashboard, owner: &Owner, executor: &Handle) {
        self.draft.sync(&runtime(owner), ui.get_privacy_covered());
        self.save_before(owner, executor, drafts::AfterSave::Connect);
        self.changed();
        self.refresh(ui, &runtime(owner), executor);
    }

    pub(super) fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        intent: PendingIntent,
    ) {
        let state = runtime(owner);
        if ui.get_privacy_covered()
            || self.request.is_some()
            || !intent.ticket.is_empty() && intent.ticket.parse::<u64>().ok() != Some(self.ticket)
        {
            return;
        }
        if intent.action == PendingAction::Cancel {
            self.draft.cancel();
            self.open = false;
            if self.can_dismiss_restart() {
                // Cancel dismisses the UI receipt, not the running lifecycle operation.
                self.restart = None;
                self.status = None;
            }
            #[cfg(desktop)]
            {
                self.takeover_corrected = false;
            }
            let cancel = match self.choice.take() {
                Some(Choice::Restart { token, .. }) => Some(PendingOperation::CancelRestart(token)),
                Some(Choice::Impact { token, .. }) => Some(PendingOperation::CancelImpact(token)),
                _ => None,
            };
            if let Some(cancel) = cancel {
                self.run(owner, executor, cancel, false);
            }
            self.changed();
            self.refresh(ui, &state, executor);
            return;
        }
        if self.open && intent.action == PendingAction::Apply && !intent.ticket.is_empty() {
            if let Some(generation) = self.retry_generation() {
                if generation != state.proxy().core_generation() {
                    self.status = text("pendingHotConflict");
                } else if state.config().has_staged_pending() {
                    self.status = Some(Status::Unsaved);
                } else if actions::pending_mutation_allowed(&state) {
                    self.run(owner, executor, PendingOperation::apply(&state), false);
                } else if can_connect(ui, &state) {
                    self.status = text("pendingApplying");
                    self.queue(owner, executor, async move |owner| {
                        let state = runtime(&owner);
                        if state.proxy().core_generation() != generation
                            || state.proxy().core_lifecycle_busy()
                        {
                            return Completion::Draft(drafts::DraftResult::Failed(
                                crate::commands::config::StagedSettingsError::Conflict,
                            ));
                        }
                        Completion::Draft(drafts::DraftResult::Connection(
                            Box::pin(actions::dispatch(&state, PageIntent::Connect))
                                .await
                                .map(|_| ()),
                        ))
                    });
                } else {
                    return;
                }
                self.restart = None;
                self.changed();
                self.refresh(ui, &state, executor);
                return;
            }
        }
        if self.draft_intent(&intent, owner, executor) {
            self.changed();
            self.refresh(ui, &state, executor);
            return;
        }
        let actionable = actions::pending_mutation_allowed(&state)
            && (intent.action == PendingAction::RetryPersistence
                || !state.config().has_staged_pending());
        if intent.action == PendingAction::Review {
            self.open = true;
            if self.restart.is_none() && self.choice.is_none() && self.retry_generation().is_none()
            {
                self.status = None;
                self.summary_stamp = None;
            }
        } else if !actionable
            && !matches!(
                intent.action,
                PendingAction::CheckHost | PendingAction::CheckNative
            )
        {
            self.open = true;
            self.status = if state.config().has_staged_pending() {
                Some(Status::Unsaved)
            } else {
                text("pendingHotUnconfirmed")
            };
        } else if self.restart.is_none() {
            self.open = true;
            match intent.action {
                PendingAction::Apply if self.choice.is_none() => {
                    let apply = PendingOperation::apply(&state);
                    self.summary = None;
                    // The review card has a ticket. The inline action has no open review.
                    if !intent.ticket.is_empty()
                        && self.summary_stamp != Some(PendingStamp::read(&state))
                    {
                        self.status = text("pendingHotConflict");
                    } else {
                        self.run(owner, executor, apply, false);
                    }
                }
                PendingAction::Revert if self.choice.is_none() => {
                    if let Some(token) = self
                        .summary
                        .as_ref()
                        .and_then(|summary| summary.saved_settings_revert_token.clone())
                    {
                        self.choice = Some(Choice::Revert(token));
                        self.status = None;
                    }
                }
                PendingAction::Confirm => match self.choice.take() {
                    Some(Choice::Restart { token, .. }) => {
                        self.run(
                            owner,
                            executor,
                            PendingOperation::ConfirmRestart(token),
                            true,
                        );
                    }
                    Some(Choice::Impact {
                        token,
                        blocked: false,
                        ..
                    }) => {
                        self.run(
                            owner,
                            executor,
                            PendingOperation::ConfirmImpact(token),
                            false,
                        );
                    }
                    Some(Choice::Revert(token)) => {
                        self.queue(owner, executor, async move |owner| {
                            Completion::Revert(
                                actions::revert_saved(&runtime(&owner), &token).await,
                            )
                        })
                    }
                    other => self.choice = other,
                },
                PendingAction::RetryPersistence if self.choice.is_none() => {
                    if let Some(id) = self.persistence.clone() {
                        self.run(
                            owner,
                            executor,
                            PendingOperation::RetryPersistence(id),
                            false,
                        );
                    }
                }
                PendingAction::CheckHost if self.choice.is_none() => {
                    if let Some(check) = self.host.as_mut() {
                        check.due = Some(Instant::now());
                    }
                }
                #[cfg(desktop)]
                PendingAction::ReviewHost if self.choice.is_none() => {
                    if let Some(retry) = self.host_retry.clone() {
                        self.run(owner, executor, PendingOperation::ReviewHost(retry), false);
                    }
                }
                PendingAction::CheckNative if self.choice.is_none() => {
                    if let Some(summary) = self
                        .summary
                        .as_ref()
                        .filter(|s| !s.native_retirements.is_empty())
                    {
                        let displayed = summary.native_retirements.clone();
                        self.queue(owner, executor, async move |owner| {
                            let state = runtime(&owner);
                            Completion::Listeners(
                                state.proxy.check_pending_listeners(&displayed).await,
                            )
                        });
                    }
                }
                _ => {}
            }
        }
        self.changed();
        self.refresh(ui, &state, executor);
    }

    fn queue<F>(&mut self, owner: &Owner, executor: &Handle, action: impl FnOnce(Owner) -> F)
    where
        F: std::future::Future<Output = Completion> + Send + 'static,
    {
        self.queue_completion(executor, action(owner.clone()));
    }

    fn queue_completion(
        &mut self,
        executor: &Handle,
        work: impl std::future::Future<Output = Completion> + Send + 'static,
    ) {
        let (send, receive) = oneshot::channel();
        self.request = Some(receive);
        executor.spawn(async move {
            let _ = send.send(work.await);
        });
    }

    fn run(
        &mut self,
        owner: &Owner,
        executor: &Handle,
        operation: PendingOperation,
        restart: bool,
    ) {
        if matches!(
            &operation,
            PendingOperation::Apply(_)
                | PendingOperation::ConfirmRestart(_)
                | PendingOperation::ConfirmImpact(_)
        ) {
            self.status = text("pendingApplying");
        }
        self.queue(owner, executor, async move |owner| {
            Completion::Apply(
                Box::pin(actions::apply_pending(&runtime(&owner), operation)).await,
                restart,
            )
        });
    }

    fn complete(&mut self, receipt: Completion, owner: &AppRuntime) {
        if !matches!(&receipt, Completion::Summary(..)) {
            self.summary_stamp = None;
        }
        match receipt {
            Completion::Draft(result) => self.finish_draft(result, owner),
            Completion::Summary(_, summary, persistence) => {
                self.persistence = persistence;
                self.summary = Some(summary);
            }
            Completion::Apply(Ok((receipt, restart)), expected_restart) => {
                if let Some(expectation) = restart {
                    self.core = None;
                    self.host = None;
                    self.persistence = None;
                    self.restart = Some((expectation, Instant::now()));
                    self.summary = None;
                } else {
                    self.accept(receipt, expected_restart);
                }
            }
            #[cfg(desktop)]
            Completion::Takeover(result) => match result {
                Ok((receipt, corrected)) => {
                    self.takeover_corrected = corrected;
                    self.complete(Completion::Apply(Ok(receipt), false), owner);
                }
                Err(error) if error.code.as_deref() == Some("CONFIG_TAKEOVER_CONFLICT") => {
                    self.status = text("pendingHotConflict");
                }
                Err(error) if error.code.is_none() => {
                    self.status = text("pendingApplyFailed");
                }
                Err(error) => self.complete(Completion::Apply(Err(error), false), owner),
            },
            Completion::Apply(Err(error), _) => {
                self.status = if error.code.as_deref() == Some("UNSAVED_CONFIG_CHANGES") {
                    Some(Status::Unsaved)
                } else {
                    text("pendingHotUnconfirmed")
                };
            }
            Completion::Revert(reverted) => {
                self.summary = None;
                self.status = if reverted {
                    text("pendingRevertedOne")
                } else {
                    text("pendingHotConflict")
                };
            }
            Completion::Listeners(summary) => {
                self.status = (!summary.native_retirements.is_empty())
                    .then_some(Status::Text("home", "pendingNativeCleanupUnknown"));
                self.summary = Some(summary);
            }
        }
    }

    fn accept(&mut self, receipt: RuntimeApplyResult, expected_restart: bool) {
        let transaction = receipt
            .persistence_transaction_id
            .as_ref()
            .or(receipt.transaction_id.as_ref());
        if let Some(id) = transaction.filter(|_| receipt.persistence_retryable == Some(true)) {
            self.persistence = Some(id.clone());
        } else if receipt.configuration_durable == Some(true)
            && transaction.is_some()
            && transaction == self.persistence.as_ref()
        {
            self.persistence = None;
        }
        if let Some(readback) = PendingReadback::core(&receipt) {
            if self
                .core
                .as_ref()
                .is_none_or(|check| check.owner != readback)
            {
                self.core = Some(Check::new(readback, true));
            }
        } else if self
            .core
            .as_ref()
            .is_some_and(|check| check.owner.owns(&receipt))
        {
            self.core = None;
        }
        if matches!(receipt.status, "hostEffectsPending" | "hostEffectsFailed") {
            if let Some(owner) = PendingReadback::host(&receipt) {
                let automatic = receipt.status == "hostEffectsPending";
                if self
                    .host
                    .as_ref()
                    .is_none_or(|check| check.owner != owner || check.due.is_some() != automatic)
                {
                    self.host = Some(Check::new(owner, automatic));
                }
            }
        } else if self
            .host
            .as_ref()
            .is_some_and(|check| check.owner.owns(&receipt))
        {
            self.host = None;
        }

        #[cfg(desktop)]
        if let Some(partial) = desktop_partial(&receipt) {
            self.status = Some(partial);
            self.summary_stamp = None;
            return;
        }
        match receipt.status {
            "restartRequired" => {
                let keys = restart_keys(&receipt);
                self.choice = receipt
                    .restart_confirmation
                    .filter(|token| !token.is_empty())
                    .map(|token| Choice::Restart { token, keys });
                self.status = self
                    .choice
                    .is_none()
                    .then_some(Status::Text("home", "pendingHotUnconfirmed"));
            }
            "impactConfirmationRequired" => {
                let (keys, blocked) = impact_keys(&receipt);
                self.choice = receipt
                    .impact_confirmation
                    .filter(|token| !token.is_empty())
                    .map(|token| Choice::Impact {
                        token,
                        keys,
                        blocked,
                    });
                self.status = self
                    .choice
                    .is_none()
                    .then_some(Status::Text("home", "pendingHotUnconfirmed"));
            }
            "hotApplied"
                if receipt.ok
                    && !expected_restart
                    && receipt.configuration_durable != Some(false) =>
            {
                self.summary = None;
                self.status = text("pendingNativeSavedActive");
            }
            "hotDurabilityPending" => self.status = text("pendingHotDurabilityPending"),
            "hostEffectsPending" => self.status = text("pendingHostEffectsPending"),
            "hostEffectsFailed" => self.status = text("pendingHostEffectsFailed"),
            "nativeCleanupUnknown" => self.status = text("pendingNativeCleanupUnknown"),
            "rejected" | "unconfirmed" => {
                let has = |code| receipt.reasons.iter().any(|reason| reason.code == code);
                self.status = text(
                    match (has("TUN_RESTORATION_INCOMPLETE"), has("TUN_SESSIONS_RESET")) {
                        (true, true) => "pendingTunRestoreAndReset",
                        (true, false) => "pendingTunRestore",
                        (false, true) => "pendingTunReset",
                        _ if receipt.status == "rejected" => "pendingHotRejected",
                        _ => "pendingHotUnconfirmed",
                    },
                );
            }
            "conflict" | "superseded" => self.status = text("pendingHotConflict"),
            "blockedByStaged" => self.status = Some(Status::Unsaved),
            "cancelled" => self.status = None,
            "deferred" => {
                // The runtime owns the retry. Leave the stamped banner to track the
                // remaining diff instead of pinning a stale message over it.
                self.open = false;
                self.summary = None;
                self.status = None;
            }
            "skipped" => self.status = text("pendingBarConfigOnly"),
            // A restart counts as applied only through its terminal receipt.
            _ => self.status = text("pendingHotUnconfirmed"),
        }
    }

    fn changed(&mut self) {
        self.ticket = self.ticket.wrapping_add(1);
    }

    fn model(&self, lang: Lang, authority: bool, live: bool) -> PendingModel {
        let word = |section, key| SharedString::from(words(lang, section, key));
        let mut heading = word("home", "pendingBarConfigOnly");
        let mut details = Vec::new();
        let mut confirm = word("common", "confirm");
        let mut cancel = if self.can_dismiss_restart() {
            word("home", "pendingIgnoreBtn")
        } else {
            word("common", "close")
        };
        let mut message = match self.status {
            Some(Status::RestartUnconfirmed) => word("home", "pendingHotUnconfirmed"),
            Some(Status::ConnectionError(ref message)) => message.as_str().into(),
            Some(Status::RestartRetry { message, .. }) => word("home", message),
            Some(Status::Text("home", key @ ("pendingApplying" | "pendingReconnectScheduled"))) => {
                let count = self.draft.field_count();
                if count == 0 {
                    word("home", key)
                } else {
                    let key = if key == "pendingApplying" {
                        "pendingApplyingWithStaged"
                    } else {
                        "pendingReconnectScheduledWithStaged"
                    };
                    word("home", key)
                        .replace("{{count}}", &count.to_string())
                        .into()
                }
            }
            Some(Status::Text(section, key)) => word(section, key),
            #[cfg(desktop)]
            Some(Status::Partial(key, ref items)) => {
                details.extend(items.iter().map(|key| word("home", key)));
                word("home", key)
            }
            Some(Status::Unsaved) => i18n::t(lang, i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES).into(),
            None if self.persistence.is_some() => word("home", "pendingHotDurabilityPending"),
            None => "".into(),
        };
        match &self.choice {
            Some(Choice::Restart { keys, .. }) => {
                heading = word("home", "restartApplyTitle");
                message = word("home", "restartApplyDescription");
                confirm = word("home", "restartApplyConfirm");
                cancel = word("home", "restartApplyKeepConnection");
                details.extend(keys.iter().map(|key| word("home", key)));
            }
            Some(Choice::Impact { keys, blocked, .. }) => {
                heading = word("home", "impactApplyTitle");
                message = word("home", "impactApplyDescription");
                confirm = word("home", "impactApplyConfirm");
                cancel = word("common", "cancel");
                details.extend(keys.iter().map(|key| word("home", key)));
                if *blocked {
                    details.push(word("home", "impactApplyUnknown"));
                }
                details.push(word("home", "impactApplySavedPending"));
            }
            Some(Choice::Revert(_)) => {
                heading = word("home", "pendingRevertSavedSettings");
                message = revert_message(lang).into();
                cancel = word("common", "cancel");
            }
            None => {
                if let Some(summary) = &self.summary {
                    for (key, count) in [
                        ("pendingRulesAdded", summary.added.len()),
                        ("pendingRulesModified", summary.modified.len()),
                        ("pendingRulesRemoved", summary.removed.len()),
                    ] {
                        if count != 0 {
                            let value =
                                words(lang, "home", key).replace("{{n}}", &count.to_string());
                            details.push(value.into());
                        }
                    }
                    details::append(lang, summary, &mut details);
                    if !summary.native_retirements.is_empty() {
                        details.push(word("home", "pendingNativeCleanupDetail"));
                    }
                }
            }
        }
        if self.choice.is_some() && !authority {
            if let Some(Status::Unsaved) = self.status {
                details.push(i18n::t(lang, i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES).into());
            } else {
                details.push(word("home", "pendingHotConflict"));
            }
        }
        #[cfg(desktop)]
        if self.takeover_corrected {
            if let Some(message) =
                super::locale_catalog(lang)["settings"]["proxyMode"]["fakeIpAutoEnabled"].as_str()
            {
                details.push(message.into());
            }
        }
        let busy = self.request.is_some();
        let action_ready = self.choice.is_none() && self.restart.is_none() && !busy;
        #[cfg(desktop)]
        let can_review_host = action_ready && authority && self.host_retry.is_some();
        #[cfg(not(desktop))]
        let can_review_host = false;
        let retry = self.retry_generation().is_some() && authority;
        let can_apply = self.choice.is_none()
            && !busy
            && authority
            && (retry || (self.restart.is_none() && self.summary.as_ref().is_some_and(saved_work)))
            && (self.persistence.is_none() || self.summary.as_ref().is_some_and(has_saved_diff));
        #[cfg(desktop)]
        let can_apply = can_apply
            && (self.host.is_none() && self.host_retry.is_none()
                || self.summary.as_ref().is_some_and(has_saved_diff));
        let mut model = PendingModel {
            open: self.open,
            busy,
            tracking_restart: self.restart.is_some() || self.retry_generation().is_some(),
            can_apply,
            can_revert: action_ready
                && authority
                && self
                    .summary
                    .as_ref()
                    .is_some_and(|summary| summary.saved_settings_revert_token.is_some()),
            can_confirm: authority
                && !busy
                && self
                    .choice
                    .as_ref()
                    .is_some_and(|choice| !matches!(choice, Choice::Impact { blocked: true, .. })),
            can_retry_persistence: action_ready && live && self.persistence.is_some(),
            can_check_host: action_ready && !can_review_host && self.host.is_some(),
            can_review_host,
            can_check_native: action_ready
                && self
                    .summary
                    .as_ref()
                    .is_some_and(|s| !s.native_retirements.is_empty()),
            ticket: self.ticket.to_string().into(),
            heading,
            message,
            confirm,
            cancel,
            details: ModelRc::new(VecModel::from(details)),
            apply: if retry && !live {
                word("mobileHome", "connect")
            } else {
                word(
                    "home",
                    if retry {
                        "pendingRetryBtn"
                    } else {
                        "pendingApplyBtn"
                    },
                )
            },
            revert: word("home", "pendingRevertSavedSettings"),
            retry_persistence: word("home", "pendingRetryPersistenceBtn"),
            check_host: word("home", "pendingCheckHostBtn"),
            review_host: word("home", "pendingRetryHostBtn"),
            check_native: word("home", "pendingCheckNativeBtn"),
            review: word("home", "pendingDetailTipStaged"),
            ..Default::default()
        };
        if self.choice.is_none() && self.restart.is_none() {
            self.draft.project(lang, &mut model, live);
            model.readonly_close = self.open
                && !busy
                && !model.can_apply
                && !model.can_revert
                && !model.can_confirm
                && !model.resolving
                && !model.can_retry_persistence
                && !model.can_check_host
                && !model.can_review_host
                && !model.can_check_native
                && !model.can_discard
                && model.save.is_empty()
                && model.draft_rows.row_count() == 0;
        }
        model
    }
}

fn has_saved_diff(summary: &PendingChangesSummary) -> bool {
    !summary.added.is_empty()
        || !summary.modified.is_empty()
        || !summary.removed.is_empty()
        || !summary.config_changes.is_empty()
}

#[cfg(desktop)]
fn desktop_partial(receipt: &RuntimeApplyResult) -> Option<Status> {
    let committed = receipt.core_state == Some("committed");
    let key = match receipt.status {
        "hostEffectsPending" if committed => "pendingHostCoreCommitted",
        "hostEffectsPending" => "pendingHostEffectsPending",
        "hostEffectsFailed" if committed => "pendingHostCoreCommittedFailed",
        "hostEffectsFailed" => "pendingHostEffectsFailed",
        "nativeCleanupUnknown" => "pendingNativeCleanupUnknown",
        "hotApplied" | "applied" if receipt.pending_apply => "pendingBarConfigOnly",
        _ => return None,
    };
    let mut details = Vec::new();
    if matches!(receipt.status, "hostEffectsPending" | "hostEffectsFailed") {
        details.push(match (receipt.configuration_durable, receipt.status) {
            (Some(false), _) => "pendingHostAndDurabilityPending",
            (_, "hostEffectsPending") => "pendingHostWaitDetail",
            _ => "pendingHostFailedDetail",
        });
    } else {
        if committed {
            details.push("pendingNativeActive");
        }
        if receipt.configuration_durable == Some(false) {
            details.push("pendingNativeSaveUnconfirmed");
        }
        if !receipt.host_effects.is_empty()
            && receipt.status == "nativeCleanupUnknown"
            && receipt.host_effects.iter().all(effect_accepted)
        {
            details.push("pendingNativeHostSettled");
        }
    }
    Some(Status::Partial(key, details))
}

fn saved_work(summary: &PendingChangesSummary) -> bool {
    summary.pending_apply && (summary.native_retirements.is_empty() || has_saved_diff(summary))
}

fn text(key: &'static str) -> Option<Status> {
    Some(Status::Text("home", key))
}

fn can_connect(ui: &Dashboard, owner: &AppRuntime) -> bool {
    ui.get_home_actions().connection == ConnectionAction::Connect
        && !owner.proxy().core_running()
        && !owner.proxy().core_lifecycle_busy()
}

fn restart_keys(receipt: &RuntimeApplyResult) -> Vec<&'static str> {
    let mut keys = Vec::new();
    for reason in receipt.reasons.iter().take(32) {
        let key = match reason.code {
            "regenerationOwnerRequiresRestart" => "restartApplyPersistenceOwner",
            "unsupportedCore" => "restartApplyUnsupportedCore",
            "HOST_CARRIER_TRANSITION_REQUIRES_RESTART" => "restartApplyTun",
            "hostEffectsRequireRestart" | "HOST_DNS_TAKEOVER_UNSUPPORTED" => {
                "restartApplyHostEffects"
            }
            _ => "restartApplyStructural",
        };
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        keys.push("restartApplyStructural");
    }
    keys
}

fn impact_keys(receipt: &RuntimeApplyResult) -> (Vec<&'static str>, bool) {
    let mut keys = Vec::new();
    let mut blocked = receipt.core_impacts.is_empty() && receipt.host_effect_previews.is_empty();
    let mut add = |key| {
        if !keys.contains(&key) {
            keys.push(key);
        }
    };
    for impact in &receipt.core_impacts {
        if !matches!(impact.update_class, 1..=3)
            || impact.affected_session_classes.is_empty()
            || impact.update_class == 1 && impact.reconnect_required
        {
            blocked = true;
        }
        let mut connection_scope = false;
        for class in &impact.affected_session_classes {
            let Some((key, affects_connections)) = disclosed_session(class) else {
                blocked = true;
                continue;
            };
            add(key);
            if matches!(key, "impactApplyTunTcpReset" | "impactApplyTunUdpReset") {
                add("impactApplyTunRollback");
            }
            connection_scope |= affects_connections;
        }
        if (impact.reconnect_required || impact.update_class == 3) && !connection_scope {
            blocked = true;
        }
    }
    for effect in &receipt.host_effect_previews {
        add(match effect.kind {
            HostEffectKind::Dns => "impactApplyDns",
            HostEffectKind::SystemProxy => "impactApplyProxy",
        });
    }
    (keys, blocked)
}

fn disclosed_session(class: &str) -> Option<(&'static str, bool)> {
    Some(match class {
        "existing TUN TCP flows" => ("impactApplyTunTcpReset", true),
        "existing TUN UDP associations" => ("impactApplyTunUdpReset", true),
        "changed ingress admissions" => ("impactApplyListenerAdmissions", true),
        "affected UDP associations" => ("impactApplyListenerUdp", true),
        "dependent listener handoff" => ("impactApplyListenerHandoff", true),
        "API streams on the replaced ingress" | "api_generation_handoff_v1" => {
            ("impactApplyApiStreams", true)
        }
        "dashboard updater" => ("impactApplyDashboard", true),
        "connections using the changed OpenConnect endpoint" => ("impactApplyOpenConnect", true),
        "connections using the changed VPN endpoint" => ("impactApplyVpnEndpoint", true),
        "connections using the changed Tor outbound" => ("impactApplyTor", true),
        class if selector_retirement_session(class) => ("impactApplySelector", false),
        "new admissions" => ("impactApplyNewAdmissions", false),
        "log emissions" => ("impactApplyLogEmissions", false),
        "new TLS admissions" | "captured provider consumers" => ("impactApplyTlsConsumers", false),
        "new clock consumers" => ("impactApplyClockConsumers", false),
        _ => return None,
    })
}

fn revert_message(lang: Lang) -> &'static str {
    match lang {
        Lang::ZhCN => "撤回已保存但尚未应用的可撤回设置。当前连接继续运行。",
        Lang::ZhTW => "撤回已儲存但尚未套用的可復原設定。目前連線將繼續運作。",
        Lang::EnUS => "Revert the saved settings that can be restored without changing the current connection.",
        Lang::Ru => "Отмените сохранённые настройки, которые можно восстановить без прерывания текущего подключения.",
        Lang::Fa => "تنظیمات ذخیره‌شده‌ای را که بدون تغییر اتصال فعلی بازگشت‌پذیرند، برگردانید.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_action_uses_a_complete_label_in_each_locale() {
        for lang in [Lang::ZhCN, Lang::ZhTW, Lang::EnUS, Lang::Ru, Lang::Fa] {
            let model = PendingView::default().model(lang, false, false);
            assert!(!model.review.is_empty() && !model.review.contains("{{"));
        }
    }

    #[test]
    fn scheduled_reconnect_waits_for_a_terminal_receipt() {
        use PendingRestartState::*;

        let mut view = PendingView {
            open: true,
            restart: Some((
                PendingRestartExpectation::scheduled_for_test(8, 6),
                Instant::now(),
            )),
            ..Default::default()
        };
        view.observe_restart(Awaiting, Duration::from_secs(11), 7, true);
        assert!(matches!(
            view.status,
            Some(Status::Text(_, "pendingReconnectScheduled"))
        ));
        assert!(!view.can_dismiss_restart());
        view.observe_restart(Awaiting, Duration::from_secs(12), 7, true);
        let timed_out = view.model(Lang::EnUS, true, true);
        assert_eq!(
            timed_out.message.as_str(),
            words(Lang::EnUS, "home", "pendingHotUnconfirmed")
        );
        assert_eq!(
            timed_out.cancel.as_str(),
            words(Lang::EnUS, "home", "pendingIgnoreBtn")
        );
        assert!(!timed_out.can_apply);
        assert_eq!(view.retry_generation(), None);
        assert!(view.restart.is_some());
        view.observe_restart(Awaiting, Duration::from_secs(13), 7, false);
        assert!(view.restart.is_some());
        assert!(view.model(Lang::EnUS, true, true).can_apply);
        let ticket = view.ticket;
        view.observe_restart(Awaiting, Duration::from_secs(14), 7, false);
        assert_eq!(view.ticket, ticket);
        view.observe_restart(Ready, Duration::from_secs(15), 7, false);
        assert!(view.restart.is_none());
        assert!(!view.can_dismiss_restart());
        assert!(matches!(
            view.status,
            Some(Status::Text(_, "pendingNativeSavedActive"))
        ));
        assert_eq!(view.retry_generation(), None);
        view.observe_restart(Superseded, Duration::from_secs(13), 8, false);
        assert!(matches!(
            view.status,
            Some(Status::Text(_, "pendingHotConflict"))
        ));
        assert_eq!(view.retry_generation(), None);
    }

    #[test]
    fn empty_diff_keeps_early_restart_failure_or_timeout_actionable() {
        use PendingRestartState::*;
        for (outcome, elapsed, key) in [
            (Failed, Duration::ZERO, "pendingApplyFailed"),
            (Awaiting, Duration::from_secs(12), "pendingHotUnconfirmed"),
        ] {
            let mut view = PendingView {
                open: true,
                ..Default::default()
            };
            view.observe_restart(outcome, elapsed, 7, false);
            assert_eq!(view.retry_generation(), Some(7));
            assert!(view.request.is_none());
            assert!(!view.model(Lang::EnUS, false, false).can_apply);
            let stopped = view.model(Lang::EnUS, true, false);
            assert!(stopped.tracking_restart);
            assert!(stopped.open && stopped.can_apply && !stopped.readonly_close);
            assert_eq!(stopped.message.as_str(), words(Lang::EnUS, "home", key));
            assert_eq!(
                stopped.apply.as_str(),
                words(Lang::EnUS, "mobileHome", "connect")
            );
            view.summary = Some(PendingChangesSummary {
                added: vec![],
                removed: vec![],
                modified: vec![],
                config_changes: vec![],
                restart_deferred: false,
                pending_apply: false,
                saved_settings_revert_token: None,
                saved_settings_revert_busy: false,
                native_retirements: vec![],
            });
            let live = view.model(Lang::EnUS, true, true);
            assert_eq!(live.message, stopped.message);
            assert!(live.can_apply && !live.readonly_close);
            assert_eq!(
                live.apply.as_str(),
                words(Lang::EnUS, "home", "pendingRetryBtn")
            );
        }
    }
}
