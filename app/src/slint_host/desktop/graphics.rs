//! Graphics preferences frozen before the native backend is selected.

#[cfg(any(target_os = "macos", target_os = "windows", test))]
use polaris_slint_desktop_surface::AppearanceTheme;
use polaris_slint_desktop_surface::Dashboard;
#[cfg(any(target_os = "macos", target_os = "windows", test))]
use slint::winit_030::winit::window::Theme;
use slint::winit_030::{winit::window::WindowId, WinitWindowAccessor};
use slint::ComponentHandle;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GraphicsPreferences {
    pub(crate) hardware_acceleration: bool,
    // An existing opt-out still works when a blank window prevents using Settings.
    window_effects: bool,
}

impl GraphicsPreferences {
    pub(crate) fn from_config(config: &serde_json::Value) -> Self {
        Self {
            hardware_acceleration: config["hardwareAcceleration"].as_bool().unwrap_or(true),
            window_effects: config["windowEffects"].as_bool().unwrap_or(true),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GraphicsStartup {
    pub(crate) preferences: GraphicsPreferences,
    pub(crate) supports_acceleration: bool,
    supports_material: bool,
}

impl GraphicsStartup {
    pub(super) fn from_profile(raw: Option<&str>) -> Self {
        let config = raw
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();
        Self {
            preferences: GraphicsPreferences::from_config(&config),
            supports_acceleration: cfg!(any(target_os = "linux", target_os = "windows")),
            supports_material: supports_material(),
        }
    }

    pub(crate) fn acceleration_changed(self, saved: GraphicsPreferences) -> bool {
        self.supports_acceleration
            && self.preferences.hardware_acceleration != saved.hardware_acceleration
    }

    pub(super) fn renderer_name(self) -> &'static str {
        if self.supports_acceleration && !self.preferences.hardware_acceleration {
            "skia-software"
        } else {
            "skia"
        }
    }

    fn wants_material(self) -> bool {
        self.supports_material
            && self.preferences.hardware_acceleration
            && self.preferences.window_effects
    }

    pub(super) fn configure_window(self, ui: &Dashboard) {
        #[cfg(target_os = "macos")]
        sync_motion();
        ui.set_native_material_requested(self.wants_material());
        // Observe the host independently of the app's override on the widget palette.
        ui.on_system_dark(|| {
            use slint::private_unstable_api::re_exports::{ColorScheme, SlintContext};
            SlintContext::current().is_some_and(|ctx| ctx.color_scheme(None) == ColorScheme::Dark)
        });
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn sync_motion() {
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    polaris_slint_desktop_surface::appearance::set_reduced_motion(
        workspace.accessibilityDisplayShouldReduceMotion(),
    );
}

#[cfg(target_os = "windows")]
fn supports_material() -> bool {
    windows_version::OsVersion::current().build >= 22000
}

#[cfg(not(target_os = "windows"))]
fn supports_material() -> bool {
    cfg!(target_os = "macos")
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn winit_theme(theme: AppearanceTheme) -> Option<Theme> {
    match theme {
        AppearanceTheme::Dark => Some(Theme::Dark),
        AppearanceTheme::Light => Some(Theme::Light),
        AppearanceTheme::System => None,
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(in crate::slint_host) fn apply_appearance(ui: &Dashboard) {
    let _ = ui.window().with_winit_window(|native| {
        native.set_theme(winit_theme(ui.get_appearance().theme));
    });
}

#[derive(Clone, Default)]
pub(super) struct MainWindowMaterial(Arc<Mutex<Option<WindowId>>>);

impl MainWindowMaterial {
    pub(super) fn presented(&self, ui: &Dashboard, recalled: bool) {
        #[cfg(not(target_os = "macos"))]
        if recalled {
            ui.window()
                .with_winit_window(crate::slint_extras::focus_existing_window);
        }
        // Linux uses the Slint palette with a custom frame. In particular,
        // Winit interprets a native X11 theme of None as dark.
        #[cfg(target_os = "linux")]
        if !ui.get_native_material_requested() {
            return;
        }
        let owner = self.clone();
        let target = ui.as_weak();
        let _ = slint::spawn_local(async move {
            let Some(ui) = target.upgrade() else { return };
            if !ui.window().is_visible() {
                return;
            }
            let actual = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                ui.window().winit_window(),
            )
            .await;
            let Ok(Ok(native)) = actual else {
                ui.set_native_material_requested(false);
                return;
            };
            if !ui.window().is_visible() {
                return;
            }
            // Apply the current preference after obtaining the native window.
            // A newer preference may have arrived while show was pending.
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            native.set_theme(winit_theme(ui.get_appearance().theme));
            #[cfg(target_os = "macos")]
            {
                super::titlebar::align(&ui, native.as_ref());
                if recalled {
                    // A lightweight recall can precede creation of the native window.
                    // Wake Winit after ordering it front so Metal gets a first drawable.
                    crate::slint_extras::focus_existing_window(native.as_ref());
                    native.request_redraw();
                }
            }
            if !ui.get_native_material_requested() {
                return;
            }
            let applied = *owner.0.lock().unwrap_or_else(|error| error.into_inner());
            if applied == Some(native.id()) {
                return;
            }
            match apply_material(native.as_ref()) {
                Ok(()) => {
                    *owner.0.lock().unwrap_or_else(|error| error.into_inner()) = Some(native.id());
                    ui.set_native_material_active(true);
                }
                Err(error) => {
                    log::warn!("desktop native material unavailable: {error}");
                    native.set_transparent(false);
                    ui.set_native_material_requested(false);
                    ui.set_native_material_active(false);
                }
            }
        });
    }
}

#[cfg(target_os = "macos")]
fn apply_material(window: &slint::winit_030::winit::window::Window) -> Result<(), String> {
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAutoresizingMaskOptions as Resize, NSView, NSVisualEffectBlendingMode,
        NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode,
    };
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let main = MainThreadMarker::new().ok_or("window effects require the AppKit main thread")?;
    let handle = window.window_handle().map_err(|error| error.to_string())?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("missing AppKit window".into());
    };
    // SAFETY: Winit keeps this NSView alive for the borrowed window, on its main thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    // Winit puts Skia's Metal layer inside the content view. A child effect
    // would cover that layer and receive its pointer events.
    // SAFETY: The live window owns the content view and its parent on this thread.
    let parent = unsafe { view.superview() }.ok_or("window content is not attached")?;
    let effect = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(main), view.frame());
    effect.setMaterial(NSVisualEffectMaterial::Sidebar);
    effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    effect.setState(NSVisualEffectState::Active);
    effect.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewHeightSizable);
    effect.setWantsLayer(true);
    if let Some(layer) = effect.layer() {
        layer.setCornerRadius(14.0);
        layer.setMasksToBounds(true);
    }
    parent.addSubview_positioned_relativeTo(&effect, NSWindowOrderingMode::Below, Some(view));
    Ok(())
}

#[cfg(target_os = "windows")]
fn apply_material(window: &slint::winit_030::winit::window::Window) -> Result<(), String> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    };

