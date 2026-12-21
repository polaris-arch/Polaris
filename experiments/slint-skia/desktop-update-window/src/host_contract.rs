//! Candidate native host requirements, not an OS adapter. No native provider
//! opts into this contract yet. The Tauri route is unchanged.
use std::num::NonZeroU64;

use polaris_updater::popup::projection::PopupView;

/// All receipts must be gathered for the current OS backend and compositor.
/// A platform label alone cannot grant admission.
#[derive(Debug, Default, Clone, Copy)]
pub struct NativeEvidence {
    pub shared_owner: bool,
    pub seeded_before_show: bool,
    pub legacy_anchor: bool,
    pub no_activation_on_show: bool,
    pub interactive_without_taskbar: bool,
    pub live_appearance: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    Tauri,
    NativeCandidate,
}

impl NativeEvidence {
    #[must_use]
    pub fn route(self) -> Route {
        if self.shared_owner
            && self.seeded_before_show
            && self.legacy_anchor
            && self.no_activation_on_show
            && self.interactive_without_taskbar
            && self.live_appearance
        {
            Route::NativeCandidate
        } else {
            Route::Tauri
        }
    }
}

/// The actual legacy input is full monitor physical bounds, NOT its work area.
#[derive(Debug, Clone, Copy)]
pub struct MonitorBounds {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Anchor {
    BottomRight { x: i32, y: i32 },
    KeepHostDefault,
}

fn legacy_anchor(monitor: Option<MonitorBounds>, (width, height): (u32, u32)) -> Anchor {
    let Some(m) = monitor.filter(|m| m.scale.is_finite() && m.scale > 0.0) else {
        return Anchor::KeepHostDefault;
    };
    // Legacy order: divide by scale, truncate towards zero, subtract content
    // dimension and then the 16px margin.
    let edge = |origin, length| f64::from(origin) / m.scale + f64::from(length) / m.scale;
    let axis = |edge: f64, extent: u32| {
        let position = edge.trunc() - f64::from(extent) - 16.0;
        (position.is_finite() && position >= f64::from(i32::MIN) && position <= f64::from(i32::MAX))
            .then_some(position as i32)
    };
    match (
        axis(edge(m.left, m.width), width),
        axis(edge(m.top, m.height), height),
    ) {
        (Some(x), Some(y)) => Anchor::BottomRight { x, y },
        _ => Anchor::KeepHostDefault,
    }
}

/// Required order, not capabilities inferred from a generic Window::show().
#[derive(Debug, PartialEq, Eq)]
pub enum OpenStep {
    /// Fixed, opaque, frameless, topmost, excluded from the taskbar.
    PrepareHiddenPopup,
    SeedAndPlace(Anchor),
    ShowWithoutActivation,
}

/// Mint both stamps at an authoritative read/publication, not on arrival.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadTicket {
    pub owner_revision: NonZeroU64,
    pub appearance_revision: NonZeroU64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RefreshPlan {
    NoChange,
    WrongWindow,
    /// Do not display either half of this invalidated read.
    ReRead,
    Apply {
        resize: Option<(u32, u32)>,
    },
}

/// One window presentation lane. No timer, close, or action is run by it.
pub struct WindowLease {
    generation: NonZeroU64,
    latest: ReadTicket,
    size: (u32, u32),
}

impl WindowLease {
    #[must_use]
    pub fn stage(
        ticket: ReadTicket,
        view: &PopupView<'_>,
        monitor: Option<MonitorBounds>,
    ) -> (Self, [OpenStep; 3]) {
        let size = (view.width, view.height);
        (
            Self {
                generation: view.generation,
                latest: ticket,
                size,
            },
            [
                OpenStep::PrepareHiddenPopup,
                OpenStep::SeedAndPlace(legacy_anchor(monitor, size)),
                OpenStep::ShowWithoutActivation,
            ],
        )
    }

