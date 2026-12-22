//! Host-specific input normalization for the shared saved-window vocabulary.

pub use polaris_application_ui::window_theme::SavedWindowTheme;

#[cfg(any(target_os = "ios", test))]
/// Preserve the explicit light/dark rules of the existing iOS window,
/// including legacy surrounding whitespace. Do not resolve system color.
pub(crate) fn ios_startup_window_theme(config: &serde_json::Value) -> SavedWindowTheme {
    let saved = config.get("uiTheme").and_then(serde_json::Value::as_str);
    SavedWindowTheme::from_saved(saved.map(str::trim))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_explicit_values_and_does_not_capture_the_system_theme() {
        assert_eq!(
            SavedWindowTheme::from_saved(Some("light")),
            SavedWindowTheme::Light
        );
        assert_eq!(
            SavedWindowTheme::from_saved(Some("dark")),
            SavedWindowTheme::Dark
        );
        for value in [
            None,
            Some("system"),
            Some("auto"),
            Some(""),
            Some(" dark "),
            Some("DARK"),
        ] {
            assert_eq!(
                SavedWindowTheme::from_saved(value),
                SavedWindowTheme::System
            );
        }
        // The old Linux host trims the value before projecting it; Slint did
        // not, and both presentation paths retain that behavior.
        let old_linux_value = Some(" dark ");
        assert_eq!(
            SavedWindowTheme::from_saved(old_linux_value.map(str::trim)),
            SavedWindowTheme::Dark,
        );
    }

    #[test]
    fn ios_first_window_projects_only_the_existing_mobile_theme_vocabulary() {
        use serde_json::json;
        for (value, expected) in [
            (json!({}), SavedWindowTheme::System),
            (json!({"uiTheme":null}), SavedWindowTheme::System),
            (json!({"uiTheme":42}), SavedWindowTheme::System),
            (json!({"uiTheme":" dark "}), SavedWindowTheme::Dark),
            (json!({"uiTheme":"light"}), SavedWindowTheme::Light),
            (
                json!({"uiTheme":"system","unrelated":true}),
                SavedWindowTheme::System,
            ),
            (json!({"uiTheme":" Dark "}), SavedWindowTheme::System),
        ] {
            assert_eq!(ios_startup_window_theme(&value), expected);
        }
    }
}
