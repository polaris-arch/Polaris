use crate::{AppearanceModel, AppearanceTheme, Dashboard};
use polaris_lib::slint_desktop::{SlintAppearance, SlintLocale, SlintTheme};

pub(crate) fn bind(ui: &Dashboard, receipt: SlintAppearance) {
    ui.set_language(match receipt.language {
        SlintLocale::ZhCN => 0,
        SlintLocale::EnUS => 1,
        SlintLocale::ZhTW => 2,
        SlintLocale::Ru => 3,
        SlintLocale::Fa => 4,
    });
    let theme = match receipt.theme {
        SlintTheme::System => AppearanceTheme::System,
        SlintTheme::Light => {
            ui.set_dark(false);
            AppearanceTheme::Light
        }
        SlintTheme::Dark => {
            ui.set_dark(true);
            AppearanceTheme::Dark
        }
    };
    // Use language endonyms, matching the original SettingsDisplay options.
    let saved_language = match receipt.saved_language {
        Some(SlintLocale::ZhCN) => "简体中文",
        Some(SlintLocale::EnUS) => "English",
        Some(SlintLocale::ZhTW) => "繁體中文",
        Some(SlintLocale::Ru) => "Русский",
        Some(SlintLocale::Fa) => "فارسی",
        None => "",
    };
    ui.set_appearance(AppearanceModel {
        available: true,
        saved_language: saved_language.into(),
        theme,
    });
}
