//! Read-only desktop popup view, borrowed from the existing popup owner.
//! It does not create a window, schedule a timer, or handle an action.
use std::{num::NonZeroU64, time::Duration};

use super::{
    PopupAction, PopupSession, PopupTransport, UpdatePopupState, DONE_AUTO_CLOSE_MS,
    NO_UPDATE_AUTO_CLOSE_MS, POPUP_WIDTH,
};
use crate::state::PopupPhase;

/// One synchronous read from the live popup session. A host must not show a
/// window without a seeded view, or treat its view as authority to dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupView<'a> {
    pub generation: NonZeroU64,
    /// Identity of this state publication within the owned window generation.
    pub publication_revision: NonZeroU64,
    /// Identity of the invitation, stable across progress frames.
    pub invitation_revision: NonZeroU64,
    pub width: u32,
    pub height: u32,
    pub body: PopupBody<'a>,
    /// Corner close and Escape remain accepted even if the phase has advanced.
    pub close_action: PopupAction,
    /// Legacy order, excluding the corner close button.
    pub row_actions: &'static [PopupAction],
}

/// Facts only: layout, translation, and formatting are the renderer's job.
/// Done means a download receipt, not an installation or a no-update result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupBody<'a> {
    Remind {
        version: Option<&'a str>,
        current_version: Option<&'a str>,
    },
    Progress {
        percentage: u8,
        transfer: Option<PopupTransfer>,
        mirror: bool,
    },
    Done {
        version: Option<&'a str>,
        file_name: Option<&'a str>,
    },
    NoUpdate {
        requested_version: Option<&'a str>,
    },
    Error {
        /// A key for localized lookup, never raw diagnostic display text.
        code: Option<&'a str>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupTransfer {
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
}

