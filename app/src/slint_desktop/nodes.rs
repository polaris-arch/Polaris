//! Saved exit caption for the stopped desktop Home view.
use crate::runtime::config::ConfigPublicationCursor;
use serde_json::Value;

use super::SlintExitLabel;

#[derive(Default)]
pub struct SlintSavedExitCursor(pub(super) ConfigPublicationCursor);

#[derive(Debug, PartialEq, Eq)]
pub enum SlintSavedExitRead {
    Unchanged,
    Unavailable,
    Snapshot(SlintExitLabel),
}

pub(super) fn saved_home_exit(config: &Value) -> SlintExitLabel {
    use polaris_application_ui::ExitLabel;
    match crate::slint_host::catalog::saved_home_exit(config) {
        ExitLabel::Unknown => SlintExitLabel::Unknown,
        ExitLabel::Direct => SlintExitLabel::Direct,
        ExitLabel::Blocked => SlintExitLabel::Blocked,
        ExitLabel::Named(name) => SlintExitLabel::Named(name),
    }
}

#[cfg(test)]
mod tests;
