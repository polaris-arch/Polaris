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
}
