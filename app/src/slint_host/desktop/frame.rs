use polaris_slint_desktop_surface::{Dashboard, DesktopWindowAction, DesktopWindowLabels};
use slint::{
    platform::WindowEvent,
    winit_030::{winit, WinitWindowAccessor},
    ComponentHandle,
};
use winit::{
    event::{ElementState, Ime, WindowEvent as NativeEvent},
    keyboard::{Key, ModifiersState},
};

#[derive(Default)]
pub(in crate::slint_host) struct QuitShortcut {
    modifiers: ModifiersState,
    composing: bool,
}

impl QuitShortcut {
    pub(in crate::slint_host) fn on_event(&mut self, event: &NativeEvent) -> bool {
        match event {
            NativeEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            NativeEvent::Ime(Ime::Preedit(text, _)) => self.composing = !text.is_empty(),
            NativeEvent::Ime(Ime::Commit(_) | Ime::Disabled) => self.composing = false,
            NativeEvent::Focused(false) => *self = Self::default(),
            NativeEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                return !*is_synthetic
                    && self.is_quit_key(&event.logical_key, event.state, event.repeat);
            }
            _ => {}
        }
        false
    }

    fn is_quit_key(&self, key: &Key, state: ElementState, repeat: bool) -> bool {
        self.modifiers == ModifiersState::CONTROL
            && !self.composing
            && state == ElementState::Pressed
            && !repeat
            && matches!(key, Key::Character(text) if text.eq_ignore_ascii_case("q"))
    }
}

fn is_system_menu_trigger(action: DesktopWindowAction) -> bool {
    #[cfg(target_os = "windows")]
    let trigger = DesktopWindowAction::SystemMenu;
    // Wayland requires the serial of the press. Winit's X11 implementation
    // has no native window-menu request.
    #[cfg(target_os = "linux")]
    let trigger = DesktopWindowAction::SystemMenuPress;
    action == trigger
}

pub(super) fn bind(ui: &Dashboard) {
    ui.set_desktop_window_frame_enabled(true);
    let weak = ui.as_weak();
    ui.on_desktop_window_action(move |action, x, y| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        // The custom close button shares the actual platform close callback.
        // That callback owns the tray/quit decision and teardown.
        if action == DesktopWindowAction::Close {
            ui.window().dispatch_event(WindowEvent::CloseRequested);
            return;
        }
        let _ = ui.window().with_winit_window(|window| match action {
            DesktopWindowAction::Minimize => window.set_minimized(true),
            DesktopWindowAction::ToggleMaximized => window.set_maximized(!window.is_maximized()),
            DesktopWindowAction::Drag => {
                if let Err(error) = window.drag_window() {
                    log::debug!("desktop drag unavailable: {error}");
                }
            }
            DesktopWindowAction::SystemMenu | DesktopWindowAction::SystemMenuPress => {
                if is_system_menu_trigger(action) {
                    window.show_window_menu(winit::dpi::LogicalPosition::new(x, y));
                }
            }
            DesktopWindowAction::Close => {}
        });
    });
}

pub(in crate::slint_host) fn refresh(ui: &Dashboard, lang: crate::i18n::Lang) {
    if let Some(maximized) = ui
        .window()
        .with_winit_window(|window| window.is_maximized())
    {
        if ui.get_desktop_window_maximized() != maximized {
            ui.set_desktop_window_maximized(maximized);
        }
    }
    let words = |key| {
        crate::slint_host::locale_catalog(lang)["common"][key]
            .as_str()
            .unwrap_or_default()
            .into()
    };
    let labels = DesktopWindowLabels {
        minimize: words("windowMinimize"),
        maximize: words("windowMaximize"),
        restore: words("windowRestore"),
        close: words("close"),
    };
    if ui.get_desktop_window_labels() != labels {
        ui.set_desktop_window_labels(labels);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_right_click_requests_the_system_menu_once() {
        let press = is_system_menu_trigger(DesktopWindowAction::SystemMenuPress);
        let release = is_system_menu_trigger(DesktopWindowAction::SystemMenu);
        #[cfg(target_os = "windows")]
        assert_eq!((press, release), (false, true));
        #[cfg(target_os = "linux")]
        assert_eq!((press, release), (true, false));
    }

    #[test]
    fn only_a_single_exact_control_q_press_quits() {
        let mut shortcut = QuitShortcut::default();
        let q = Key::Character("q".into());
        assert!(!shortcut.is_quit_key(&q, ElementState::Pressed, false));
        for extra in [
            ModifiersState::ALT,
            ModifiersState::SHIFT,
            ModifiersState::SUPER,
        ] {
            shortcut.on_event(&NativeEvent::ModifiersChanged(
                (ModifiersState::CONTROL | extra).into(),
            ));
            assert!(!shortcut.is_quit_key(&q, ElementState::Pressed, false));
        }
        shortcut.on_event(&NativeEvent::ModifiersChanged(
            ModifiersState::CONTROL.into(),
        ));
        assert!(shortcut.is_quit_key(&q, ElementState::Pressed, false));
        assert!(shortcut.is_quit_key(&Key::Character("Q".into()), ElementState::Pressed, false));
        assert!(!shortcut.is_quit_key(&q, ElementState::Pressed, true));
        assert!(!shortcut.is_quit_key(&q, ElementState::Released, false));
        assert!(!shortcut.is_quit_key(&Key::Character("w".into()), ElementState::Pressed, false));
    }

    #[test]
    fn composing_and_focus_changes_cannot_reuse_a_quit_gesture() {
        let mut shortcut = QuitShortcut::default();
        let q = Key::Character("q".into());
        shortcut.on_event(&NativeEvent::ModifiersChanged(
            ModifiersState::CONTROL.into(),
        ));
        for end in [
            Ime::Preedit(String::new(), None),
            Ime::Commit("写".into()),
            Ime::Disabled,
        ] {
            assert!(!shortcut.on_event(&NativeEvent::Ime(Ime::Preedit("s".into(), None))));
            assert!(!shortcut.is_quit_key(&q, ElementState::Pressed, false));
            assert!(!shortcut.on_event(&NativeEvent::Ime(end)));
            assert!(shortcut.is_quit_key(&q, ElementState::Pressed, false));
        }
        shortcut.on_event(&NativeEvent::Focused(false));
        assert!(!shortcut.is_quit_key(&q, ElementState::Pressed, false));
    }
}