impl<T: PopupTransport> PopupSession<T> {
    /// Read the same authoritative state seeded by open and replaced before
    /// transport delivery. Does not serialize or replay. Reset returns None.
    #[must_use]
    pub fn view(&self) -> Option<PopupView<'_>> {
        let generation = NonZeroU64::new(self.generation())?;
        let publication_revision = NonZeroU64::new(self.publication_revision)?;
        let state = self.last_state()?;
        let (body, row_actions) = project(state);
        Some(PopupView {
            generation,
            publication_revision,
            invitation_revision: NonZeroU64::new(self.invitation_revision)?,
            width: POPUP_WIDTH,
            height: state.height(),
            body,
            close_action: PopupAction::Close,
            row_actions,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalPhase {
    Downloaded,
    NoUpdate,
}

/// A delayed dismissal can only act on the terminal publication that armed it.
/// The publication's phase also supplies its delay; a host cannot re-pair it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupAutoClose {
    generation: NonZeroU64,
    publication_revision: NonZeroU64,
    terminal: TerminalPhase,
}

impl<T: PopupTransport> PopupSession<T> {
    /// Obtain a close receipt only while the expected terminal phase is current.
    #[must_use]
    pub fn auto_close_receipt(&self, expected: PopupPhase) -> Option<PopupAutoClose> {
        let terminal = match expected {
            PopupPhase::Done => TerminalPhase::Downloaded,
            PopupPhase::NoUpdate => TerminalPhase::NoUpdate,
            _ => return None,
        };
        if self.last_state()?.phase != expected {
            return None;
        }
        Some(PopupAutoClose {
            generation: NonZeroU64::new(self.generation())?,
            publication_revision: NonZeroU64::new(self.publication_revision)?,
            terminal,
        })
    }
}

impl PopupAutoClose {
    /// Existing phase-specific dwell time, tied to this exact publication.
    #[must_use]
    pub const fn delay(self) -> Duration {
        Duration::from_millis(match self.terminal {
            TerminalPhase::Downloaded => DONE_AUTO_CLOSE_MS,
            TerminalPhase::NoUpdate => NO_UPDATE_AUTO_CLOSE_MS,
        })
    }

    /// The host binds the timer only to the mounted window for this generation.
    #[must_use]
    pub fn generation(self) -> NonZeroU64 {
        self.generation
    }

    /// The caller must check the actual owner, never a last rendered view.
    #[must_use]
    pub fn matches<T: PopupTransport>(self, session: &PopupSession<T>) -> bool {
        session.generation() == self.generation.get()
            && session.publication_revision == self.publication_revision.get()
            && session.last_state().is_some()
    }

    /// Under the host's existing session lock, close only through the
    /// transport attached to this exact terminal publication. Its nonblocking
    /// enqueue must target the window instance, not a lookup by label.
    ///
    /// Success consumes the session, not proof of physical destruction.
    /// Only the platform's lifecycle event can supply that evidence.
    ///
    /// # Errors
    /// The window was not attached or its transport refused the enqueue. The
    /// matched session remains current on error.
    pub fn dismiss_attached<T: PopupTransport>(
        self,
        slot: &mut Option<PopupSession<T>>,
    ) -> Result<bool, String> {
        let Some(session) = slot.as_ref().filter(|session| self.matches(session)) else {
            return Ok(false);
        };
        session.transport().enqueue_close()?;
        *slot = None;
        Ok(true)
    }
}

fn project(state: &UpdatePopupState) -> (PopupBody<'_>, &'static [PopupAction]) {
    use PopupAction::{Cancel, Close, Later, ManualDownload, Retry, Skip, Update, ViewLog};
    let version = state.version.as_deref();
    match state.phase {
        PopupPhase::Remind => (
            PopupBody::Remind {
                version,
                current_version: state.current_version.as_deref(),
            },
            &[Skip, ViewLog, Later, Update],
        ),
        PopupPhase::Progress => (
            PopupBody::Progress {
                percentage: state.percentage.unwrap_or(0).min(100),
                transfer: state.received_bytes.map(|received_bytes| PopupTransfer {
                    received_bytes,
                    total_bytes: state.total_bytes.filter(|total| *total > 0),
                }),
                mirror: state.mirror,
            },
            // The existing owner closes the popup only. It never cancels a fetch.
            &[Cancel],
        ),
        PopupPhase::Done => (
            PopupBody::Done {
                version: nonblank(version),
                // Match the legacy renderer, which strips both Windows and POSIX
                // separators for display. The owner keeps the full install path.
                file_name: nonblank(
                    state
                        .file_path
                        .as_deref()
                        .and_then(|path| path.rsplit(['/', '\\']).next()),
                ),
            },
            &[],
        ),
        PopupPhase::NoUpdate => (
            PopupBody::NoUpdate {
                requested_version: version.filter(|version| !version.is_empty()),
            },
            &[],
        ),
        PopupPhase::Error => (
            PopupBody::Error {
                code: state.error_code.as_deref(),
            },
            &[Close, ManualDownload, Retry],
        ),
    }
}

fn nonblank(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::popup::UpdateErrCode;

    #[derive(Default)]
    struct ProbeTransport {
        fail: Cell<bool>,
        sends: Cell<usize>,
        resizes: Cell<usize>,
    }

    impl PopupTransport for ProbeTransport {
        fn send_state(&self, _: crate::popup::PopupPublication<'_>) -> Result<(), String> {
            self.sends.set(self.sends.get() + 1);
            if self.fail.get() {
                Err("test delivery failure".into())
            } else {
                Ok(())
            }
        }

        fn set_content_height(&self, _: u32) -> Result<(), String> {
            self.resizes.set(self.resizes.get() + 1);
            Ok(())
        }
    }

    #[test]
    fn seeded_first_frame_and_reopened_generation_belong_to_actual_session() {
        let mut session = PopupSession::new(ProbeTransport::default());
        assert!(session.view().is_none());
        let initial = session.open(UpdatePopupState::remind("v2", "v1"));
        let view = session.view().unwrap();
        assert_eq!((view.width, view.height), (initial.width, initial.height));
        assert_eq!((view.width, view.height), (380, 184));
        assert_eq!(
            view.body,
            PopupBody::Remind {
                version: Some("v2"),
                current_version: Some("v1")
            }
        );
        assert_eq!(view.close_action, PopupAction::Close);
        let generation = view.generation;
        assert_eq!(view.publication_revision.get(), 1);
        assert_eq!(
            session.transport().sends.get(),
            0,
            "first read is not a push"
        );
        session.reset();
        assert!(session.view().is_none());
        let mut reopened = PopupSession::new(ProbeTransport::default());
        reopened.open(UpdatePopupState::remind("v3", "v1"));
        assert!(reopened.view().unwrap().generation > generation);
        assert_eq!(reopened.view().unwrap().publication_revision.get(), 1);
    }

    #[test]
    fn newest_view_survives_failed_delivery_and_actual_owner_can_replay() {
        let mut session = PopupSession::new(ProbeTransport::default());
        session.open(UpdatePopupState::remind("v2", "v1"));
        let generation = session.view().unwrap().generation;
        session.transport().fail.set(true);
        assert!(session
            .reuse(UpdatePopupState::progress(45, Some(9), Some(20)))
            .is_err());
        let view = session.view().unwrap();
        assert_eq!(view.generation, generation);
        assert_eq!(view.publication_revision.get(), 2);
        assert_eq!(view.height, 116);
        assert_eq!(
            view.body,
            PopupBody::Progress {
                percentage: 45,
                transfer: Some(PopupTransfer {
                    received_bytes: 9,
                    total_bytes: Some(20)
                }),
                mirror: false,
            }
        );
        assert_eq!(session.transport().resizes.get(), 1);
        session.transport().fail.set(false);
        assert!(session.replay().unwrap());
        assert_eq!(session.view().unwrap(), view);
        assert_eq!(session.transport().sends.get(), 2);
    }

    #[test]
    fn render_actions_exactly_match_legacy_order_and_owner_allows_escape_in_every_phase() {
        use PopupAction::*;
        let rows: [(PopupPhase, &[PopupAction]); 5] = [
            (PopupPhase::Remind, &[Skip, ViewLog, Later, Update]),
            (PopupPhase::Progress, &[Cancel]),
            (PopupPhase::Done, &[]),
            (PopupPhase::NoUpdate, &[]),
            (PopupPhase::Error, &[Close, ManualDownload, Retry]),
        ];
        let mut session = PopupSession::new(ProbeTransport::default());
        for phase in PopupPhase::ALL {
            session.open(UpdatePopupState {
                phase,
                ..UpdatePopupState::default()
            });
            let view = session.view().unwrap();
            assert_eq!(
                view.row_actions,
                rows.iter().find(|row| row.0 == phase).unwrap().1
            );
            assert_eq!(view.close_action, Close);
            assert!(view.close_action.is_valid_for(phase));
            assert!(view
                .row_actions
                .iter()
                .all(|action| action.is_valid_for(phase)));
        }
        assert!(ViewLog.is_non_resolving());
    }

    #[test]
    fn progress_preserves_real_byte_facts_and_never_invents_a_denominator() {
        let mut session = PopupSession::new(ProbeTransport::default());
        let mut progress = UpdatePopupState::progress(200, Some(0), Some(0));
        progress.mirror = true;
        session.open(progress);
        assert_eq!(
            session.view().unwrap().body,
            PopupBody::Progress {
                percentage: 100,
                transfer: Some(PopupTransfer {
                    received_bytes: 0,
                    total_bytes: None
                }),
                mirror: true,
            }
        );
        session
            .reuse(UpdatePopupState::progress(19, None, Some(320)))
            .unwrap();
        assert_eq!(
            session.view().unwrap().body,
            PopupBody::Progress {
                percentage: 19,
                transfer: None,
                mirror: false,
            }
        );
    }

    #[test]
    fn done_no_update_and_failure_do_not_share_receipts_or_expose_details() {
        let mut session = PopupSession::new(ProbeTransport::default());
        session.open(UpdatePopupState::remind("v2", "v1"));
        for path in [
            "/private/cache/Polaris.deb",
            r"C:\Users\private\Polaris.deb",
        ] {
            session.reuse(UpdatePopupState::done(None, path)).unwrap();
            assert_eq!(
                session.view().unwrap().body,
                PopupBody::Done {
                    version: Some("v2"),
                    file_name: Some("Polaris.deb"),
                }
            );
            assert_eq!(
                session.last_state().unwrap().file_path.as_deref(),
                Some(path)
            );
        }
        session.reuse(UpdatePopupState::no_update(None)).unwrap();
        let no_update = session.view().unwrap();
        assert_eq!(no_update.height, 116);
        assert_eq!(
            no_update.body,
            PopupBody::NoUpdate {
                requested_version: Some("v2")
            }
        );
        session
            .reuse(UpdatePopupState::error(
                UpdateErrCode::RecheckFailed,
                "private details",
            ))
            .unwrap();
        let failed = session.view().unwrap();
        assert_eq!(failed.height, 152);
        assert_eq!(
            failed.body,
            PopupBody::Error {
                code: Some(UpdateErrCode::RecheckFailed.wire())
            }
        );
    }
}
