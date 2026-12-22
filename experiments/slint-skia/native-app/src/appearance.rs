use crate::Dashboard;
use polaris_lib::slint_desktop::{SlintAppearance, SlintLocale};

pub(crate) fn bind(ui: &Dashboard, receipt: SlintAppearance) {
    ui.set_language(match receipt.language {
        SlintLocale::ZhCN => 0,
        SlintLocale::EnUS => 1,
        SlintLocale::ZhTW => 2,
        SlintLocale::Ru => 3,
        SlintLocale::Fa => 4,
    });
    // Use language endonyms, matching the original SettingsDisplay options.
    let saved_language = match receipt.saved_language {
        Some(SlintLocale::ZhCN) => "简体中文",
        Some(SlintLocale::EnUS) => "English",
        Some(SlintLocale::ZhTW) => "繁體中文",
        Some(SlintLocale::Ru) => "Русский",
        Some(SlintLocale::Fa) => "فارسی",
        None => "",
    };
    polaris_slint_desktop_surface::appearance::bind(ui, saved_language, receipt.theme);
}
