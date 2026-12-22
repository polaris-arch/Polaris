use crate::{binding, Dashboard};
use polaris_application_ui::{HomeApplicationState, HomeViewCursor, RateSample};
use polaris_lib::slint_desktop::{SlintDesktopHost, SlintRateObservation, SlintStatusView};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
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

fn window_consumes_status(ui: &Dashboard) -> bool {
    let window = ui.window();
    SlintStatusView::window_consumes_status(window.is_visible(), || window.is_minimized())
}

// Called only for an accepted recall, after publishing the current Rust model.
// Restoring a minimized existing window is distinct from showing it again.
// This is a backend request, not a restore receipt (Winit/Wayland ignores it).
fn show_recalled_main(ui: &Dashboard) -> Result<(), slint::PlatformError> {
    if ui.window().is_minimized() {
        ui.window().set_minimized(false);
    }
    ui.show()
}

// An on-screen Dashboard needs its read-only Home projection even when its
// opportunistic traffic attachment could not be restored.
fn needs_home_projection(
    ui: &Dashboard,
    waking: bool,
    waiting_for_visibility: bool,
    status_attached: bool,
) -> bool {
    waking || waiting_for_visibility || status_attached || window_consumes_status(ui)
}

fn invalidate_receipt(state: &mut HomeApplicationState, cursor: &mut HomeViewCursor) {
    state.clear_unmeasured();
    *cursor = HomeViewCursor::default();
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum RecallAttachmentPhase {
    #[default]
    Idle,
    Showing,
    WaitingForVisibility,
}

/// Owns one accepted recall for this component. A successful show can precede
/// the first usable window observation; retry that observation, not show or attach.
#[derive(Default)]
struct RecallAttachment(Cell<RecallAttachmentPhase>);

impl RecallAttachment {
    fn begin_show(&self) -> bool {
        if self.0.get() != RecallAttachmentPhase::Idle {
            return false;
        }
        self.0.set(RecallAttachmentPhase::Showing);
        true
    }

    fn is_showing(&self) -> bool {
        self.0.get() == RecallAttachmentPhase::Showing
    }

    fn finish_show(&self, needs_attachment: bool) {
        // A close delivered during projection or show invalidates this receipt.
        if self.is_showing() {
            self.0.set(if needs_attachment {
                RecallAttachmentPhase::WaitingForVisibility
            } else {
                RecallAttachmentPhase::Idle
            });
        }
    }

    fn is_waiting(&self) -> bool {
        self.0.get() == RecallAttachmentPhase::WaitingForVisibility
    }

    fn take_visible(&self, can_consume: impl FnOnce() -> bool) -> bool {
        if !self.is_waiting() || !can_consume() {
            return false;
        }
        self.reset();
        true
    }

    fn reset(&self) {
        self.0.set(RecallAttachmentPhase::Idle);
    }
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
        // The first lease starts hidden; the shown window's existing tick opens its gate.
        let lease = host.attach_stats(&executor)?;
        let lease = Rc::new(RefCell::new(Some(lease)));
        let cursor = Rc::new(RefCell::new(HomeViewCursor::default()));

        let close_lease = lease.clone();
        let close_cursor = cursor.clone();
        let close_state = state.clone();
        let pending_attachment = Rc::new(RecallAttachment::default());
        let close_attachment = pending_attachment.clone();
        ui.window().on_close_requested(move || {
            close_attachment.reset();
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
        let mut status_active = false;
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, WINDOW_TICK, move || {
            if quit.load(Ordering::Acquire) {
                pending_attachment.reset();
                recall.take();
                let _ = slint::quit_event_loop();
                return;
            }
            let Some(ui) = weak.upgrade() else {
                pending_attachment.reset();
                if let Some(view) = tick_lease.borrow_mut().take() {
                    view.set_visible(false);
                }
                return;
            };
            let waking = recall
                .as_ref()
                .is_some_and(|inbox| inbox.try_recv().is_ok())
                && pending_attachment.begin_show();
            if !needs_home_projection(
                &ui,
                waking,
                pending_attachment.is_waiting(),
                tick_lease.borrow().is_some(),
            ) {
                return;
            }
            let snapshot = {
                let Ok(mut state) = state.lock() else {
                    pending_attachment.reset();
                    if let Some(view) = tick_lease.borrow().as_ref() {
                        view.set_visible(false);
                    }
                    return;
                };
                let consumes = window_consumes_status(&ui);
                let delivery = tick_lease.borrow();
                let active = consumes && delivery.is_some();
                if status_active && !active {
                    invalidate_receipt(&mut state, &mut cursor.borrow_mut());
                }
                status_active = active;
                let frame = delivery.as_ref().and_then(|view| {
                    view.set_visible(consumes);
                    if consumes {
                        view.take_rate_observation()
                    } else {
                        None
                    }
                });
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
            };
            if let Some(snapshot) = snapshot {
                ui.set_home(binding::model(&snapshot));
            }
            if waking && pending_attachment.is_showing() && !quit.load(Ordering::Acquire) {
                // Publish the current Rust model before showing the existing component.
                let was_hidden = !ui.window().is_visible();
                let result = show_recalled_main(&ui);
                pending_attachment.finish_show(result.is_ok() && tick_lease.borrow().is_none());
                if let Err(error) = result {
                    eprintln!("desktop recall could not show the existing window: {error}");
                    if was_hidden {
                        if let Some(view) = tick_lease.borrow_mut().take() {
                            view.set_visible(false);
                        }
                        status_active = false;
                    }
                    return;
                }
            }
            if quit.load(Ordering::Acquire) {
                pending_attachment.reset();
                return;
            }
            if tick_lease.borrow().is_none()
                && pending_attachment.take_visible(|| window_consumes_status(&ui))
            {
                match host.attach_stats(&executor) {
                    Ok(view) if !quit.load(Ordering::Acquire) => {
                        view.set_visible(true);
                        *tick_lease.borrow_mut() = Some(view);
                        status_active = true;
                    }
                    Ok(_) => return,
                    Err(error) => {
                        eprintln!("desktop recall could not reattach statistics: {error}");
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
