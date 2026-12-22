//! Explicit tray actions that reveal the main application window.
//!
//! Overlay reveal/focus itself never calls this port. The window host still owns
//! the single pending destination slot and the native show/navigation transport.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayMainTarget {
    Nodes,
    Settings,
    SettingsHelper,
    HelperRecovery,
}

impl TrayMainTarget {
    const ALL: [Self; 4] = [
        Self::Nodes,
        Self::Settings,
        Self::SettingsHelper,
        Self::HelperRecovery,
    ];

    pub fn from_wire(value: &str) -> Option<Self> {
        let value = value.trim();
        Self::ALL
            .into_iter()
            .find(|target| target.as_wire_name() == value)
    }

    pub const fn as_wire_name(self) -> &'static str {
        match self {
            Self::Nodes => "nodes",
            Self::Settings => "settings",
            Self::SettingsHelper => "settings-helper",
            Self::HelperRecovery => "helper-recovery",
        }
    }
}

/// The existing one-slot navigation intent, owned by the main window host.
/// A new target replaces the old target. The next real reader takes it once,
/// whether it renders from a cold seed or pulls after subscribing.
#[derive(Default)]
pub struct PendingTrayMainDestination {
    next: std::sync::Mutex<Option<TrayMainTarget>>,
}

impl PendingTrayMainDestination {
    pub fn record(&self, target: TrayMainTarget) {
        if let Ok(mut next) = self.next.lock() {
            *next = Some(target);
        }
    }

    #[must_use]
    pub fn take(&self) -> Option<TrayMainTarget> {
        self.next.lock().ok().and_then(|mut next| next.take())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayMainRequest {
    Show,
    Navigate(TrayMainTarget),
    /// The native menu is not the custom overlay. Reveal the same window
    /// without cancelling an overlay lifecycle or touching navigation.
    RevealFromNativeMenu,
}

/// Runs on the caller's existing host/event path; no extra window or state
/// owner is created. The destination is registered even if an existing
/// renderer is not listening yet.
pub trait TrayMainWindowHost {
    fn main_window_exists(&mut self) -> bool;
    fn record_pending_destination(&mut self, target: TrayMainTarget);
    fn dismiss_tray_overlay(&mut self);
    fn show_main_window(&mut self);
    fn notify_existing_main_window(&mut self, target: TrayMainTarget);
}

impl TrayMainRequest {
    pub fn from_legacy_screen(screen: Option<&str>) -> Self {
        screen
            .and_then(TrayMainTarget::from_wire)
            .map_or(Self::Show, Self::Navigate)
    }

    pub fn dispatch(self, host: &mut impl TrayMainWindowHost) {
        if self == Self::RevealFromNativeMenu {
            host.show_main_window();
            return;
        }
        let already_open = host.main_window_exists();
        if let Self::Navigate(target) = self {
            host.record_pending_destination(target);
        }
        host.dismiss_tray_overlay();
        host.show_main_window();
        if let (Self::Navigate(target), true) = (self, already_open) {
            host.notify_existing_main_window(target);
        }
    }
}

#[cfg(test)]
mod tests;
