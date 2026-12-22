//! UI-thread wiring for a native popup. The caller owns the single existing
//! updater slot and supplies backend-proven, non-activating window operations.
//! Shipping Tauri does not register this driver.
use std::{cell::Cell, rc::Rc, sync::Mutex, time::Instant};

use polaris_updater::popup::{
    action::{admit_popup_action, AcceptedPopupAction, PopupActionInput},
    projection::PopupAutoClose,
    PopupSession, PopupTransport,
};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode, Weak};

use crate::{
    bundle,
    host_contract::{
        Anchor, AppearanceRevision, MonitorBounds, NativeEvidence, OpenStep, RefreshPlan, Route,
        WindowLease,
    },
    BoundPopupView, DisplayFrame, UpdateIntent, UpdatePopupFixture,
};

/// Borrow the same live slot that published the invitation. This port must
/// not contain another updater, a second slot or reconstructed update facts.
pub trait PopupOwner {
    type Transport: PopupTransport;

    fn popup_slot(&self) -> &Mutex<Option<PopupSession<Self::Transport>>>;

    /// Queue the accepted intent to the original updater executor. Called
    /// *outside* the slot lock. If the executor defers work it must re-admit
    /// the stamped input at execution, not retarget an accepted version/action.
    fn dispatch(&self, source: PopupActionInput, action: AcceptedPopupAction);
}

/// These are explicit backend operations, not fallback calls to Window::show.
/// Close enqueue must be nonblocking and address this exact component; it
/// cannot mean "find the current update window by name later".
pub trait NativeShell {
    fn prepare_seeded_hidden(
        &self,
        window: &UpdatePopupFixture,
        anchor: Anchor,
    ) -> Result<(), String>;
    fn show_without_activation(&self, window: &UpdatePopupFixture) -> Result<(), String>;
    fn enqueue_dismiss(&self, window: Weak<UpdatePopupFixture>) -> Result<(), String>;
}

