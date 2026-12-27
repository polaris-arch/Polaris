//! Apply the existing saved appearance receipt without owning configuration.

use crate::{AppearanceModel, AppearanceTheme, Dashboard};
use polaris_application_ui::window_theme::SavedWindowTheme;

/// Called on the Slint event loop by hosts whose Winit backend does not
/// supply a motion preference. All windows share this setting.
pub fn set_reduced_motion(reduced: bool) {
    use i_slint_core::{MotionPreference, SlintContext};
    if let Some(context) = SlintContext::current() {
        context.set_motion_preference(if reduced {
            MotionPreference::Reduced
        } else {
            MotionPreference::NoPreference
        });
    }
}

/// System mode leaves the effective background owned by the current host.
pub fn bind(ui: &Dashboard, saved_language: &str, saved_theme: SavedWindowTheme) {
    let theme = match saved_theme {
        SavedWindowTheme::System => AppearanceTheme::System,
        SavedWindowTheme::Light => AppearanceTheme::Light,
        SavedWindowTheme::Dark => AppearanceTheme::Dark,
    };
    ui.set_appearance(AppearanceModel {
        available: true,
        saved_language: saved_language.into(),
        theme,
    });
}
