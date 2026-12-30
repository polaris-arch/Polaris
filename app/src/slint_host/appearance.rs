//! Select only the two saved keys rendered by the native read surface.
use crate::i18n::{resolve_host_language, Lang, UiLanguageChoice};
use polaris_application_ui::window_theme::SavedWindowTheme as SlintTheme;
use serde_json::Value;

// Slint resolves font family names literally.
pub(crate) const PLATFORM_MONO_FONT: &str = if cfg!(target_vendor = "apple") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else if cfg!(target_os = "android") {
    "Droid Sans Mono"
} else {
    "DejaVu Sans Mono"
};

/// Saved preferences are distinct from the effective UI appearance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SlintAppearance {
    pub language: Lang,
    pub saved_language: Option<Lang>,
    pub theme: SlintTheme,
}

pub(crate) struct SavedAppearance {
    choice: UiLanguageChoice,
    theme: SlintTheme,
}

impl SavedAppearance {
    pub(crate) fn from_shell(saved: crate::runtime::config::ShellPreferences<'_>) -> Self {
        Self {
            choice: UiLanguageChoice::from_saved(saved.language.unwrap_or_default()),
            theme: SlintTheme::from_saved(saved.ui_theme),
        }
    }

    pub(crate) fn read(config: &Value) -> Self {
        let choice = UiLanguageChoice::from_config(config);
        let theme = SlintTheme::from_saved(config.get("uiTheme").and_then(Value::as_str));
        Self { choice, theme }
    }

    pub(crate) fn resolve(self) -> SlintAppearance {
        self.project(resolve_host_language)
    }

    fn project(self, resolve: impl FnOnce(UiLanguageChoice) -> Lang) -> SlintAppearance {
        SlintAppearance {
            language: resolve(self.choice),
            saved_language: self.choice.explicit(),
            theme: self.theme,
        }
    }
}

// Android's CJK collection can list one PostScript name for every TTC
// index. Prefer the face for the app language while keeping Roboto for Latin.
#[cfg(target_os = "android")]
fn prefer_android_han(language: Lang) {
    use slint::fontique_012::{fontique, shared_collection};

    let name = match language {
        Lang::ZhCN => "Noto Sans CJK SC",
        Lang::ZhTW => "Noto Sans CJK TC",
        _ => return,
    };
    let mut fonts = shared_collection();
    let Some(face) = fonts.family_id(name) else {
        return;
    };
    let han = fontique::FallbackKey::new(fontique::Script::from_bytes(*b"Hani"), None);
    let current = fonts.fallback_families(han).collect::<Vec<_>>();
    if current.first() != Some(&face) {
        fonts.set_fallbacks(
            han,
            std::iter::once(face).chain(current.into_iter().filter(|id| *id != face)),
        );
    }
}

pub fn bind(ui: &polaris_slint_desktop_surface::Dashboard, receipt: SlintAppearance) {
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "android"))]
    let previous_theme = ui.get_appearance().theme;
    #[cfg(target_os = "android")]
    let previous_rtl = ui.get_rtl();
    #[cfg(target_os = "android")]
    {
        prefer_android_han(receipt.language);
        let text = |key| super::words(receipt.language, "mobileHome", key).into();
        ui.set_android_local_network_notice(polaris_slint_desktop_surface::LocalNetworkNotice {
            message: text("localNetworkDenied"),
            settings: text("localNetworkSettings"),
            dismiss: text("localNetworkDismiss"),
        });
    }
    #[cfg(mobile)]
    {
        let segments = &super::locale_catalog(receipt.language)["mobileConnections"]["seg"];
        ui.set_mobile_activity_overview_label(
            segments["overview"].as_str().unwrap_or_default().into(),
        );
        ui.set_mobile_activity_logs_label(segments["logs"].as_str().unwrap_or_default().into());
    }
    ui.set_language(match receipt.language {
        Lang::ZhCN => 0,
        Lang::EnUS => 1,
        Lang::ZhTW => 2,
        Lang::Ru => 3,
        Lang::Fa => 4,
    });
    // Use language endonyms, matching the original SettingsDisplay options.
    let saved_language = match receipt.saved_language {
        Some(Lang::ZhCN) => "简体中文",
        Some(Lang::EnUS) => "English",
        Some(Lang::ZhTW) => "繁體中文",
        Some(Lang::Ru) => "Русский",
        Some(Lang::Fa) => "فارسی",
        None => "",
    };
    polaris_slint_desktop_surface::appearance::bind(ui, saved_language, receipt.theme);
    #[cfg(target_os = "android")]
    if ui.get_appearance().theme != previous_theme || ui.get_rtl() != previous_rtl {
        crate::android_ui::signal_host();
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if ui.get_appearance().theme != previous_theme {
        super::desktop::graphics::apply_appearance(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_an_explicit_supported_language_can_be_displayed_as_saved() {
        for (raw, expected) in [
            ("auto", None),
            ("system", None),
            ("", None),
            ("unknown", None),
            ("zh-CN", Some(Lang::ZhCN)),
            ("zh-TW", Some(Lang::ZhTW)),
            ("en-US", Some(Lang::EnUS)),
            ("ru", Some(Lang::Ru)),
            ("fa", Some(Lang::Fa)),
            (" fa-IR ", Some(Lang::Fa)),
        ] {
            let model = SavedAppearance::read(&json!({"language": raw}))
                .project(|choice| choice.resolve(["ja-JP", "zh-Hant-TW"]));
            assert_eq!(model.saved_language, expected, "{raw}");
            assert_eq!(model.language, expected.unwrap_or(Lang::ZhTW), "{raw}");
        }
    }

    #[test]
    fn theme_only_returns_supported_modes_and_does_not_mutate_config() {
        for (value, expected) in [
            (json!("light"), SlintTheme::Light),
            (json!("dark"), SlintTheme::Dark),
            (json!("system"), SlintTheme::System),
            (json!("invalid"), SlintTheme::System),
            (json!(" dark "), SlintTheme::System),
            (json!(42), SlintTheme::System),
            (Value::Null, SlintTheme::System),
        ] {
            let config = json!({"uiTheme": value, "other": {"unrelated": "retained"}});
            let before = config.clone();
            let receipt = SavedAppearance::read(&config).project(|_| Lang::EnUS);
            assert_eq!(receipt.theme, expected);
            assert_eq!(config, before);
        }
    }
}