    /// The host applies the accepted view and appearance on this same lane.
    /// Match old resize-in-place behavior: no anchor movement on refresh.
    pub fn accept(&mut self, ticket: ReadTicket, view: &PopupView<'_>) -> RefreshPlan {
        if view.generation != self.generation {
            return RefreshPlan::WrongWindow;
        }
        if ticket.owner_revision < self.latest.owner_revision
            || ticket.appearance_revision < self.latest.appearance_revision
        {
            return RefreshPlan::ReRead;
        }
        if ticket == self.latest {
            return RefreshPlan::NoChange;
        }
        let size = (view.width, view.height);
        let resize = (self.size != size).then_some(size);
        self.size = size;
        self.latest = ticket;
        RefreshPlan::Apply { resize }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_updater::popup::{PopupSession, PopupTransport, UpdatePopupState};

    struct NoTransport;
    impl PopupTransport for NoTransport {
        fn send_state(&self, _: &UpdatePopupState) -> Result<(), String> {
            Ok(())
        }
        fn set_content_height(&self, _: u32) -> Result<(), String> {
            Ok(())
        }
    }

    fn ticket(owner: u64, appearance: u64) -> ReadTicket {
        ReadTicket {
            owner_revision: NonZeroU64::new(owner).unwrap(),
            appearance_revision: NonZeroU64::new(appearance).unwrap(),
        }
    }

    #[test]
    fn unverified_native_backend_keeps_tauri() {
        assert_eq!(NativeEvidence::default().route(), Route::Tauri);
        let full = NativeEvidence {
            shared_owner: true,
            seeded_before_show: true,
            legacy_anchor: true,
            no_activation_on_show: true,
            interactive_without_taskbar: true,
            live_appearance: true,
        };
        for evidence in [
            NativeEvidence {
                shared_owner: false,
                ..full
            },
            NativeEvidence {
                seeded_before_show: false,
                ..full
            },
            NativeEvidence {
                legacy_anchor: false,
                ..full
            },
            NativeEvidence {
                no_activation_on_show: false,
                ..full
            },
            NativeEvidence {
                interactive_without_taskbar: false,
                ..full
            },
            NativeEvidence {
                live_appearance: false,
                ..full
            },
        ] {
            assert_eq!(evidence.route(), Route::Tauri);
        }
        assert_eq!(full.route(), Route::NativeCandidate);
    }

    #[test]
    fn legacy_anchor_is_planned_before_non_activating_show() {
        let mut owner = PopupSession::new(NoTransport);
        owner.open(UpdatePopupState::remind("v2", "v1"));
        let view = owner.view().unwrap();
        for (monitor, anchor) in [
            (
                Some(MonitorBounds {
                    left: 0,
                    top: 0,
                    width: 1920,
                    height: 1080,
                    scale: 1.0,
                }),
                Anchor::BottomRight { x: 1524, y: 880 },
            ),
            (
                Some(MonitorBounds {
                    left: -1540,
                    top: -2200,
                    width: 1520,
                    height: 2160,
                    scale: 1.5,
                }),
                Anchor::BottomRight { x: -409, y: -226 },
            ),
            (
                Some(MonitorBounds {
                    left: 2560,
                    top: 0,
                    width: 2560,
                    height: 1600,
                    scale: 2.0,
                }),
                Anchor::BottomRight { x: 2164, y: 600 },
            ),
            (None, Anchor::KeepHostDefault),
            (
                Some(MonitorBounds {
                    left: 0,
                    top: 0,
                    width: 1920,
                    height: 1080,
                    scale: 0.0,
                }),
                Anchor::KeepHostDefault,
            ),
        ] {
            assert_eq!(
                WindowLease::stage(ticket(1, 1), &view, monitor).1,
                [
                    OpenStep::PrepareHiddenPopup,
                    OpenStep::SeedAndPlace(anchor),
                    OpenStep::ShowWithoutActivation,
                ],
            );
        }
    }

    #[test]
    fn refresh_keeps_anchor_and_rejects_stale_owner_or_appearance() {
        let mut owner = PopupSession::new(NoTransport);
        owner.open(UpdatePopupState::remind("v2", "v1"));
        let mut lease = WindowLease::stage(ticket(1, 1), &owner.view().unwrap(), None).0;
        assert_eq!(
            lease.accept(ticket(1, 1), &owner.view().unwrap()),
            RefreshPlan::NoChange
        );
        owner
            .reuse(UpdatePopupState::progress(10, Some(7), None))
            .unwrap();
        assert_eq!(
            lease.accept(ticket(2, 1), &owner.view().unwrap()),
            RefreshPlan::Apply {
                resize: Some((380, 116))
            }
        );
        assert_eq!(
            lease.accept(ticket(2, 2), &owner.view().unwrap()),
            RefreshPlan::Apply { resize: None }
        );
        assert_eq!(
            lease.accept(ticket(3, 1), &owner.view().unwrap()),
            RefreshPlan::ReRead
        );
        assert_eq!(
            lease.accept(ticket(1, 3), &owner.view().unwrap()),
            RefreshPlan::ReRead
        );
        owner.reset();
        owner.open(UpdatePopupState::remind("v3", "v2"));
        assert_eq!(
            lease.accept(ticket(8, 8), &owner.view().unwrap()),
            RefreshPlan::WrongWindow
        );
    }
}
