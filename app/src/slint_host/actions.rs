use polaris_application_ui::window_theme::SavedWindowTheme;
use polaris_slint_desktop_surface::{pages::PageIntent, AppearanceTheme};

use crate::commands::config::{self, RuntimeAppearancePatch};
use crate::commands::proxy::{self, RuntimeProxyStartIntent};
use crate::commands::server::{self, ServerSwitchReceipt};
use crate::commands::speedtest;
use crate::events::channel::{EVENT_SPEED_TEST_DONE, EVENT_SPEED_TEST_PROGRESS};
use crate::i18n::{self, Lang};
use crate::response::ApiResponse;
use crate::runtime::measurement_ledger::display::native::{self, MeasurementSnapshot};
use crate::runtime::proxy::runtime_config::{RuntimeApplyResult, StagedSaveOwner};
use crate::runtime::proxy::{ExitSelectionSource, PendingApplyAction};
use crate::runtime::AppRuntime;

pub(crate) enum PageActionReceipt {
    // The original command can return successfully after yielding to a newer
    // operation. The host reads the runtime lifecycle to present readiness.
    ConnectReturned,
    StopReturned,
    Pending(Box<RuntimeApplyResult>),
    AppearanceSaved,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManualMeasurementReceipt {
    pub(crate) run_id: String,
    pub(crate) outcome: MeasurementOutcome,
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) results: std::collections::BTreeMap<String, i64>,
    #[serde(default)]
    pub(crate) not_in_pool: Vec<String>,
    #[serde(default)]
    pub(crate) ts_not_ready: Vec<String>,
    #[serde(default)]
    pub(crate) system_interface_blocked: Vec<String>,
    #[serde(default)]
    pub(crate) dirty: Vec<String>,
}

impl ManualMeasurementReceipt {
    pub(crate) fn from_response(data: serde_json::Value) -> Option<Self> {
        let receipt: Self = serde_json::from_value(data).ok()?;
        receipt.run_id.parse::<u64>().ok().filter(|id| *id > 0)?;
        Some(receipt)
    }
}

#[derive(Default)]
pub(crate) enum MeasurementProgress {
    #[default]
    Preparing,
    Connecting,
    WaitingForReady,
    Counts {
        tested: u64,
        total: u64,
        ok: u64,
        reason: Option<String>,
        done: Option<MeasurementDone>,
    },
}

pub(crate) struct MeasurementDone {
    pub(crate) run_id: String,
    pub(crate) interrupted: bool,
    #[cfg(desktop)]
    pub(crate) server_ids: Vec<String>,
    pub(crate) pending: Vec<String>,
}

impl MeasurementProgress {
    pub(crate) fn from_event(event: &str, payload: &serde_json::Value) -> Option<Self> {
        if event != EVENT_SPEED_TEST_PROGRESS && event != EVENT_SPEED_TEST_DONE {
            return None;
        }
        if let (Some(tested), Some(total), Some(ok)) = (
            payload["tested"].as_u64(),
            payload["total"].as_u64(),
            payload["ok"].as_u64(),
        ) {
            if tested <= total && ok <= tested {
                return Some(Self::Counts {
                    tested,
                    total,
                    ok,
                    reason: payload["reason"].as_str().map(str::to_owned),
                    done: if event == EVENT_SPEED_TEST_DONE {
                        let ids = |key: &str| {
                            payload[key]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(serde_json::Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        };
                        Some(MeasurementDone {
                            run_id: payload["runId"].as_str()?.to_owned(),
                            interrupted: payload["outcome"] == "interrupted",
                            #[cfg(desktop)]
                            server_ids: ids("serverIds"),
                            pending: ids("pending"),
                        })
                    } else {
                        None
                    },
                });
            }
            return None;
        }
        match payload["phase"].as_str()? {
            "preparingConnection" => Some(Self::Connecting),
            "waitingForReady" => Some(Self::WaitingForReady),
            _ => None,
        }
    }
}

#[cfg(test)]
mod measurement_progress_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn authoritative_counts_and_terminal_pending_survive_the_measurement_feed() {
        let frame = json!({"runId":"7", "outcome":"interrupted", "tested":2, "ok":1, "total":3,
            "serverIds":["one", "two", "unmeasured"], "pending":["unmeasured"]});
        assert!(
            matches!(MeasurementProgress::from_event(EVENT_SPEED_TEST_DONE, &frame),
            Some(MeasurementProgress::Counts { tested: 2, total: 3, ok: 1, done: Some(done), .. })
            if done.interrupted && done.run_id == "7" && done.pending == ["unmeasured"])
        );
        assert!(MeasurementProgress::from_event("other", &frame).is_none());
        assert!(MeasurementProgress::from_event(
            EVENT_SPEED_TEST_PROGRESS,
            &json!({"runId":"7", "phase":"ended"})
        )
        .is_none());
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MeasurementOutcome {
    Completed,
    Interrupted,
}

#[derive(Debug)]
pub(crate) struct PageActionError {
    pub(crate) code: Option<String>,
    pub(crate) message: String,
}

impl PageActionError {
    fn coded(code: &str, message: &str) -> Self {
        Self {
            code: Some(code.into()),
            message: message.into(),
        }
    }

