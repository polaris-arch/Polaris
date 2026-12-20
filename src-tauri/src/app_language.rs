//! One-time migration from Polaris-owned AppKit language overrides.

#[cfg(any(target_os = "macos", test))]
fn is_legacy_override(codes: &[&str]) -> bool {
    matches!(codes, ["en" | "zh-Hans" | "zh-Hant" | "ru" | "fa"])
}

/// Clear the shape written by older Polaris versions before AppKit starts.
/// macOS also stores its per-app setting in this domain. An identical single
/// value has no provenance, so this migration only runs once on an existing install.
#[cfg(target_os = "macos")]
pub fn clear_legacy_override(identifier: &str) -> bool {
    use objc2_foundation::{NSArray, NSString, NSUserDefaults};
    use std::path::PathBuf;

    let defaults = NSUserDefaults::standardUserDefaults();
    let migrated = NSString::from_str("PolarisDidClearLegacyAppleLanguages");
    if defaults.boolForKey(&migrated) {
        return false;
    }

    let has_legacy_config = std::env::var_os("HOME").is_some_and(|home| {
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join(identifier)
            .join(crate::runtime::uninstall::CONFIG_DIR_LEAF)
            .join("config.json")
            .is_file()
    });
    let key = NSString::from_str("AppleLanguages");
    let mut cleared = false;
    if has_legacy_config {
        let has_legacy_override = defaults
            .persistentDomainForName(&NSString::from_str(identifier))
            .and_then(|domain| domain.objectForKey(&key))
            .and_then(|value| value.downcast::<NSArray>().ok())
            .filter(|list| list.len() == 1)
            .and_then(|list| list.objectAtIndex(0).downcast::<NSString>().ok())
            .is_some_and(|code| is_legacy_override(&[&code.to_string()]));
        if has_legacy_override {
            defaults.removeObjectForKey(&key);
            cleared = true;
        }
    }
    defaults.setBool_forKey(true, &migrated);
    cleared
}

#[cfg(test)]
mod tests;
