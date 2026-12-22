//! AppKit policy for an already-owned, borderless tray overlay window.
//! The caller borrows it on the AppKit main lane. The content provider still
//! owns its actual input responder, lifetime, and renderer-specific transport.

use objc2::rc::Retained;
use objc2_app_kit::{NSView, NSWindow, NSWindowStyleMask};
use objc2_foundation::NSPoint;

pub(super) struct AppKitOverlayPanel<'a> {
    window: &'a NSWindow,
}

impl<'a> AppKitOverlayPanel<'a> {
    pub(super) fn new(window: &'a NSWindow) -> Self {
        Self { window }
    }

    /// Setting the mask can change the responder. Ask the content provider for
    /// its actual input view only after this operation, then restore it.
    pub(super) fn configure_input<E>(
        &self,
        resolve_input_view: impl FnOnce(&NSWindow) -> Result<Retained<NSView>, E>,
    ) -> Result<bool, E> {
        self.window
            .setStyleMask(self.window.styleMask() | NSWindowStyleMask::NonactivatingPanel);
        let responder = resolve_input_view(self.window)?;
        Ok(self.window.makeFirstResponder(Some(&responder)))
    }

    /// Make only this panel key. Do not activate the application or main window.
    pub(super) fn take_key_without_activation(&self) {
        self.window.makeKeyAndOrderFront(None);
    }

    /// Project global AppKit points to the full content area's top-left
    /// origin. It is up to the mounted provider to consume these coordinates.
    pub(super) fn content_top_left_point(&self, screen: NSPoint) -> Option<(f64, f64)> {
        let point = self.window.convertPointFromScreen(screen);
        let content_view = self.window.contentView()?;
        Some((point.x, content_view.bounds().size.height - point.y))
    }
}
