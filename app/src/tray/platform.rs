//! Persistent identity for the native macOS tray icon.

/// AppKit stores the user's menu bar placement under this key.
#[cfg(any(target_os = "macos", all(desktop, test)))]
pub const TRAY_AUTOSAVE_NAME: &str = "com.polaris.app.tray";
