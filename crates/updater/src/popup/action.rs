//! Host-neutral action admission at the current popup owner; no effects run here.
use std::num::NonZeroU64;

use super::{
    projection::{PopupAutoClose, PopupView},
    PopupAction, PopupSession, PopupTransport, UpdatePopupState,
};
use crate::state::PopupPhase;

/// Identity of the window/frame from which a typed native intent originated.
/// A renderer can carry this receipt, but only the current session can admit it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupActionReceipt {
    generation: NonZeroU64,
    publication_revision: NonZeroU64,
    invitation_revision: NonZeroU64,
}

impl PopupView<'_> {
    #[must_use]
    pub fn action_receipt(&self) -> PopupActionReceipt {
        PopupActionReceipt {
            generation: self.generation,
            publication_revision: self.publication_revision,
            invitation_revision: self.invitation_revision,
        }
    }
}

impl std::fmt::Display for PopupActionReceipt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}:{}",
            self.generation, self.publication_revision, self.invitation_revision
        )
    }
}

impl PopupActionReceipt {
    /// Parse the lossless WebView representation of the existing action
    /// receipt. These are frame identities, not credentials or permissions.
    #[must_use]
    pub fn from_wire(wire: &str) -> Option<Self> {
        fn decimal(part: &str) -> Option<NonZeroU64> {
            if !matches!(part.as_bytes().first(), Some(b'1'..=b'9'))
                || !part.bytes().all(|ch| ch.is_ascii_digit())
            {
                return None;
            }
            part.parse().ok()
        }
        let mut parts = wire.splitn(4, ':');
        let generation = decimal(parts.next()?)?;
        let publication_revision = decimal(parts.next()?)?;
        let invitation_revision = decimal(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            generation,
            publication_revision,
            invitation_revision,
        })
    }

    #[must_use]
    pub fn request(self, action: PopupAction) -> PopupActionInput {
        PopupActionInput::FromFrame(self, action)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupActionInput {
    /// Existing IPC shape contains only the selected action.
    LegacyUnstamped(PopupAction),
    FromFrame(PopupActionReceipt, PopupAction),
}

/// The owned data required by the effect dispatcher after releasing the session lock.
#[derive(Debug, PartialEq, Eq)]
pub struct AcceptedPopupAction {
    pub action: PopupAction,
    pub version: Option<String>,
    pub include_prerelease: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupActionRejection {
    Closed,
    StaleWindow,
    StalePublication,
    InvalidForPhase,
}

impl PopupActionRejection {
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Closed => "popup-closed",
            Self::StaleWindow => "stale-window",
            Self::StalePublication => "stale-publication",
            Self::InvalidForPhase => "invalid-for-phase",
        }
    }
}

/// Call with the actual owner slot held, not with a seed/replay snapshot. A
/// corner-close/Escape can close the same window after a phase change; no old
/// window gesture ("close" included) can act on a reopened native window.
/// Does not claim asynchronous effects; their existing executor owns that step.
///
/// # Errors
///
/// Returns the reason for a closed, stale or phase-invalid request.
pub fn admit_popup_action<T: PopupTransport>(
    session: Option<&PopupSession<T>>,
    input: PopupActionInput,
) -> Result<AcceptedPopupAction, PopupActionRejection> {
    let session = session.ok_or(PopupActionRejection::Closed)?;
    let state = session.last_state().ok_or(PopupActionRejection::Closed)?;
    let action = match input {
        PopupActionInput::LegacyUnstamped(action) => action,
        PopupActionInput::FromFrame(receipt, action) => {
            if receipt.generation.get() != session.generation() {
                return Err(PopupActionRejection::StaleWindow);
            }
            if receipt.invitation_revision.get() != session.invitation_revision
                || (receipt.publication_revision.get() != session.publication_revision
                    && action != PopupAction::Close)
            {
                return Err(PopupActionRejection::StalePublication);
            }
            action
        }
    };
    if !action.is_valid_for(state.phase) {
        return Err(PopupActionRejection::InvalidForPhase);
    }
    Ok(AcceptedPopupAction {
        action,
        version: state.version.clone(),
        include_prerelease: state.include_prerelease,
    })
}

