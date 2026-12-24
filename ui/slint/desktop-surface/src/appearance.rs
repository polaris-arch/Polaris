//! Apply the existing saved appearance receipt without owning configuration.

use crate::{AppearanceModel, AppearanceTheme, Dashboard};
use polaris_application_ui::window_theme::SavedWindowTheme;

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
