use objc2::{
    runtime::{AnyObject, NSObjectProtocol, Sel},
    sel, MainThreadMarker,
};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSMenuItem, NSResponder, NSWindow,
};
use objc2_foundation::{NSPoint, NSString};

use crate::i18n::key;

pub(super) struct EditAction {
    pub(super) title: &'static str,
    pub(super) key: &'static str,
    pub(super) shift: bool,
    selector: Sel,
    key_code: u16,
}

pub(super) fn actions() -> [EditAction; 6] {
    // ANSI virtual key codes accompany explicit logical characters in a
    // menu selection. Real keyboard shortcuts keep their original event.
    [
        (key::NATIVE_EDIT_UNDO, "z", false, sel!(undo:), 6),
        (key::NATIVE_EDIT_REDO, "z", true, sel!(redo:), 6),
        (key::NATIVE_EDIT_CUT, "x", false, sel!(cut:), 7),
        (key::NATIVE_EDIT_COPY, "c", false, sel!(copy:), 8),
        (key::NATIVE_EDIT_PASTE, "v", false, sel!(paste:), 9),
        (key::NATIVE_EDIT_SELECT_ALL, "a", false, sel!(selectAll:), 0),
    ]
    .map(|(title, key, shift, selector, key_code)| EditAction {
        title,
        key,
        shift,
        selector,
        key_code,
    })
}

pub(super) unsafe extern "C-unwind" fn perform(_: &AnyObject, _: Sel, item: &NSMenuItem) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let actions = actions();
    let Some(action) = actions.get(item.tag() as usize) else {
        return;
    };
    let app = NSApplication::sharedApplication(main);
    let current = app.currentEvent();
    if let Some(window) = app.modalWindow().or_else(|| app.keyWindow()) {
        let window = window.attachedSheet().unwrap_or(window);
        if let Some(responder) = window.firstResponder() {
            // Winit's text input forwards key events to Slint and doesn't
            // implement AppKit's copy:/paste:/undo: editing selectors.
            let object: &AnyObject = responder.as_ref();
            if object.class().name() == c"WinitView"
                && !responder.respondsToSelector(action.selector)
            {
                action.send_to_winit(&window, &responder, current.as_deref());
                return;
            }
        }
    }

    // Native controls and modal panels still use the standard AppKit chain.
    // SAFETY: These are standard selectors that accept an NSMenuItem sender.
    unsafe { app.sendAction_to_from(action.selector, None, Some(item.as_ref())) };
}

impl EditAction {
    fn modifiers(&self) -> NSEventModifierFlags {
        if self.shift {
            NSEventModifierFlags::Command | NSEventModifierFlags::Shift
        } else {
            NSEventModifierFlags::Command
        }
    }

    fn send_to_winit(&self, window: &NSWindow, responder: &NSResponder, current: Option<&NSEvent>) {
        let key_modifiers = NSEventModifierFlags::Command
            | NSEventModifierFlags::Shift
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option;
        if let Some(event) = current.filter(|event| {
            event.r#type() == NSEventType::KeyDown
                && event.windowNumber() == window.windowNumber()
                && event.modifierFlags() & key_modifiers == self.modifiers()
                && event
                    .charactersIgnoringModifiers()
                    .is_some_and(|keys| keys.to_string().eq_ignore_ascii_case(self.key))
        }) {
            responder.keyDown(event);
            return;
        }

        let key = NSString::from_str(self.key);
        let timestamp = current.map_or(0.0, NSEvent::timestamp);
        let key_event = |kind, flags| {
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind,
                NSPoint::new(0.0, 0.0),
                flags,
                timestamp,
                window.windowNumber(),
                None,
                &key,
                &key,
                false,
                self.key_code,
            )
        };
        let down = key_event(NSEventType::KeyDown, self.modifiers());
        let up = key_event(NSEventType::KeyUp, NSEvent::modifierFlags_class());
        if let (Some(down), Some(up)) = (down, up) {
            // Deliver only to the current app's Winit responder. The release
            // restores the actual modifiers after a menu click.
            responder.keyDown(&down);
            responder.keyUp(&up);
        }
    }
}
