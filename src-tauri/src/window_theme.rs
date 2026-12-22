//! The saved window theme vocabulary shared by Linux and the native renderer.
//! Hosts still provide the system theme and their own platform fallback.

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SavedWindowTheme {
    System,
    Light,
    Dark,
}

impl SavedWindowTheme {
    pub(crate) fn from_saved(value: Option<&str>) -> Self {
        match value {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::System,
        }
    }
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
}
