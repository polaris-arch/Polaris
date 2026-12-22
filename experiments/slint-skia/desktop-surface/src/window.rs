//! Main-window rendering, recall, and scoped status attachment. The host
//! owns the Runtime, IPC transport, event loop, and all process effects.

use crate::{binding, Dashboard};
use polaris_application_ui::{HomeApplicationState, HomeViewCursor};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::Receiver,
        Arc, Mutex,
    },
    time::Duration,
};

/// The host lends a status attachment; it remains the only source of
/// visibility policy, the monotonic receipt clock and measured observations.
pub trait WindowStatusSource: 'static {
    type Attachment: WindowStatusAttachment + 'static;

    fn attach(&self) -> Result<Self::Attachment, String>;
    fn now_ms(&self) -> u64;
    /// Read the already-admitted owner's lifecycle stamp, not another status.
    fn home_core_generation(&self) -> u64;
    fn can_consume(visible: bool, read_minimized: impl FnOnce() -> bool) -> bool;
}

pub trait WindowStatusAttachment {
    fn set_visible(&self, visible: bool);
    /// Separate from Status: the host may use this route edge to admit
    /// Home-only receipts on the same window lease.
    fn set_home_visible(&self, _visible: bool) {}
    fn apply_latest_rate(&self, state: &mut HomeApplicationState);
}

/// Nudge the existing UI dispatcher without owning either the window or the
/// recall payload. The host calls request only after it accepted a recall or
/// accepted its own quit intent (only after commit in a formal host).
#[derive(Clone, Default)]
pub struct WindowWake(Arc<WindowWakeState>);

#[derive(Default)]
struct WindowWakeState {
    target: Mutex<Option<BoundWake>>,
    gate: WakeGate,
}

struct BoundWake {
    token: Arc<()>,
    ui: slint::Weak<Dashboard>,
    active: bool,
}

/// Window-scoped registration. Only its holder can release this target;
/// the inbox and terminal gate remain with the process.
struct WindowWakeBinding {
    wake: WindowWake,
    token: Arc<()>,
}

const DIRTY: u8 = 1;
const POSTED: u8 = 2;
const CLOSED: u8 = 4;

/// One slot for a UI notification, not the authoritative recall queue.
#[derive(Default)]
struct WakeGate(AtomicU8);

impl WakeGate {
    fn mark(&self) {
        let _ = self
            .0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state & CLOSED == 0).then_some(state | DIRTY)
            });
    }

    fn reserve(&self) -> bool {
        self.0
            .compare_exchange(DIRTY, POSTED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn rejected(&self) -> bool {
        // Retain the work, unreserve the failed post. A true return means a
        // newer accepted request arrived during that failed attempt.
        self.0
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state & POSTED != 0 && state & CLOSED == 0).then_some(DIRTY)
            })
            .is_ok_and(|previous| previous & DIRTY != 0)
    }

    fn dispatched(&self) -> bool {
        let previous = self.0.fetch_and(CLOSED, Ordering::AcqRel);
        previous & POSTED != 0 && previous & CLOSED == 0
    }

    fn close(&self) {
        self.0.store(CLOSED, Ordering::Release);
    }

    fn is_closed(&self) -> bool {
        self.0.load(Ordering::Acquire) & CLOSED != 0
    }
}

impl WindowWake {
    /// Reserve before changing window callbacks. A failed second attachment
    /// must not replace the live window's dispatcher.
    fn claim(&self, ui: &Dashboard) -> Result<WindowWakeBinding, String> {
        let mut slot = self
            .0
            .target
            .lock()
            .map_err(|_| "window wake target is unavailable".to_owned())?;
        if slot.is_some() || self.0.gate.is_closed() {
            return Err("window wake already belongs to a component or is closed".into());
        }
        let token = Arc::new(());
        *slot = Some(BoundWake {
            token: token.clone(),
            ui: ui.as_weak(),
            active: false,
        });
        Ok(WindowWakeBinding {
            wake: self.clone(),
            token,
        })
    }

    /// Queue a callback, not a window show or a cleanup receipt. If this
    /// arrives before binding, only the real pending wake is posted at bind.
    pub fn request(&self) {
        self.0.gate.mark();
        self.post_pending();
    }

    fn active_target(&self) -> Option<slint::Weak<Dashboard>> {
        self.0
            .target
            .lock()
            .ok()?
            .as_ref()
            .filter(|target| target.active)
            .map(|target| target.ui.clone())
    }

    fn post_pending(&self) {
        // Do not spin on a dead dispatcher. Retry at most once for an
        // actual newer accepted request that raced a rejected enqueue.
        for _ in 0..2 {
            if self.active_target().is_none() || !self.0.gate.reserve() {
                return;
            }
            let queued = self.clone();
            if let Err(error) =
                slint::invoke_from_event_loop(move || queued.dispatch_pending())
            {
                let newer = self.0.gate.rejected();
                eprintln!("desktop wake could not reach its window loop: {error}");
                if !newer {
                    return;
                }
            } else {
                return;
            }
        }
    }

