//! Revoke reads of a retired main WebView document, not the runtime itself.
//!
//! The window owner calls this at PageStarted or when its destroy transaction
//! commits. A mere hide, a failed destroy, and the native Slint mailbox are not
//! document retirement. This function does not establish privacy readiness or
//! reuse either stream's tokens as authorization.

use crate::runtime::AppRuntime;

/// Retire the existing WebView label's stats/connection and log consumers.
/// The log registry is process-scoped, so it must still be cleared if setup has
/// not published AppRuntime. Neither registry is replaced by this adapter.
pub(crate) fn retire_main_webview_reads(owner: Option<&AppRuntime>) {
    if let Some(owner) = owner {
        owner.stats().clear_window("main");
    }
    crate::commands::misc::clear_log_stream_window("main");
}