    #[cfg(desktop)]
    fn message(message: String) -> Self {
        Self {
            code: None,
            message,
        }
    }
}

impl std::fmt::Display for PageActionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

fn accepted<T>(owner: &AppRuntime, reply: ApiResponse<T>) -> Result<Option<T>, PageActionError> {
    if reply.success {
        return Ok(reply.data);
    }
    Err(PageActionError {
        code: reply.code,
        message: reply.error.unwrap_or_else(|| {
            i18n::t(
                i18n::runtime_lang(Some(owner)),
                i18n::key::NATIVE_UNKNOWN_ERROR,
            )
        }),
    })
}

/// A saved auto group is not a promise about the current TCP or UDP leaf.
pub(crate) async fn select_auto_scope(
    owner: &AppRuntime,
    target: polaris_config_engine::user_config::auto_select::AutoSelectTarget,
    lang: Lang,
) -> Result<&'static str, &'static str> {
    let label = |key| super::words(lang, "autoSelect", key);
    let status = owner
        .proxy
        .native_auto_select_default(target.clone())
        .await
        .map_err(|error| {
            super::locale_catalog(lang)["autoSelect"]["error"][error.as_str()]
                .as_str()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| label("actionFailed"))
        })?;
    let current = owner
        .config()
        .with_current(|cfg| polaris_store::auto_select::target(cfg) == Some(target))
        .map_err(|_| label("loadFailed"))?;
    Ok(if !current {
        ""
    } else if status.apply_outcome == Some("pending") {
        super::words(lang, "home", "pendingBarConfigOnly")
    } else {
        label("intentSaved")
    })
}

pub(super) async fn select_node(
    owner: &AppRuntime,
    server_id: &str,
    revision: u64,
) -> Result<ServerSwitchReceipt, PageActionError> {
    let reply = Box::pin(server::server_switch_with_expected_revision(
        owner,
        server_id,
        ExitSelectionSource::Renderer,
        revision,
        || {},
    ))
    .await
    .map_err(|()| PageActionError::coded("NODE_SELECTION_FAILED", "Could not select this node."))?;
    accepted(owner, reply)?.ok_or_else(|| {
        PageActionError::coded(
            "NODE_SELECTION_UNCONFIRMED",
            "Node selection was not confirmed.",
        )
    })
}

pub(super) enum PendingOperation {
    Apply(StagedSaveOwner),
    ConfirmRestart(String),
    ConfirmImpact(String),
    CancelRestart(String),
    CancelImpact(String),
    RetryPersistence(String),
    #[cfg(desktop)]
    ReviewHost(crate::runtime::proxy::runtime_config::host_effects::HostRetryOwner),
}

impl PendingOperation {
    pub(super) fn apply(owner: &AppRuntime) -> Self {
        Self::Apply(StagedSaveOwner::capture(
            owner.proxy(),
            owner.config().saved_revision(),
        ))
    }
}

#[cfg(desktop)]
pub(super) struct ConfirmedTakeover {
    pub(super) mode: polaris_config_engine::user_config::ProxyModeType,
    pub(super) expected: crate::runtime::proxy::runtime_config::TakeoverApplyOwner,
}

pub(super) type PendingReceipt = (
    RuntimeApplyResult,
    Option<crate::runtime::proxy::PendingRestartExpectation>,
);

pub(super) fn pending_mutation_allowed(owner: &AppRuntime) -> bool {
    let status = owner.proxy().status();
    status.running
        && !status.starting
        && !owner.proxy().core_lifecycle_busy()
        && owner.proxy().core_running()
}

pub(super) async fn apply_pending(
    owner: &AppRuntime,
    operation: PendingOperation,
) -> Result<PendingReceipt, PageActionError> {
    let cancel = matches!(
        &operation,
        PendingOperation::CancelImpact(_) | PendingOperation::CancelRestart(_)
    );
    if !cancel {
        if !matches!(operation, PendingOperation::RetryPersistence(_))
            && owner.config().has_staged_pending()
        {
            return Err(PageActionError::coded(
                "UNSAVED_CONFIG_CHANGES",
                &i18n::t(
                    i18n::runtime_lang(Some(owner)),
                    i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES,
                ),
            ));
        }
        if !pending_mutation_allowed(owner) {
            return Err(PageActionError::coded(
                "PENDING_OWNER_UNAVAILABLE",
                "The running configuration owner is unavailable.",
            ));
        }
    }
    let action = match operation {
        PendingOperation::Apply(saved) => PendingApplyAction::ApplySaved(saved),
        PendingOperation::ConfirmRestart(token) => PendingApplyAction::ConfirmRestart(token),
        PendingOperation::ConfirmImpact(token) => PendingApplyAction::ConfirmImpact(token),
        PendingOperation::CancelRestart(token) => PendingApplyAction::CancelRestart(token),
        PendingOperation::CancelImpact(token) => PendingApplyAction::CancelImpact(token),
        PendingOperation::RetryPersistence(transaction) => {
            PendingApplyAction::RetryPersistence(transaction)
        }
        #[cfg(desktop)]
        PendingOperation::ReviewHost(review) => {
            return Ok((Box::pin(owner.proxy.review_host_retry(review)).await, None));
        }
    };
    #[cfg(target_os = "ios")]
    let _background = polaris_ios_services::background_time().await;
    Ok(Box::pin(owner.proxy.dispatch_pending_apply(action))
        .await
        .into_native_receipt())
}

#[cfg(desktop)]
pub(super) async fn apply_confirmed_takeover(
    owner: &AppRuntime,
    services: &super::services::Services,
    request: ConfirmedTakeover,
) -> Result<(PendingReceipt, bool), PageActionError> {
    use crate::commands::config::{
        takeover_handoff::save_after_confirmation, PRIVACY_MODE, TAKEOVER_EDIT_SERIAL,
    };
    let saved = {
        let _serial = TAKEOVER_EDIT_SERIAL.lock().await;
        if owner.config().has_staged_pending() {
            return Err(PageActionError::coded(
                "UNSAVED_CONFIG_CHANGES",
                &i18n::t(
                    i18n::runtime_lang(Some(owner)),
                    i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES,
                ),
            ));
        }
        let conflict = || {
            PageActionError::coded(
                "CONFIG_TAKEOVER_CONFLICT",
                super::words(
                    i18n::runtime_lang(Some(owner)),
                    "home",
                    "pendingHotConflict",
                ),
            )
        };
        if PRIVACY_MODE.load(std::sync::atomic::Ordering::Acquire) {
            return Err(conflict());
        }
        let saved = save_after_confirmation(owner, request.mode, request.expected)
            .map_err(|_| {
                PageActionError::message(
                    super::locale_catalog(i18n::runtime_lang(Some(owner)))["settings"]["proxyMode"]
                        ["failUpdate"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                )
            })?
            .ok_or_else(conflict)?;
        if saved.changed {
            services.on_config_changed();
        }
        if crate::runtime::unlock::selected_exit_changed(
            saved.old_selected.as_deref(),
            saved.config["selectedServerId"].as_str(),
        ) {
            services.invalidate_unlock(owner.proxy().core_running(), false);
        }
        owner.proxy().push_pending_changes();
        saved
    };
    // This owner is returned by the very same save that the user confirmed.
    // The existing Apply dispatch may schedule the reconnect described in that consent.
    let action = PendingApplyAction::ConfirmedTakeover(saved.apply_owner);
    Ok((
        Box::pin(owner.proxy.dispatch_pending_apply(action))
            .await
            .into_native_receipt(),
        saved.corrected,
    ))
}

pub(super) async fn revert_saved(owner: &AppRuntime, token: &str) -> bool {
    if owner.config().has_staged_pending() || !pending_mutation_allowed(owner) {
        return false;
    }
    let reverted = owner
        .proxy()
        .revert_saved_proxy_settings(token, crate::logging::set_level)
        .await;
    owner.proxy().push_pending_changes();
    reverted
}

pub(crate) async fn dispatch(
    owner: &AppRuntime,
    intent: PageIntent,
) -> Result<PageActionReceipt, PageActionError> {
    match intent {
        PageIntent::Connect => {
            #[cfg(target_os = "ios")]
            let _background = polaris_ios_services::background_time().await;
            let status = owner.proxy().status();
            if status.running || status.starting {
                return Err(PageActionError::coded(
                    "CORE_ADMISSION_BUSY",
                    "A connection is already active or starting.",
                ));
            }
            let reply = Box::pin(proxy::start_runtime_proxy(
                owner,
                RuntimeProxyStartIntent::EXPLICIT,
                || {
                    i18n::t(
                        i18n::runtime_lang(Some(owner)),
                        i18n::key::NATIVE_UNSAVED_CONFIG_CHANGES,
                    )
                },
            ))
            .await;
            #[cfg(desktop)]
            if !reply.success && reply.code.as_deref() != Some("UNSAVED_CONFIG_CHANGES") {
                return Err(PageActionError {
                    message: super::notifications::proxy_feedback(
                        i18n::runtime_lang(Some(owner)),
                        reply.code.as_deref().unwrap_or_default(),
                    )
                    .to_owned(),
                    code: reply.code,
                });
            }
            accepted(owner, reply)?;
            Ok(PageActionReceipt::ConnectReturned)
        }
        PageIntent::Disconnect | PageIntent::CancelConnect => {
            #[cfg(target_os = "ios")]
            let _background = polaris_ios_services::background_time().await;
            let status = owner.proxy().status();
            let can_stop = if matches!(intent, PageIntent::CancelConnect) {
                status.starting && !status.running
            } else {
                #[cfg(target_os = "ios")]
                let system_session = !status.running
                    && matches!(
                        owner.proxy().ios_system_vpn_phase().await,
                        Some((generation, Ok(crate::runtime::proxy::IosSystemVpnPhase::Ready)))
                            if generation == status.main_generation
                                && owner.proxy().core_generation() == generation
                    );
                #[cfg(not(target_os = "ios"))]
                let system_session = false;
                status.running || system_session
            };
            if !can_stop {
                return Err(PageActionError::coded(
                    "PROXY_ACTION_STATE_CHANGED",
                    "The connection state changed before this action.",
                ));
            }
            // Stop claims the lifecycle generation before waiting for Start's
            // resources. Waiting for the mesh state gate first cannot cancel it.
            let reply = Box::pin(proxy::stop_runtime_proxy(owner)).await;
            accepted(owner, reply)?;
            Ok(PageActionReceipt::StopReturned)
        }
        PageIntent::ApplyPending => {
            let (receipt, _) =
                Box::pin(apply_pending(owner, PendingOperation::apply(owner))).await?;
            Ok(PageActionReceipt::Pending(Box::new(receipt)))
        }
        PageIntent::ChangeLanguage(index) => {
            let language = match index {
                -1 => None,
                0 => Some(Lang::ZhCN),
                1 => Some(Lang::EnUS),
                2 => Some(Lang::ZhTW),
                3 => Some(Lang::Ru),
                4 => Some(Lang::Fa),
                _ => {
                    return Err(PageActionError::coded(
                        "INVALID_LANGUAGE",
                        "Unknown display language.",
                    ))
                }
            };
            let reply =
                config::patch_runtime_appearance(owner, RuntimeAppearancePatch::Language(language))
                    .await;
            accepted(owner, reply)?;
            Ok(PageActionReceipt::AppearanceSaved)
        }
        PageIntent::ChangeTheme(theme) => {
            let theme = match theme {
                AppearanceTheme::System => SavedWindowTheme::System,
                AppearanceTheme::Light => SavedWindowTheme::Light,
                AppearanceTheme::Dark => SavedWindowTheme::Dark,
            };
            let reply =
                config::patch_runtime_appearance(owner, RuntimeAppearancePatch::Theme(theme)).await;
            accepted(owner, reply)?;
            Ok(PageActionReceipt::AppearanceSaved)
        }
        PageIntent::ResetPending => Err(PageActionError::coded(
            "DRAFT_OWNER_REQUIRED",
            "Reset needs the editor that owns the current draft.",
        )),
        _ => Err(PageActionError::coded(
            "PAGE_ACTION_REQUIRES_OWNING_VIEW",
            "This action belongs to another part of the application.",
        )),
    }
}

/// Only the iOS confirmation can authorize a new VPN. A read-only attached
/// tunnel resolves its current exit inside the measurement owner.
pub(crate) enum MeasurementPlan {
    Existing,
    #[cfg(target_os = "ios")]
    ConfirmedStart,
    #[cfg(target_os = "ios")]
    Observed(speedtest::ObservedSpeedTest),
}

impl MeasurementPlan {
    pub(super) fn allow_start(&self) -> bool {
        match self {
            #[cfg(target_os = "ios")]
            Self::ConfirmedStart => true,
            _ => false,
        }
    }
}

/// An empty UI selection must never fall through to the entire pool.
pub(crate) async fn measure_nodes(
    owner: &AppRuntime,
    ids: Vec<String>,
    plan: MeasurementPlan,
    progress: tokio::sync::watch::Sender<MeasurementProgress>,
) -> Result<ManualMeasurementReceipt, PageActionError> {
    if ids.is_empty() || ids.iter().any(String::is_empty) {
        return Err(PageActionError::coded(
            "MEASUREMENT_SCOPE_EMPTY",
            "There are no nodes to measure in this scope.",
        ));
    }
    let allow_start = plan.allow_start();
    let observed = match plan {
        #[cfg(target_os = "ios")]
        MeasurementPlan::Observed(expected) => Some(expected),
        _ => None,
    };
    let reply = Box::pin(speedtest::run_runtime_speed_test(
        owner,
        Some(ids),
        allow_start,
        observed,
        &|event, payload| {
            if let Some(frame) = MeasurementProgress::from_event(event, &payload) {
                progress.send_replace(frame);
            }
        },
    ))
    .await;
    accepted(owner, reply)?
        .and_then(ManualMeasurementReceipt::from_response)
        .ok_or_else(|| {
            PageActionError::coded(
                "MEASUREMENT_UNCONFIRMED",
                "The measurement result is unavailable.",
            )
        })
}

/// Adapt the existing read worker for this window. Latency comes only from
/// this read, never from a progress event or the terminal action envelope.
pub(crate) async fn read_measurements(
    owner: super::view::Owner,
) -> Result<MeasurementSnapshot, PageActionError> {
    let reply = speedtest::read_speed_test_snapshot(move || {
        native::snapshot(&super::view::runtime(&owner))
    })
    .await;
    reply.data.ok_or_else(|| PageActionError {
        code: reply.code,
        message: reply
            .error
            .unwrap_or_else(|| "Measurement display is temporarily unavailable.".into()),
    })
}