    fn dispatch_pending(&self) {
        // The turn belongs to the process, not the target at enqueue time.
        // In particular, a vanished Slint weak target cannot swallow this
        // closure and strand a POSTED bit. Rebind retries retained demand.
        let Some(ui) = self.active_target().and_then(|target| target.upgrade()) else {
            let _ = self.0.gate.rejected();
            return;
        };
        if self.0.gate.dispatched() {
            ui.invoke_launcher_wake();
        }
    }

    fn close(&self) {
        self.0.gate.close();
    }
}

impl WindowWakeBinding {
    fn activate(&self) {
        if let Ok(mut slot) = self.wake.0.target.lock() {
            if let Some(target) = slot
                .as_mut()
                .filter(|target| Arc::ptr_eq(&target.token, &self.token))
            {
                target.active = true;
            }
        }
        self.wake.post_pending();
    }
}

impl Drop for WindowWakeBinding {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.wake.0.target.lock() {
            if slot
                .as_ref()
                .is_some_and(|target| Arc::ptr_eq(&target.token, &self.token))
            {
                slot.take();
            }
        }
    }
}

/// The launcher owns this once for the life of its process. A placement
/// borrows the only inbox; disposing a window does not end ingress.
pub struct WindowIngress(Rc<WindowIngressState>);

struct WindowIngressState {
    inbox: RefCell<Option<Receiver<()>>>,
    wake: WindowWake,
}

impl WindowIngress {
    pub fn new(inbox: Receiver<()>, wake: WindowWake) -> Self {
        Self(Rc::new(WindowIngressState {
            inbox: RefCell::new(Some(inbox)),
            wake,
        }))
    }
}

impl WindowIngressState {
    fn close_terminal(&self) {
        if self.inbox.borrow_mut().take().is_some() {
            self.wake.close();
        }
    }

    fn take_recall(&self) -> bool {
        self.inbox
            .borrow()
            .as_ref()
            .is_some_and(|inbox| inbox.try_recv().is_ok())
    }
}

impl Drop for WindowIngress {
    fn drop(&mut self) {
        self.0.close_terminal();
    }
}

pub const WINDOW_TICK: Duration = Duration::from_millis(100);

