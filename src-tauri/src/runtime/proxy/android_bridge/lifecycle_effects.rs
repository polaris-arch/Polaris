//! Borrowed, host-neutral execution of the Android follow-and-invalidate effect.
//! The caller supplies its existing executor and renderer invalidation route.

use std::sync::Arc;

use crate::runtime::AppRuntime;

use super::super::ProxyRuntime;

/// The host can schedule a reconciliation, not start or stop a Core.
#[must_use = "submit the follow work to the current host executor"]
pub(super) struct FollowSystemWork(Arc<ProxyRuntime>);

impl FollowSystemWork {
    pub(super) fn from_runtime(runtime: &AppRuntime) -> Self {
        Self(Arc::clone(&runtime.proxy))
    }

    pub(super) async fn run(self) {
        // The hint is not an exact-generation receipt. The existing runtime
        // re-observes its generation and exact Android service owner itself.
        self.0.adopt_system_core().await;
    }
}

/// Capture only the current managed runtime. Request the same immediate UI
/// reread after submission; do not wait for or inline reconciliation.
pub(super) fn follow_system_and_invalidate(
    work: Option<FollowSystemWork>,
    enqueue: impl FnOnce(FollowSystemWork),
    invalidate: impl FnOnce(),
) {
    if let Some(work) = work {
        enqueue(work);
    }
    invalidate();
}
