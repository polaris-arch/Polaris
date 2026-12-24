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
    use super::UiReadDispatch;
    use crate::runtime::{updater::PendingPortableUpdate, AppRuntime};
    use crate::test_support::TestDir;

    #[test]
    fn bundled_version_display_borrows_the_installed_baseline_and_keeps_pending_handoff() {
        let profile = TestDir::new("polaris-version-display-");
        let owner = AppRuntime::new(profile.path().to_owned()).unwrap();
        let updater = owner.updater();
        let pending = PendingPortableUpdate {
            archive: "Polaris_2.0.0_x64-win-Portable.zip".into(),
            program_dir: "portable-app".into(),
            from_version: "1.0.0".into(),
            target_version: Some("2.0.0".into()),
        };
        updater
            .mutate_state(|state| state.pending_portable_update = Some(pending.clone()))
            .unwrap();

        let display = UiReadDispatch::from_owner(&owner).bundled_core_display_version();

        assert!(std::ptr::eq(display, updater.bundled_core_version()));
        assert_eq!(updater.state().pending_portable_update, Some(pending));
    }
}
