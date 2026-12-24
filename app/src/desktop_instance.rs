//! Process admission for the installed desktop launcher, before profile or UI setup.

use tokio::runtime::Runtime;

mod recall_inbox;
pub(crate) use recall_inbox::RecallInbox;

#[cfg(target_os = "linux")]
#[path = "desktop_instance/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "desktop_instance/macos.rs"]
mod platform;
#[cfg(target_os = "windows")]
#[path = "desktop_instance/windows.rs"]
mod platform;

#[cfg(all(desktop, any(target_os = "linux", target_os = "windows")))]
mod session;
#[cfg(all(desktop, any(target_os = "linux", target_os = "windows")))]
pub(crate) use session::install_session;
#[cfg(all(desktop, target_os = "macos"))]
mod macos_session;
#[cfg(all(desktop, target_os = "macos"))]
pub(crate) use macos_session::{install_session, refresh_menu_labels, set_dock_visible};

pub(super) const PRODUCT_ID: &str =
    include_str!("../../packaging/desktop-product-identifier.txt").trim_ascii();

pub(crate) enum DesktopAdmission {
    Primary(DesktopInstance),
    Forwarded,
}

/// Owns the real platform listener and single-instance lease. Keep this on
/// the process owner through window close, reopen, and committed exit cleanup.
#[must_use]
pub(crate) struct DesktopInstance(platform::Lease);

/// Accept a recall only when the current process could queue it. Forwarding
/// errors cannot authorize a second runtime.
pub(crate) fn admit(
    executor: &Runtime,
    recall: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<DesktopAdmission, Box<dyn std::error::Error>> {
    Ok(match platform::admit(executor, PRODUCT_ID, recall)? {
        Some(lease) => DesktopAdmission::Primary(DesktopInstance(lease)),
        None => DesktopAdmission::Forwarded,
    })
}

impl DesktopInstance {
    pub(crate) fn release(self, executor: &Runtime) {
        self.0.release(executor);
    }
}