/// A bootstrap-free escape may dismiss only an orphan, never any live
/// popup session. The caller holds its existing owner guard through enqueue.
pub fn dismiss_orphaned_popup<T: PopupTransport, E>(
    owner: Option<&PopupSession<T>>,
    enqueue_invoking_window_close: impl FnOnce() -> Result<(), E>,
) -> Result<bool, E> {
    if owner.is_some() {
        return Ok(false);
    }
    enqueue_invoking_window_close()?;
    Ok(true)
}

/// One explicitly accepted recheck/download. Its UI ownership ends when the
/// invitation changes, the operation reaches a non-progress phase, or the
/// window closes. Losing that ownership does not cancel the download.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupOperationReceipt {
    generation: NonZeroU64,
    operation_revision: NonZeroU64,
}

impl PopupActionReceipt {
    /// Revalidate a user dismissal under the current owner lock. Escape can
    /// follow progress across phases of the same invitation, but Skip/Later
    /// cannot overwrite a choice since that publication, and Cancel applies
    /// only while the invitation is still in progress.
    pub fn dismiss<T: PopupTransport, E>(
        self,
        slot: &mut Option<PopupSession<T>>,
        action: PopupAction,
        enqueue: impl FnOnce() -> Result<(), E>,
    ) -> Result<bool, E> {
        if !slot.as_ref().is_some_and(|session| {
            let eligible = match action {
                PopupAction::Skip | PopupAction::Later => {
                    session.publication_revision == self.publication_revision.get()
                }
                PopupAction::Close | PopupAction::Cancel => true,
                _ => false,
            };
            eligible
                && session.generation() == self.generation.get()
                && session.invitation_revision == self.invitation_revision.get()
                && session
                    .last_state()
                    .is_some_and(|state| action.is_valid_for(state.phase))
        }) {
            return Ok(false);
        }
        enqueue()?;
        *slot = None;
        Ok(true)
    }
}

impl<T: PopupTransport> PopupSession<T> {
    /// Reserve this invitation's operation and publish its initial progress
    /// atomically under the host's existing owner lock. The second return
    /// value is a transport error only: replay remains backed by the state.
    pub fn begin_operation(
        &mut self,
        admitted: PopupActionReceipt,
    ) -> Result<(PopupOperationReceipt, Option<String>), PopupActionRejection> {
        if self.generation() != admitted.generation.get() {
            return Err(PopupActionRejection::StaleWindow);
        }
        if self.publication_revision != admitted.publication_revision.get()
            || self.invitation_revision != admitted.invitation_revision.get()
        {
            return Err(PopupActionRejection::StalePublication);
        }
        if !self
            .last_state()
            .is_some_and(|state| matches!(state.phase, PopupPhase::Remind | PopupPhase::Error))
        {
            return Err(PopupActionRejection::InvalidForPhase);
        }
        let revision = self
            .publication_revision
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(PopupActionRejection::StalePublication)?;
        let transport_error = self.reuse(UpdatePopupState::progress(0, None, None)).err();
        self.operation_revision = Some(revision);
        Ok((
            PopupOperationReceipt {
                generation: admitted.generation,
                operation_revision: revision,
            },
            transport_error,
        ))
    }

    /// Apply one operation frame. The stamp is checked under the same lock
    /// that writes the publication and acquires any terminal close receipt.
    /// Stale work cannot publish, emit to the next window, or arm its timer.
    pub fn publish_operation(
        &mut self,
        receipt: PopupOperationReceipt,
        state: UpdatePopupState,
    ) -> (Option<PopupAutoClose>, Option<String>) {
        if self.generation() != receipt.generation.get()
            || self.operation_revision != Some(receipt.operation_revision)
        {
            return (None, None);
        }
        let phase = state.phase;
        let previous = self.publication_revision;
        let transport_error = self.reuse(state).err();
        let close = if self.publication_revision != previous {
            self.auto_close_receipt(phase)
        } else {
            None
        };
        (close, transport_error)
    }
}

#[cfg(test)]
mod tests;