#[derive(Clone, Copy)]
pub struct Appearance<'a> {
    pub revision: AppearanceRevision,
    pub locale: &'a str,
    pub dark: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Present {
    KeepLegacy,
    NoOwner,
    NeedsFreshRead,
    Reused,
    Refreshed,
    Opened,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ArmClose {
    NoWindow,
    Stale,
    Duplicate,
    Armed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dismissal {
    Enqueued,
    Replaced,
    EnqueueRejected,
    OwnerUnavailable,
}

struct Mounted {
    lease: WindowLease,
    panel: BoundPopupView,
    timer: Timer,
    armed: Option<PopupAutoClose>,
    expiry: Rc<Cell<Option<Dismissal>>>,
}

enum Read {
    NoOwner,
    Unchanged,
    Reread,
    Refresh(DisplayFrame),
    New(WindowLease, Anchor, DisplayFrame),
}

/// One presenter on the shell's existing event loop. Neither the session
/// nor the effect executor is constructed or duplicated here.
pub struct NativePopupDriver<O: PopupOwner, S: NativeShell> {
    owner: Rc<O>,
    shell: Rc<S>,
    mounted: Option<Mounted>,
}

impl<O: PopupOwner + 'static, S: NativeShell + 'static> NativePopupDriver<O, S> {
    pub fn new(owner: Rc<O>, shell: Rc<S>) -> Self {
        Self {
            owner,
            shell,
            mounted: None,
        }
    }

    /// Startup/tray use the same path after the owner has seeded or reused a
    /// session. Repeated requests for the same generation never show again.
    pub fn present(
        &mut self,
        evidence: NativeEvidence,
        appearance: Appearance<'_>,
        monitor: Option<MonitorBounds>,
    ) -> Result<Present, String> {
        if evidence.route() == Route::Tauri {
            self.retire_presenter()?;
            return Ok(Present::KeepLegacy);
        }
        let words = bundle(appearance.locale);
        let read = {
            let slot = self
                .owner
                .popup_slot()
                .lock()
                .map_err(|_| "popup owner unavailable")?;
            if let Some(publication) = slot.as_ref().and_then(PopupSession::publication) {
                let view = publication.view();
                let frame = || DisplayFrame::new(view, appearance.locale, words, appearance.dark);
                let plan = self
                    .mounted
                    .as_mut()
                    .map(|m| m.lease.accept(appearance.revision, view))
                    .unwrap_or(RefreshPlan::WrongWindow);
                match plan {
                    RefreshPlan::NoChange => Read::Unchanged,
                    RefreshPlan::ReRead => Read::Reread,
                    RefreshPlan::Apply { .. } => Read::Refresh(frame()),
                    RefreshPlan::WrongWindow => {
                        let (lease, [_, position, _]) =
                            WindowLease::stage(appearance.revision, view, monitor);
                        let OpenStep::SeedAndPlace(anchor) = position else {
                            return Err("popup window has no placement step".into());
                        };
                        Read::New(lease, anchor, frame())
                    }
                }
            } else {
                Read::NoOwner
            }
        }; // No UI calls or dispatch under the owner lock.
        match read {
            Read::NoOwner => {
                self.retire_presenter()?;
                Ok(Present::NoOwner)
            }
            Read::Unchanged => Ok(Present::Reused),
            Read::Reread => Ok(Present::NeedsFreshRead),
            Read::Refresh(frame) => {
                let mounted = self.mounted.as_mut().ok_or("missing popup presenter")?;
                if mounted.panel.apply_frame(frame) != crate::Refresh::Displayed {
                    return Ok(Present::NeedsFreshRead);
                }
                Ok(Present::Refreshed)
            }
            Read::New(lease, anchor, frame) => {
                self.retire_presenter()?;
                let generation = frame.generation;
                let publication = frame.publication;
                let panel = BoundPopupView::seed_frame(frame).map_err(|e| e.to_string())?;
                self.bind_actions(&panel);
                self.shell.prepare_seeded_hidden(panel.window(), anchor)?;
                // Native initialization may have allowed another publication or
                // close. Re-read before making the seeded window visible.
                let current = {
                    let slot = self
                        .owner
                        .popup_slot()
                        .lock()
                        .map_err(|_| "popup owner unavailable")?;
                    slot.as_ref()
                        .and_then(PopupSession::publication)
                        .is_some_and(|publication_read| {
                            let view = publication_read.view();
                            view.generation == generation
                                && view.publication_revision == publication
                        })
                };
                if !current {
                    return Ok(Present::NeedsFreshRead);
                }
                if let Err(error) = self.shell.show_without_activation(panel.window()) {
                    // A provider can fail after partial presentation. Dispose
                    // only this candidate; never clear or retarget the owner.
                    let _ = panel.window().hide();
                    return Err(error);
                }
                self.mounted = Some(Mounted {
                    lease,
                    panel,
                    timer: Timer::default(),
                    armed: None,
                    expiry: Rc::new(Cell::new(None)),
                });
                Ok(Present::Opened)
            }
        }
    }

    fn retire_presenter(&mut self) -> Result<(), String> {
        if let Some(m) = &self.mounted {
            m.panel.window().hide().map_err(|e| e.to_string())?;
        }
        self.mounted = None; // drops only the old presenter's timer, not the owner slot
        Ok(())
    }

    fn bind_actions(&self, panel: &BoundPopupView) {
        let owner = self.owner.clone();
        panel.on_action(move |input| {
            let admission = {
                owner
                    .popup_slot()
                    .lock()
                    .ok()
                    .and_then(|slot| admit_popup_action(slot.as_ref(), input).ok())
            };
            if let Some(admission) = admission {
                owner.dispatch(input, admission);
            }
        });
        let window = panel.window().as_weak();
        panel.window().window().on_close_requested(move || {
            if let Some(window) = window.upgrade() {
                window.invoke_intent(UpdateIntent::Close);
            }
            CloseRequestResponse::KeepWindowShown
        });
    }

    /// Bind the exact receipt and original deadline supplied by the terminal
    /// publisher. Refresh/replay never starts or postpones a close timer.
    pub fn arm_terminal_close(&mut self, receipt: PopupAutoClose, deadline: Instant) -> ArmClose {
        self.arm_at(receipt, deadline, Instant::now())
    }

    fn arm_at(&mut self, receipt: PopupAutoClose, deadline: Instant, now: Instant) -> ArmClose {
        let Some(mount) = self.mounted.as_mut() else {
            return ArmClose::NoWindow;
        };
        if receipt.generation() != mount.panel.generation
            || !self.owner.popup_slot().lock().ok().is_some_and(|slot| {
                slot.as_ref()
                    .is_some_and(|session| receipt.matches(session))
            })
        {
            return ArmClose::Stale;
        }
        if mount.armed == Some(receipt) {
            return ArmClose::Duplicate;
        }
        mount.armed = Some(receipt);
        mount.expiry.set(None);
        let window = mount.panel.window().as_weak();
        let owner = self.owner.clone();
        let shell = self.shell.clone();
        let expiry = mount.expiry.clone();
        mount.timer.start(
            TimerMode::SingleShot,
            deadline.saturating_duration_since(now),
            move || {
                let outcome = if let Ok(mut slot) = owner.popup_slot().lock() {
                    match receipt.dismiss(&mut slot, || shell.enqueue_dismiss(window.clone())) {
                        Ok(true) => Dismissal::Enqueued,
                        Ok(false) => Dismissal::Replaced,
                        Err(_) => Dismissal::EnqueueRejected,
                    }
                } else {
                    Dismissal::OwnerUnavailable
                };
                expiry.set(Some(outcome));
            },
        );
        ArmClose::Armed
    }

    pub fn last_dismissal(&self) -> Option<Dismissal> {
        self.mounted.as_ref().and_then(|m| m.expiry.get())
    }

    /// External hosts use this to dispose the bound surface only after the
    /// original action executor has acknowledged its own closing effect.
    pub fn forget_closed(&mut self) -> Result<bool, String> {
        let absent = self
            .owner
            .popup_slot()
            .lock()
            .map_err(|_| "popup owner unavailable")?
            .is_none();
        if absent && self.mounted.is_some() {
            self.retire_presenter()?;
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests;
