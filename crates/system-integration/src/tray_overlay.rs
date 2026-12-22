//! Desktop tray overlay activation custody, shared by window hosts.
//!
//! The owning shell keeps one instance under its existing lock. This module
//! does not own a platform window. Native-menu selection, clicks, prewarm,
//! renderer readiness and UI-thread dispatch are supplied by the owning host.
//! Only a claimed user reveal can drive the host presenter below.

use std::time::Duration;

pub mod main_window;

const REOPEN_DEBOUNCE: Duration = Duration::from_millis(300);

/// A trusted tray click observes visibility before checking the dismiss
/// clock. The host must route only `RequestOpen` to the lifecycle owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayClick {
    DismissVisible,
    SuppressReopen,
    RequestOpen,
}

impl OverlayClick {
    #[must_use]
    pub fn classify(visible: bool, since_hidden: impl FnOnce() -> Option<Duration>) -> Self {
        if visible {
            Self::DismissVisible
        } else if since_hidden().is_some_and(|elapsed| elapsed < REOPEN_DEBOUNCE) {
            // The tray icon click can itself have blurred and hidden the panel.
            Self::SuppressReopen
        } else {
            Self::RequestOpen
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayOpenAction {
    ShowNow { receipt: OverlayReveal },
    AwaitReady,
    QueueBuild { generation: u64 },
}

/// A queued reveal belongs to one window generation **and one user open**.
/// A reused warm window can have multiple requests without changing generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayReveal {
    generation: u64,
    request: u64,
}

/// A layout refresh delivered to the same mounted renderer. Geometry changes
/// are not a visibility or focus event and must not restart interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayLayoutUpdate {
    /// A claimed reveal has successfully shown this window.
    Shown,
    /// Display geometry changed; only remeasure existing content.
    GeometryChanged,
}

/// The presentation operations of the current overlay window, on its UI lane.
/// Taking input must preserve the host's overlay activation policy; it is not
/// an instruction to activate the main window or application.
pub trait OverlayPresenter {
    type ShowError;

    fn place_against_anchor(&mut self);
    fn show_overlay(&mut self) -> Result<(), Self::ShowError>;
    fn refresh_overlay_layout(&mut self, update: OverlayLayoutUpdate);
    fn take_overlay_input(&mut self);
}

/// One claimed user reveal. Do not move this across UI dispatch turns.
/// It is neither copyable nor constructible by the window host.
pub struct ClaimedOverlayReveal(());

impl ClaimedOverlayReveal {
    pub fn present<P: OverlayPresenter>(self, presenter: &mut P) -> Result<(), P::ShowError> {
        presenter.place_against_anchor();
        presenter.show_overlay()?;
        presenter.place_against_anchor();
        presenter.refresh_overlay_layout(OverlayLayoutUpdate::Shown);
        presenter.take_overlay_input();
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Pending(OverlayReveal),
    Queued(OverlayReveal),
}

#[derive(Default)]
pub struct OverlayLifecycle {
    generation: u64,
    next_request: u64,
    build_queued: bool,
    renderer_ready: bool,
    request: Option<Request>,
}

impl OverlayLifecycle {
    /// Prewarm never creates a user reveal request.
    pub fn request_prewarm(&mut self, window_exists: bool) -> Option<u64> {
        if window_exists || self.build_queued {
            return None;
        }
        Some(self.begin_build())
    }

    fn begin_build(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.build_queued = true;
        self.renderer_ready = false;
        self.request = None;
        self.generation
    }

    /// A trusted tray click requests an overlay, not main window activation.
    /// Repeated clicks during a cold build share the pending open.
    pub fn request_open(&mut self, window_exists: bool) -> OverlayOpenAction {
        let new_build = !window_exists && !self.build_queued;
        if new_build {
            self.begin_build();
        }
        if self.request.is_none() {
            self.next_request = self.next_request.wrapping_add(1);
            self.request = Some(Request::Pending(OverlayReveal {
                generation: self.generation,
                request: self.next_request,
            }));
        }
        if new_build {
            return OverlayOpenAction::QueueBuild {
                generation: self.generation,
            };
        }
        if window_exists && self.renderer_ready {
            if let Some(receipt) = self.queue_reveal() {
                return OverlayOpenAction::ShowNow { receipt };
            }
        }
        OverlayOpenAction::AwaitReady
    }

    pub fn build_finished(&mut self, generation: u64, success: bool) {
        if self.generation != generation {
            return;
        }
        self.build_queued = false;
        if !success {
            self.renderer_ready = false;
            self.request = None;
        }
    }

    /// A ready callback may enqueue at most one reveal; replay or a duplicate
    /// ready callback never creates another foreground/focus operation.
    pub fn mark_ready(&mut self, generation: u64) -> Option<OverlayReveal> {
        if self.generation != generation || generation == 0 {
            return None;
        }
        self.renderer_ready = true;
        self.queue_reveal()
    }

    fn queue_reveal(&mut self) -> Option<OverlayReveal> {
        let Some(Request::Pending(receipt)) = self.request else {
            return None;
        };
        self.request = Some(Request::Queued(receipt));
        Some(receipt)
    }

    /// Called on the UI lane, after finding the actual window handle and
    /// immediately before revealing it. The owner consumes the permit under
    /// its lock, but the platform show/focus itself must run outside the lock.
    pub fn claim_reveal(&mut self, receipt: OverlayReveal) -> Option<ClaimedOverlayReveal> {
        (self.renderer_ready && self.cancel_reveal(receipt)).then_some(ClaimedOverlayReveal(()))
    }

    /// Roll back a failed delivery or missing window without clearing a newer
    /// request. The next explicit user click is free to request a new one.
    pub fn cancel_reveal(&mut self, receipt: OverlayReveal) -> bool {
        if self.generation == receipt.generation && self.request == Some(Request::Queued(receipt)) {
            self.request = None;
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn building(&self) -> bool {
        self.build_queued
    }

    #[must_use]
    pub fn build_is_current(&self, generation: u64) -> bool {
        self.generation == generation && self.build_queued
    }

    #[must_use]
    pub fn waiting_for_renderer(&self, generation: u64) -> bool {
        self.generation == generation && !self.renderer_ready
    }

    /// Ignore a hidden cold-build blur; a visible dismiss or explicit cancel
    /// revokes only the current open, whether pending or already queued.
    pub fn dismiss(&mut self, visible: bool, explicit: bool) {
        if visible || explicit {
            self.request = None;
        }
    }

    pub fn reset(&mut self) {
        // Invalidate old renderer callbacks and old reveal receipts.
        self.generation = self.generation.wrapping_add(1);
        self.build_queued = false;
        self.renderer_ready = false;
        self.request = None;
    }
}

pub mod placement;

#[cfg(test)]
mod tests;