    let handle = window.window_handle().map_err(|error| error.to_string())?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return Err("missing Win32 window".into());
    };
    // The initial Windows 11 release exposes Mica as a boolean instead of a backdrop type.
    const DWMWA_MICA_EFFECT: i32 = 1029;
    let (attribute, value) = if windows_version::OsVersion::current().build >= 22523 {
        (DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW)
    } else {
        (DWMWA_MICA_EFFECT, 1)
    };
    // SAFETY: Winit owns the live HWND. Both attributes take a single 32-bit value.
    let result = unsafe {
        DwmSetWindowAttribute(
            handle.hwnd.get() as _,
            attribute as u32,
            std::ptr::from_ref(&value).cast(),
            std::mem::size_of_val(&value) as u32,
        )
    };
    if result < 0 {
        return Err(format!("DwmSetWindowAttribute failed ({result:#x})"));
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn apply_material(_: &slint::winit_030::winit::window::Window) -> Result<(), String> {
    Err("system window material unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returning_to_system_theme_clears_the_native_override() {
        assert_eq!(winit_theme(AppearanceTheme::Light), Some(Theme::Light));
        assert_eq!(winit_theme(AppearanceTheme::Dark), Some(Theme::Dark));
        assert_eq!(winit_theme(AppearanceTheme::System), None);
    }

    #[test]
    fn cpu_selection_and_material_preserve_the_platform_scopes() {
        let disabled = GraphicsPreferences {
            hardware_acceleration: false,
            window_effects: true,
        };
        let windows = GraphicsStartup {
            preferences: disabled,
            supports_acceleration: true,
            supports_material: true,
        };
        assert_eq!(windows.renderer_name(), "skia-software");
        assert!(!windows.wants_material());
        let material = GraphicsPreferences {
            hardware_acceleration: true,
            window_effects: true,
        };
        let normal = GraphicsStartup {
            preferences: material,
            ..windows
        };
        assert_eq!(normal.renderer_name(), "skia");
        assert!(normal.wants_material());
        assert!(normal.acceleration_changed(disabled));
        assert!(!normal.acceleration_changed(material));

        let mac = GraphicsStartup {
            supports_acceleration: false,
            ..windows
        };
        assert_eq!(mac.renderer_name(), "skia");
        assert!(!mac.acceleration_changed(material));
        let linux = GraphicsStartup {
            supports_material: false,
            ..normal
        };
        assert!(!linux.wants_material());
        let solid = GraphicsPreferences::from_config(&serde_json::json!({"windowEffects": false}));
        assert!(!normal.acceleration_changed(solid));
        assert!(!GraphicsStartup {
            preferences: solid,
            ..normal
        }
        .wants_material());
    }
}
