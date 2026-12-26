//! Projects the process-owned runtime into the desktop window.
use super::{
    SlintDesktopHost, SlintExitLabel, SlintHomeObservation, SlintPendingCursor, SlintPendingRead,
    SlintRateObservation, SlintSavedExitCursor, SlintSavedExitRead, SlintStatusView,
    SlintStoppedFault,
};
use polaris_application_ui::{
    CorePhase, CoreRun, ExitLabel, HomeApplicationState, HomeStoppedFault, RateSample,
};
use polaris_slint_desktop_surface::window::{WindowStatusAttachment, WindowStatusSource};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::runtime::Handle;

pub struct RuntimeStatus {
    pub host: SlintDesktopHost,
    pub executor: Handle,
}

pub struct RuntimeAttachment(SlintStatusView);

impl WindowStatusSource for RuntimeStatus {
    type Attachment = RuntimeAttachment;

    fn attach(&self) -> Result<Self::Attachment, String> {
        self.host
            .attach_stats(&self.executor)
            .map(RuntimeAttachment)
    }

    fn now_ms(&self) -> u64 {
        SlintDesktopHost::home_traffic_now_ms()
    }

    fn home_core_generation(&self) -> u64 {
        self.host.home_core_generation()
    }

    fn can_consume(visible: bool, read_minimized: impl FnOnce() -> bool) -> bool {
        SlintStatusView::window_consumes_status(visible, read_minimized)
    }
}

impl WindowStatusAttachment for RuntimeAttachment {
    fn set_visible(&self, visible: bool) {
        self.0.set_visible(visible);
    }

    fn other_visible(&self) -> bool {
        self.0.other_visible()
    }

    fn apply_latest_rate(&self, state: &mut HomeApplicationState) {
        observe_rate(state, self.0.take_rate_observation());
    }
}

pub(crate) fn observe_rate(
    state: &mut HomeApplicationState,
    observation: Option<SlintRateObservation>,
) {
    match observation {
        Some(SlintRateObservation::Timed {
            generation,
            observed_at_ms,
            measured,
            active_connections,
            boundary_before,
            clear_history,
        }) => state.observe_status_with_discontinuity(
            RateSample {
                generation,
                observed_at_ms,
                measured,
            },
            active_connections,
            boundary_before,
            clear_history,
        ),
        Some(SlintRateObservation::Unmeasured) => state.clear_unmeasured(),
        None => {}
    }
}

fn exit_text(exit: SlintExitLabel) -> ExitLabel {
    match exit {
        SlintExitLabel::Unknown => ExitLabel::Unknown,
        SlintExitLabel::Direct => ExitLabel::Direct,
        SlintExitLabel::Blocked => ExitLabel::Blocked,
        SlintExitLabel::Named(name) => ExitLabel::Named(name),
    }
}

pub fn spawn_home_projection(
    executor: &Handle,
    reader: SlintDesktopHost,
    state: Arc<Mutex<HomeApplicationState>>,
    running: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    executor.spawn(async move {
        let mut pending_cursor = SlintPendingCursor::default();
        let mut saved_exit_cursor = SlintSavedExitCursor::default();
        let mut last_stopped_generation = None;
        while running.load(Ordering::Acquire) {
            let (snapshot, exit_scope) = reader.home_snapshot_with_exit_scope().await;
            let (phase, exit, stopped_generation) = match snapshot.core {
                SlintHomeObservation::Unavailable => {
                    (CorePhase::Unavailable, ExitLabel::Unknown, None)
                }
                SlintHomeObservation::Stopped { generation } => {
                    (CorePhase::Stopped, ExitLabel::Unknown, Some(generation))
                }
                SlintHomeObservation::Starting => (CorePhase::Starting, ExitLabel::Unknown, None),
                SlintHomeObservation::Running { run, exit } => (
                    CorePhase::Running(CoreRun {
                        generation: run.generation,
                        pid: u64::from(run.pid),
                        started_at: run.started_at,
                    }),
                    exit_text(exit),
                    None,
                ),
            };
            if last_stopped_generation != stopped_generation {
                saved_exit_cursor = SlintSavedExitCursor::default();
                last_stopped_generation = stopped_generation;
            }
            let saved_exit = if stopped_generation.is_some() {
                reader.read_saved_home_exit_if_changed(&mut saved_exit_cursor)
            } else {
                saved_exit_cursor = SlintSavedExitCursor::default();
                SlintSavedExitRead::Unavailable
            };
            let pending = reader.read_pending_if_changed(&mut pending_cursor);
            if let Ok(mut state) = state.lock() {
                if let Some(generation) = stopped_generation {
                    state.observe_owned_stopped(generation);
                } else {
                    state.observe_core_status(phase, exit, snapshot.waiting_for_network);
                    if let Some(scope) = exit_scope {
                        state.bind_running_exit_scope(scope);
                    }
                }
                state.observe_stopped_fault(match snapshot.stopped_fault {
                    SlintStoppedFault::None => HomeStoppedFault::None,
                    SlintStoppedFault::Generic => HomeStoppedFault::Generic,
                    SlintStoppedFault::HelperRegistration => HomeStoppedFault::HelperRegistration,
                });
                match saved_exit {
                    SlintSavedExitRead::Unchanged => {}
                    SlintSavedExitRead::Unavailable => {
                        state.observe_saved_stopped_exit(ExitLabel::Unknown)
                    }
                    SlintSavedExitRead::Snapshot(exit) => {
                        state.observe_saved_stopped_exit(exit_text(exit))
                    }
                }
                match pending {
                    SlintPendingRead::Unchanged => {}
                    SlintPendingRead::Superseded => state.invalidate_pending(),
                    SlintPendingRead::Snapshot(receipt) => {
                        state.observe_pending(receipt.view.into())
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(750)).await;
        }
    })
}
