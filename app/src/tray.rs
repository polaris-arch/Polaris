//! Shared tray menu data and native update receipts.

#[cfg(desktop)]
mod commands;
mod model;
mod platform;

#[cfg(desktop)]
pub(crate) use commands::{check_for_tray_update, TrayUpdateCheckFailure, TrayUpdateCheckReceipt};
pub use model::apply_fake_ip_tun_entry;
#[cfg(desktop)]
pub use model::{resolve_tray_state, tooltip_text, TrayState, ROUTING_MODES, TAKEOVER_KINDS};
#[cfg(desktop)]
pub use model::{routing_key, takeover_key};
#[cfg(target_os = "macos")]
pub(crate) use platform::TRAY_AUTOSAVE_NAME;

#[cfg(all(desktop, test))]
mod tests;
