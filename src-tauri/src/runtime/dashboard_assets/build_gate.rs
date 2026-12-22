//! Build-time dashboard resource gate follows the bundle's target, not the build machine.

pub(crate) fn expects_bundled_dashboard(target_os: Option<&str>) -> bool {
    // The mobile overlays exclude the desktop dashboard. Keep the existing
    // fail-closed check for every other or unknown target.
    !matches!(target_os, Some("android" | "ios"))
}

#[cfg(test)]
mod tests {
    use super::expects_bundled_dashboard;

    #[test]
    fn ios_device_and_simulator_share_the_ios_exemption_and_android_stays_exempt() {
        // Cargo reports target_os=ios for both device and simulator triples.
        for target in ["ios", "android"] {
            assert!(!expects_bundled_dashboard(Some(target)), "{target}");
        }
    }

    #[test]
    fn desktop_and_unspecified_targets_still_require_the_dashboard() {
        for target in ["linux", "macos", "windows"] {
            assert!(expects_bundled_dashboard(Some(target)), "{target}");
        }
        assert!(expects_bundled_dashboard(None));
    }
}