fn window_consumes_status<S: WindowStatusSource>(ui: &Dashboard) -> bool {
    let window = ui.window();
    S::can_consume(window.is_visible(), || window.is_minimized())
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
fn needs_home_projection<S: WindowStatusSource>(
    ui: &Dashboard,
    waking: bool,
    waiting_for_visibility: bool,
    status_attached: bool,
) -> bool {
    waking || waiting_for_visibility || status_attached || window_consumes_status::<S>(ui)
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

/// Owns the window's one render tick and its exclusive attachment, not a
/// Runtime, another window, or the process event loop.
pub struct WindowPlacement<L: WindowStatusAttachment> {
    timer: Rc<Timer>,
    lease: Rc<RefCell<Option<L>>>,
    ui: slint::Weak<Dashboard>,
    wake_binding: Option<WindowWakeBinding>,
}

impl<L: WindowStatusAttachment + 'static> WindowPlacement<L> {
    /// The close callback is the host's policy (a formal host can queue a
    /// fallible quit and keep the window shown). Set quit only when the host
    /// has accepted final exit. Neither callback installs an OS listener.
    pub fn bind<S: WindowStatusSource<Attachment = L>>(
        ui: &Dashboard,
        status: S,
        state: Arc<Mutex<HomeApplicationState>>,
        quit: Arc<AtomicBool>,
        ingress: Option<&WindowIngress>,
        close_action: impl Fn() -> CloseRequestResponse + 'static,
    ) -> Result<Self, String> {
        let wake_binding = ingress.map(|port| port.0.wake.claim(ui)).transpose()?;
        let tick_ingress = ingress.map(|port| Rc::downgrade(&port.0));
        // The first lease starts hidden; the shown window's existing tick opens its gate.
        let lease = status.attach()?;
        let lease = Rc::new(RefCell::new(Some(lease)));
        let cursor = Rc::new(RefCell::new(HomeViewCursor::default()));
        let timer = Rc::new(Timer::default());
        let close_timer = Rc::downgrade(&timer);
        let can_park = ingress.is_some();

        let route_lease = lease.clone();
        let route_window = ui.as_weak();
        ui.on_home_context_changed(move |home| {
            let lease = route_lease.borrow();
            let Some(view) = lease.as_ref() else {
                return;
            };
            let visible = home && route_window.upgrade().is_some_and(|ui| {
                window_consumes_status::<S>(&ui)
            });
            view.set_home_visible(visible);
        });

        let close_lease = lease.clone();
        let close_cursor = cursor.clone();
        let close_state = state.clone();
        let pending_attachment = Rc::new(RecallAttachment::default());
        let close_attachment = pending_attachment.clone();
        ui.window().on_close_requested(move || {
            let action = close_action();
            if !matches!(action, CloseRequestResponse::HideWindow) {
                return action;
            }
            close_attachment.reset();
            // Only a host which can wake this very dispatcher may park.
            if can_park {
                if let Some(timer) = close_timer.upgrade() {
                    timer.stop();
                }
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
        let tick_timer = Rc::downgrade(&timer);
        let drive = Rc::new(RefCell::new(move || {
            if quit.load(Ordering::Acquire) {
                pending_attachment.reset();
                if let Some(view) = tick_lease.borrow().as_ref() {
                    view.set_home_visible(false);
                }
                if let Some(ingress) = tick_ingress.as_ref().and_then(Weak::upgrade) {
                    ingress.close_terminal();
                }
                if let Some(timer) = tick_timer.upgrade() {
                    timer.stop();
                }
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
            let waking = tick_ingress
                .as_ref()
                .and_then(Weak::upgrade)
                .is_some_and(|ingress| ingress.take_recall())
                && pending_attachment.begin_show();
            if !needs_home_projection::<S>(
                &ui,
                waking,
                pending_attachment.is_waiting(),
                tick_lease.borrow().is_some(),
            ) {
                if can_park && !ui.window().is_visible() {
                    if let Some(timer) = tick_timer.upgrade() {
                        timer.stop();
                    }
                }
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
                let consumes = window_consumes_status::<S>(&ui);
                let delivery = tick_lease.borrow();
                let active = consumes && delivery.is_some();
                if status_active && !active {
                    invalidate_receipt(&mut state, &mut cursor.borrow_mut());
                }
                status_active = active;
                if let Some(view) = delivery.as_ref() {
                    view.set_visible(consumes);
                    view.set_home_visible(consumes && ui.get_home_context_active());
                    if consumes {
                        view.apply_latest_rate(&mut state);
                    }
                }
                // Delivery may be absent, or the accepted sample may belong to
                // an older run already published by the background status reader.
                // Check the cached model even on recall before showing the window.
                state.invalidate_replaced_run(status.home_core_generation());
                state.view_since_at(&mut cursor.borrow_mut(), status.now_ms())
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
                && pending_attachment.take_visible(|| window_consumes_status::<S>(&ui))
            {
                match status.attach() {
                    Ok(view) if !quit.load(Ordering::Acquire) => {
                        view.set_visible(true);
                        view.set_home_visible(ui.get_home_context_active());
                        *tick_lease.borrow_mut() = Some(view);
                        status_active = true;
                    }
                    Ok(_) => return,
                    Err(error) => {
                        eprintln!("desktop recall could not reattach statistics: {error}");
                    }
                }
            }
            // An accepted recall may have arrived with the timer parked.
            // Resume the same cadence only for a visible Dashboard or a
            // still-pending observation after a successful show request.
            if ui.window().is_visible() || pending_attachment.is_waiting() {
                if let Some(timer) = tick_timer.upgrade().filter(|t| !t.running()) {
                    timer.restart();
                }
            }
        }));
        let ui_drive = Rc::downgrade(&drive);
        let ui_timer = Rc::downgrade(&timer);
        ui.on_launcher_wake(move || {
            if let Some(drive) = ui_drive.upgrade() {
                if let Ok(mut turn) = drive.try_borrow_mut() {
                    turn();
                } else if let Some(timer) = ui_timer.upgrade().filter(|t| !t.running()) {
                    // An already accepted wake must not be lost to a nested
                    // dispatch. Reuse the same timer; never enter a nested turn.
                    timer.restart();
                }
            }
        });
        timer.start(TimerMode::Repeated, WINDOW_TICK, move || {
            if let Ok(mut turn) = drive.try_borrow_mut() {
                turn();
            }
        });
        if let Some(binding) = wake_binding.as_ref() {
            binding.activate();
        }
        Ok(Self {
            timer,
            lease,
            ui: ui.as_weak(),
            wake_binding,
        })
    }
}

impl<L: WindowStatusAttachment> WindowPlacement<L> {
    #[doc(hidden)]
    pub fn is_refresh_scheduled(&self) -> bool {
        self.timer.running()
    }
}

impl<L: WindowStatusAttachment> Drop for WindowPlacement<L> {
    fn drop(&mut self) {
        self.wake_binding.take();
        self.timer.stop();
        if let Some(view) = self.lease.borrow_mut().take() {
            view.set_visible(false);
        }
        // Slint's show() retains the component until hide(). Explicit quit
        // does not dispatch CloseRequested, so dropping the handle alone is
        // insufficient to release a visible window and its subscription.
        if let Some(ui) = self.ui.upgrade() {
            ui.on_launcher_wake(|| {});
            ui.on_home_context_changed(|_| {});
            ui.window()
                .on_close_requested(|| CloseRequestResponse::KeepWindowShown);
            if let Err(error) = ui.hide() {
                eprintln!("desktop shutdown could not hide the window: {error}");
            }
        }
    }
}

#[cfg(test)]
mod tests;
