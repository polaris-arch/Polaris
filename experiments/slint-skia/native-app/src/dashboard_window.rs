//! Private-launcher adapter: lends reads from the existing isolated Runtime.
//! The transport and the isolated close policy stay with the launcher.
use crate::Dashboard;
use polaris_application_ui::{HomeApplicationState, RateSample};
use polaris_lib::slint_desktop::{SlintDesktopHost, SlintRateObservation, SlintStatusView};
use polaris_slint_desktop_surface::window::{
    WindowPlacement as SurfaceWindowPlacement, WindowStatusAttachment, WindowStatusSource,
    WindowWake,
};
use slint::CloseRequestResponse;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::Receiver,
    Arc, Mutex,
};
use tokio::runtime::Handle;

struct StageWindowStatus {
    host: SlintDesktopHost,
    executor: Handle,
}

struct StageStatusAttachment(SlintStatusView);

impl WindowStatusSource for StageWindowStatus {
    type Attachment = StageStatusAttachment;

    fn attach(&self) -> Result<Self::Attachment, String> {
        self.host
            .attach_stats(&self.executor)
            .map(StageStatusAttachment)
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

impl WindowStatusAttachment for StageStatusAttachment {
    fn set_visible(&self, visible: bool) {
        self.0.set_visible(visible);
    }

    fn set_home_visible(&self, visible: bool) {
        self.0.set_home_visible(visible);
    }

    fn apply_latest_rate(&self, state: &mut HomeApplicationState) {
        match self.0.take_rate_observation() {
            Some(SlintRateObservation::Timed {
                generation,
                observed_at_ms,
                measured,
                boundary_before,
                clear_history,
            }) => state.observe_rates_with_discontinuity(
                RateSample {
                    generation,
                    observed_at_ms,
                    measured,
                },
                boundary_before,
                clear_history,
            ),
            Some(SlintRateObservation::Unmeasured) => state.clear_unmeasured(),
            None => {}
        }
    }
}

/// The production endpoint and the isolated interaction test use the exact same
/// callback. Only the test's ingress bypasses the OS transport.
#[cfg(target_os = "linux")]
macro_rules! recall_callback {
    ($sender:expr, $wake:expr) => {{
        let sender = $sender;
        let wake = $wake;
        move |_: polaris_linux_instance::Launch| {
            let accepted = polaris_linux_instance::offer_recall(&sender);
            if accepted.is_ok() {
                wake.request();
            }
            accepted
        }
    }};
}

#[cfg(target_os = "linux")]
pub(crate) use recall_callback;

pub(crate) struct WindowPlacement {
    _surface: SurfaceWindowPlacement<StageStatusAttachment>,
}

impl WindowPlacement {
    pub(crate) fn bind(
        ui: &Dashboard,
        host: SlintDesktopHost,
        executor: Handle,
        state: Arc<Mutex<HomeApplicationState>>,
        running: Arc<AtomicBool>,
        quit: Arc<AtomicBool>,
        recall: Option<(Receiver<()>, WindowWake)>,
    ) -> Result<Self, String> {
        let staged_launch = recall.is_some();
        let surface = SurfaceWindowPlacement::bind(
            ui,
            StageWindowStatus { host, executor },
            state,
            quit,
            recall,
            move || {
                if !staged_launch {
                    running.store(false, Ordering::Release);
                }
                CloseRequestResponse::HideWindow
            },
        )?;
        Ok(Self { _surface: surface })
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
