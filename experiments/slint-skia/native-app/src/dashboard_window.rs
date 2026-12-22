use crate::{binding, Dashboard};
use polaris_application_ui::{HomeApplicationState, HomeViewCursor, RateSample};
use polaris_lib::slint_desktop::{SlintDesktopHost, SlintRateObservation, SlintStatusView};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::runtime::Handle;

const WINDOW_TICK: Duration = Duration::from_millis(100);

fn invalidate_receipt(state: &mut HomeApplicationState, cursor: &mut HomeViewCursor) {
    state.clear_unmeasured();
    *cursor = HomeViewCursor::default();
}

/// The production endpoint and the isolated interaction test use the exact same
/// callback. Only the test's ingress bypasses the OS transport.
#[cfg(target_os = "linux")]
macro_rules! recall_callback {
    ($sender:expr) => {{
        let sender = $sender;
        move |_: polaris_linux_instance::Launch| polaris_linux_instance::offer_recall(&sender)
    }};
}

#[cfg(target_os = "linux")]
pub(crate) use recall_callback;

/// Owns the window's one render tick. The close handler retains only the
/// window lease and Rust snapshot, not an additional runtime or a new window.
pub(crate) struct WindowPlacement {
    timer: Timer,
    lease: Rc<RefCell<Option<SlintStatusView>>>,
    ui: slint::Weak<Dashboard>,
}

impl WindowPlacement {
    pub(crate) fn bind(
        ui: &Dashboard,
        host: SlintDesktopHost,
        executor: Handle,
        state: Arc<Mutex<HomeApplicationState>>,
        running: Arc<AtomicBool>,
        quit: Arc<AtomicBool>,
        mut recall: Option<Receiver<()>>,
    ) -> Result<Self, String> {
        let staged_launch = recall.is_some();
        let lease = host.attach_stats(&executor)?;
        lease.set_visible(true);
        let lease = Rc::new(RefCell::new(Some(lease)));
        let cursor = Rc::new(RefCell::new(HomeViewCursor::default()));

        let close_lease = lease.clone();
        let close_cursor = cursor.clone();
        let close_state = state.clone();
        ui.window().on_close_requested(move || {
            if !staged_launch {
                running.store(false, Ordering::Release);
            }
            if let Some(view) = close_lease.borrow_mut().take() {
                view.set_visible(false);
            }
            // Last-window rate captions are no longer authoritative. Keep
            // legitimate history, but break the next segment and publish a fresh
            // snapshot before making this window visible again.
            if let Ok(mut state) = close_state.lock() {
                invalidate_receipt(&mut state, &mut close_cursor.borrow_mut());
            }
            CloseRequestResponse::HideWindow
        });

        let weak = ui.as_weak();
        let tick_lease = lease.clone();
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, WINDOW_TICK, move || {
            if quit.load(Ordering::Acquire) {
                recall.take();
                let _ = slint::quit_event_loop();
                return;
            }
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let waking = recall
                .as_ref()
                .is_some_and(|inbox| inbox.try_recv().is_ok());
            // A minimized window can still own its lease. Only a close
            // should suspend projection and the old caption mailbox.
            if !waking && tick_lease.borrow().is_none() {
                return;
            }
            if waking && tick_lease.borrow().is_none() {
                match host.attach_stats(&executor) {
                    Ok(view) => {
                        view.set_visible(true);
                        *tick_lease.borrow_mut() = Some(view);
                    }
                    Err(error) => {
                        eprintln!("desktop recall could not reattach statistics: {error}");
                    }
                }
            }
            let frame = tick_lease
                .borrow()
                .as_ref()
                .and_then(|view| view.take_rate_observation());
            let snapshot = if let Ok(mut state) = state.lock() {
                match frame {
                    Some(SlintRateObservation::Timed {
                        generation,
                        observed_at_ms,
                        measured,
                        boundary_before,
                    }) => state.observe_rates_with_boundary(
                        RateSample {
                            generation,
                            observed_at_ms,
                            measured,
                        },
                        boundary_before,
                    ),
                    Some(SlintRateObservation::Unmeasured) => state.clear_unmeasured(),
                    None => {}
                }
                state.view_since_at(
                    &mut cursor.borrow_mut(),
                    SlintDesktopHost::home_traffic_now_ms(),
                )
            } else {
                None
            };
            if let Some(snapshot) = snapshot {
                ui.set_home(binding::model(&snapshot));
            }
            if waking {
                // Present only after our current Rust model reached this
                // component. Otherwise the prior lease can flash for a frame.
                let was_hidden = !ui.window().is_visible();
                if let Err(error) = ui.show() {
                    eprintln!("desktop recall could not show the existing window: {error}");
                    if was_hidden {
                        if let Some(view) = tick_lease.borrow_mut().take() {
                            view.set_visible(false);
                        }
                    }
                }
            }
        });
        Ok(Self {
            timer,
            lease,
            ui: ui.as_weak(),
        })
    }
}

impl Drop for WindowPlacement {
    fn drop(&mut self) {
        self.timer.stop();
        if let Some(view) = self.lease.borrow_mut().take() {
            view.set_visible(false);
        }
        // Slint's show() retains the component until hide(). Explicit quit
        // does not dispatch CloseRequested, so dropping the handle alone is
        // insufficient to release a visible window and its subscription.
        if let Some(ui) = self.ui.upgrade() {
            if let Err(error) = ui.hide() {
                eprintln!("desktop shutdown could not hide the window: {error}");
            }
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
