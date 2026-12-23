//! Display-only version fields borrowed from the existing application owner.
//! Release checking and Windows portable handoff belong to the updater adapter.

use super::UiReadDispatch;

pub(crate) struct UiVersionDisplay<'a> {
    pub(crate) app_version: &'a str,
    pub(crate) core_version: String,
    pub(crate) core_baseline: &'a str,
    pub(crate) debug_report_available: bool,
}

impl<'owner> UiReadDispatch<'owner> {
    /// App identity is supplied by the installed host. Preserve the updater's
    /// display-only bundled fallback; this does not verify a running Core.
    pub(crate) fn version_display<'a>(&'a self, app_version: &'a str) -> UiVersionDisplay<'a> {
        UiVersionDisplay {
            app_version,
            core_version: self.owner.updater().read_core_version(),
            core_baseline: self.bundled_core_display_version(),
            debug_report_available: cfg!(all(target_os = "android", debug_assertions)),
        }
    }

    /// Use when a read needs the bundled identity only; never run the Core
    /// version probe for it. An unknown/empty baseline remains distinct.
    pub(crate) fn bundled_core_display_version(&self) -> &'owner str {
        self.owner.updater().bundled_core_version()
    }
}

#[cfg(test)]
mod tests {
    const PROJECTION: &str = include_str!("version_display.rs");
    const ADAPTER: &str = include_str!("../commands/updater/app_update.rs");
    const SURFACE: &str = include_str!("../slint_desktop.rs");

    #[test]
    fn version_display_uses_one_existing_display_read_and_keeps_handoff_in_the_adapter() {
        let projection = PROJECTION.split("#[cfg(test)]").next().unwrap();
        assert_eq!(projection.matches(".read_core_version()").count(), 1);
        for forbidden in [
            "read_core_version_line(",
            "handoff_status(",
            "mutate_state(",
            "pending_portable_update",
            "tauri::",
        ] {
            assert!(!projection.contains(forbidden), "{forbidden}");
        }

        let (_, receipt) = ADAPTER.split_once("pub fn version_get_info(").unwrap();
        let (receipt, _) = receipt.split_once("\n}\n").unwrap();
        let mut rest = receipt;
        for expected in [
            "app.package_info().version.to_string()",
            "reads.version_display(&app_version)",
            "u.state().pending_portable_update",
            "pending.handoff_status(&app_version, Path::new(&pending.archive).is_file())",
            "u.mutate_state(|s| s.pending_portable_update = None)",
            "ApiResponse::ok(body)",
        ] {
            rest = rest
                .split_once(expected)
                .unwrap_or_else(|| panic!("missing or reordered {expected}"))
                .1;
        }
        assert!(!receipt.contains(".read_core_version("));

        let (_, bundled) = SURFACE.split_once("pub fn bundled_core_version(").unwrap();
        let (bundled, _) = bundled.split_once("\n    }\n").unwrap();
        assert!(bundled.contains(".bundled_core_display_version()"));
        assert!(!bundled.contains(".version_display("));
        assert!(bundled.contains(r#"!baseline.is_empty() && baseline != "unknown""#));
    }
}
