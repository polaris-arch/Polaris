//! The menu bar button stays in AppKit. Only its activation and anchor cross into Slint.

use std::cell::Cell;

use objc2::{
    define_class, msg_send, rc::Retained, sel, AnyThread, DefinedClass, MainThreadMarker,
    MainThreadOnly,
};
use objc2_app_kit::{
    NSEventMask, NSImage, NSScreen, NSStatusBar, NSStatusBarButton, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSData, NSObject, NSObjectProtocol, NSSize, NSString};

use super::{PhysicalRect, Visual};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Box<dyn Fn(PhysicalRect)>]
    struct PolarisTrayAction;

    unsafe impl NSObjectProtocol for PolarisTrayAction {}

    impl PolarisTrayAction {
        #[unsafe(method(activate:))]
        fn activate(&self, button: &NSStatusBarButton) {
            let Some(window) = button.window() else { return };
            let Some(primary) = NSScreen::screens(self.mtm()).firstObject() else { return };
            let frame = window.frame();
            let scale = window.backingScaleFactor();
            // AppKit measures points from the bottom left of the primary screen.
            // Winit positions the tray overlay in physical pixels from its top left.
            (self.ivars())(PhysicalRect {
                x: frame.origin.x * scale,
                y: (primary.frame().max().y - frame.max().y) * scale,
                w: frame.size.width * scale,
                h: frame.size.height * scale,
            });
        }
    }
);

pub(super) struct NativeTray {
    item: Retained<NSStatusItem>,
    action: Retained<PolarisTrayAction>,
    current: Cell<Option<Visual>>,
}

impl NativeTray {
    pub(super) fn new(
        initial: Visual,
        click: impl Fn(PhysicalRect) + 'static,
    ) -> Result<Self, String> {
        let mtm = MainThreadMarker::new().ok_or("tray requires the AppKit main thread")?;
        let action = PolarisTrayAction::alloc(mtm).set_ivars(Box::new(click));
        // SAFETY: PolarisTrayAction is an NSObject subclass with initialized ivars.
        let action = unsafe { msg_send![super(action), init] };
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        item.setAutosaveName(Some(&NSString::from_str(crate::tray::TRAY_AUTOSAVE_NAME)));
        let tray = Self {
            item,
            action,
            current: Cell::new(None),
        };
        tray.apply(initial)?;
        let button = tray.button()?;
        button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        // SAFETY: The selector accepts this button. NativeTray owns the target
        // until the button has been disconnected on the same thread in Drop.
        unsafe {
            button.setTarget(Some(&tray.action));
            button.setAction(Some(sel!(activate:)));
        }
        Ok(tray)
    }

    fn button(&self) -> Result<Retained<NSStatusBarButton>, String> {
        self.item
            .button(self.action.mtm())
            .ok_or_else(|| "missing menu bar button".into())
    }

    pub(super) fn apply(&self, visual: Visual) -> Result<(), String> {
        if self.current.get() == Some(visual) {
            return Ok(());
        }
        let button = self.button()?;
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(visual.png()))
            .ok_or("invalid menu bar image")?;
        image.setSize(NSSize::new(22.0, 22.0));
        image.setTemplate(true);
        button.setImage(Some(&image));
        button.setToolTip(Some(&NSString::from_str(&visual.tooltip())));
        self.current.set(Some(visual));
        Ok(())
    }
}

impl Drop for NativeTray {
    fn drop(&mut self) {
        if let Ok(button) = self.button() {
            // SAFETY: No more actions may be delivered after the target is dropped.
            unsafe {
                button.setAction(None);
                button.setTarget(None);
            }
        }
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}
