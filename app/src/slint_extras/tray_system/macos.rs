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

use super::Visual;
use crate::slint_extras::tray::TrayAnchor;
use polaris_system_integration::tray_overlay::placement::{PhysicalRect, ScreenArea};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Box<dyn Fn(TrayAnchor)>]
    struct PolarisTrayAction;

    unsafe impl NSObjectProtocol for PolarisTrayAction {}

    impl PolarisTrayAction {
        #[unsafe(method(activate:))]
        fn activate(&self, button: &NSStatusBarButton) {
            let Some(window) = button.window() else { return };
            let Some(primary) = NSScreen::screens(self.mtm()).firstObject() else { return };
            let Some(screen) = window.screen() else { return };
            // Keep all coordinates in points. Adjacent displays with different
            // backing scales can overlap if each scales its own global origin.
            let top = primary.frame().max().y;
            let area = |frame: objc2_foundation::NSRect| ScreenArea {
                left: frame.origin.x.round() as i32,
                right: frame.max().x.round() as i32,
                top: (top - frame.max().y).round() as i32,
                bottom: (top - frame.origin.y).round() as i32,
            };
            let frame = window.frame();
            (self.ivars())(TrayAnchor {
                icon: PhysicalRect {
                    x: frame.origin.x,
                    y: top - frame.max().y,
                    w: frame.size.width,
                    h: frame.size.height,
                },
                screen: area(screen.frame()),
                work: area(screen.visibleFrame()),
                scale: 1.0,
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
        click: impl Fn(TrayAnchor) + 'static,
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
