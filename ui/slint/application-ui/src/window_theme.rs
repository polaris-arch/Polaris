//! The saved window theme vocabulary. Resolving the system color belongs to the host.

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum SavedWindowTheme {
    System,
    Light,
    Dark,
}

impl SavedWindowTheme {
    /// Interpret the supplied saved value exactly; hosts decide whether to trim it.
    pub fn from_saved(value: Option<&str>) -> Self {
        match value {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::System,
        }
    }

    /// Preserve the older native window adapters' whitespace handling.
    /// New consumers that pass the saved value through use `from_saved`.
    pub fn from_saved_trimmed(value: Option<&str>) -> Self {
        Self::from_saved(value.map(str::trim))
    }
}

#[cfg(test)]
mod tests {
    use super::SavedWindowTheme::{self, Dark, Light, System};

    #[test]
    fn strict_and_legacy_trimmed_reads_differ_only_for_surrounding_whitespace() {
        for (raw, exact, trimmed) in [
            (None, System, System),
            (Some("light"), Light, Light),
            (Some("dark"), Dark, Dark),
            (Some("system"), System, System),
            (Some("auto"), System, System),
            (Some(""), System, System),
            (Some(" dark "), System, Dark),
            (Some("\tlight\n"), System, Light),
            (Some("\u{2003}dark\u{2003}"), System, Dark),
            (Some("DARK"), System, System),
            (Some(" Dark "), System, System),
        ] {
            assert_eq!(SavedWindowTheme::from_saved(raw), exact, "{raw:?}");
            assert_eq!(
                SavedWindowTheme::from_saved_trimmed(raw),
                trimmed,
                "{raw:?}"
            );
        }
    }
}
