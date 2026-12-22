//! Select only the two saved keys rendered by the native read surface.
use crate::i18n::{explicit_language, resolve_host_language, Lang};
use serde_json::Value;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SlintTheme {
    System,
    Light,
    Dark,
}

/// Saved preferences are distinct from the effective UI appearance.
pub struct SlintAppearance {
    pub language: Lang,
    pub saved_language: Option<Lang>,
    pub theme: SlintTheme,
}

pub(super) struct SavedAppearance {
    choice: String,
    theme: SlintTheme,
}

impl SavedAppearance {
    pub(super) fn read(config: &Value) -> Self {
        let choice = config
            .get("language")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let theme = match config.get("uiTheme").and_then(Value::as_str) {
            Some("light") => SlintTheme::Light,
            Some("dark") => SlintTheme::Dark,
            _ => SlintTheme::System,
        };
        Self { choice, theme }
    }

    pub(super) fn resolve(self) -> SlintAppearance {
        self.project(resolve_host_language)
    }

    fn project(self, resolve: impl FnOnce(&str) -> Lang) -> SlintAppearance {
        SlintAppearance {
            language: resolve(&self.choice),
            saved_language: explicit_language(&self.choice),
            theme: self.theme,
        }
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
                .project(|choice| crate::i18n::resolve_effective(choice, &["zh-TW".into()]));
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
