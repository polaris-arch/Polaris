//! Display-only version fields borrowed from the existing application owner.
//! Release checking and Windows portable handoff belong to the updater adapter.

use super::UiReadDispatch;

impl<'owner> UiReadDispatch<'owner> {
    /// Use when a read needs the bundled identity only; never run the Core
    /// version probe for it. An unknown/empty baseline remains distinct.
    pub(crate) fn bundled_core_display_version(&self) -> &'owner str {
        self.owner.updater().bundled_core_version()
    }
}

#[cfg(test)]
mod tests {
    const PROJECTION: &str = include_str!("version_display.rs");
    const TRANSFER: &str = include_str!("../slint_extras/update_install.rs");
    const SURFACE: &str = include_str!("../slint_desktop.rs");

    #[test]
    fn bundled_version_display_does_not_probe_core_or_authorize_portable_install() {
        let projection = PROJECTION.split("#[cfg(test)]").next().unwrap();
        assert_eq!(projection.matches(".bundled_core_version()").count(), 1);
        for forbidden in [
            "read_core_version_line(",
            "handoff_status(",
            "mutate_state(",
            "pending_portable_update",
            "tauri::",
        ] {
            assert!(!projection.contains(forbidden), "{forbidden}");
        }

        let (_, handoff) = TRANSFER.split_once("fn portable_handoff(").unwrap();
        let (handoff, _) = handoff.split_once("\n}\n").unwrap();
        assert!(handoff
            .contains("pending.handoff_status(version, Path::new(&pending.archive).is_file())"));
        assert!(handoff.contains("PortableHandoffStatus::CompletionUnverified"));
        assert!(!handoff.contains("mutate_state") && !handoff.contains("admits_install"));

        let (_, bundled) = SURFACE.split_once("pub fn bundled_core_version(").unwrap();
        let (bundled, _) = bundled.split_once("\n    }\n").unwrap();
        assert!(bundled.contains(".bundled_core_display_version()"));
        assert!(!bundled.contains(".version_display("));
        assert!(bundled.contains(r#"!baseline.is_empty() && baseline != "unknown""#));
    }
}
