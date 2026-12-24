use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use polaris_slint_desktop_surface::{DesktopUninstallModel, DesktopUninstallStep};
use slint::{ModelRc, SharedString, VecModel};

use crate::commands::updater::uninstall_desktop;
use crate::exit_lifecycle::ExitKind;
use crate::i18n::Lang;
use crate::runtime::uninstall::{StepOutcome, UninstallReport, UninstallStep, UninstallVerdict};
use crate::slint_host::desktop::Product;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct State {
    armed_until: Option<Instant>,
    busy: bool,
    report: Option<UninstallReport>,
    feedback: Option<&'static str>,
}

impl State {
    fn confirm(&mut self, now: Instant) -> bool {
        if self.busy {
            return false;
        }
        if self.armed_until.take().is_some_and(|end| now < end) {
            self.busy = true;
            self.report = None;
            self.feedback = None;
            return true;
        }
        self.armed_until = Some(now + Duration::from_millis(2600));
        false
    }
}

#[derive(Clone, Default)]
pub(crate) struct UninstallView {
    state: Arc<Mutex<State>>,
}

impl UninstallView {
    pub(super) fn snapshot(&self, active: bool) -> State {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !active || state.armed_until.is_some_and(|end| Instant::now() >= end) {
            state.armed_until = None;
        }
        state.clone()
    }

    pub(super) fn press(&self, product: &Product, cache_dir: PathBuf) {
        if product.cleanup.is_committed()
            || !self
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .confirm(Instant::now())
        {
            return;
        }
        let state = self.state.clone();
        let owner = product.clone();
        let was_suspended = product
            .geometry_writes_suspended
            .swap(true, Ordering::AcqRel);
        drop(product.executor.spawn(async move {
            let serial = super::lock_autostart().await;
            let receipt = uninstall_desktop(&owner, cache_dir, super::UninstallAutostart).await;
            drop(serial);
            if receipt
                .data
                .as_ref()
                .is_none_or(|(report, ready)| !report.requires_exit && ready.is_none())
            {
                owner
                    .geometry_writes_suspended
                    .store(was_suspended, Ordering::Release);
            }
            let mut exit = false;
            {
                let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
                match receipt.data {
                    Some((report, ready)) => {
                        state.report = Some(report);
                        if let Some(ready) = ready {
                            match owner.commit_prepared_exit(ready, ExitKind::Quit) {
                                Ok(()) => exit = true,
                                Err(error) => {
                                    log::error!("cannot complete exit after uninstall: {error}")
                                }
                            }
                        }
                    }
                    None => {
                        state.feedback = Some(match receipt.code.as_deref() {
                            Some("UNINSTALL_NETWORK_PENDING") => "uninstallNetworkPending",
                            _ => "uninstallFail",
                        });
                    }
                }
                state.busy = exit;
            }
            if exit {
                // Allow the complete receipt to paint before closing the host.
                tokio::time::sleep(Duration::from_millis(1500)).await;
                let _ = slint::quit_event_loop();
            }
        }));
    }
}

pub(super) fn model(state: &State, lang: Lang) -> DesktopUninstallModel {
    let text = |key: &str| -> SharedString {
        super::locale_text(lang, &format!("settings.about.{key}")).into()
    };
    let mut model = DesktopUninstallModel {
        title: text("uninstallTitle"),
        description: text("uninstallDesc"),
        action: text(if state.busy {
            "uninstallInProgress"
        } else if state.armed_until.is_some() {
            "uninstallConfirmAgain"
        } else {
            "uninstallAction"
        }),
        armed: state.armed_until.is_some(),
        busy: state.busy,
        feedback: state.feedback.map_or_else(SharedString::default, text),
        ..DesktopUninstallModel::default()
    };
    if let Some(report) = &state.report {
        model.verdict = text(match report.verdict {
            UninstallVerdict::Complete => "uninstallVerdictComplete",
            UninstallVerdict::Incomplete => "uninstallVerdictIncomplete",
            UninstallVerdict::Failed => "uninstallVerdictFailed",
        });
        if report.requires_exit {
            model.exit_hint = text("uninstallExitHint");
        }
        let steps = report
            .steps
            .iter()
            .map(|entry| {
                let name = text(match entry.step {
                    UninstallStep::StopCore => "uninstallStepStopCore",
                    UninstallStep::Autostart => "uninstallStepAutostart",
                    UninstallStep::Helper => "uninstallStepHelper",
                    UninstallStep::UserConfig => "uninstallStepUserConfig",
                    UninstallStep::CacheDir => "uninstallStepCacheDir",
                    UninstallStep::Preferences => "uninstallStepPreferences",
                    UninstallStep::AppBundle => "uninstallStepAppBundle",
                });
                let (status, detail, tone) = match &entry.outcome {
                    StepOutcome::Done { detail, .. } => ("uninstallKindDone", detail, 1),
                    StepOutcome::Skipped { detail } => ("uninstallKindSkipped", detail, 0),
                    StepOutcome::Unsupported { detail } => ("uninstallKindUnsupported", detail, 2),
                    StepOutcome::Failed { detail } => ("uninstallKindFailed", detail, 2),
                    StepOutcome::NotAttempted { detail } => {
                        ("uninstallKindNotAttempted", detail, 2)
                    }
                };
                DesktopUninstallStep {
                    name,
                    status: text(status),
                    detail: detail.as_str().into(),
                    tone,
                }
            })
            .collect::<Vec<_>>();
        model.steps = ModelRc::new(VecModel::from(steps));
    }
    model
}

#[cfg(test)]
mod tests;
