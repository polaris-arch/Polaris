//! Host-neutral action admission at the current popup owner; no effects run here.
use std::num::NonZeroU64;

use super::{projection::PopupView, PopupAction, PopupSession, PopupTransport};

/// Identity of the window/frame from which a typed native intent originated.
/// A renderer can carry this receipt, but only the current session can admit it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopupActionReceipt {
    generation: NonZeroU64,
    publication_revision: NonZeroU64,
}

impl PopupView<'_> {
    #[must_use]
    pub fn action_receipt(&self) -> PopupActionReceipt {
        PopupActionReceipt {
            generation: self.generation,
            publication_revision: self.publication_revision,
        }
    }
}

impl PopupActionReceipt {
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
            if receipt.publication_revision.get() != session.publication_revision
                && action != PopupAction::Close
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

#[cfg(test)]
mod tests;
