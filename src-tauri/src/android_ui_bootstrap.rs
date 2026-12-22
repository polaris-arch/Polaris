//! Read-only process bootstrap for the future native Android UI. This is an
//! app-context path receipt, not an AppRuntime, storage opener or admission
//! credential. The current host continues to resolve and own its real profile.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ConfigRootMatch {
    NotPublished,
    Matches,
    Different,
}

struct ConfigRootRegistration(OnceLock<PathBuf>);

impl ConfigRootRegistration {
    fn register(&self, value: &str) -> bool {
        // Reject a relative, malformed or alternate path without touching disk.
        // Do not canonicalize or normalize away a disagreement with the live host.
        if !value.starts_with('/')
            || !value.ends_with("/polaris")
            || value == "/polaris"
            || value.contains('\0')
            || value
                .split('/')
                .skip(1)
                .any(|s| s.is_empty() || matches!(s, "." | ".."))
        {
            return false;
        }
        match self.0.set(PathBuf::from(value)) {
            Ok(()) => true,
            Err(candidate) => self.compare(&candidate) == ConfigRootMatch::Matches,
        }
    }

    fn compare(&self, effective: &Path) -> ConfigRootMatch {
        match self.0.get() {
            Some(root) if root.as_os_str() == effective.as_os_str() => ConfigRootMatch::Matches,
            Some(_) => ConfigRootMatch::Different,
            None => ConfigRootMatch::NotPublished,
        }
    }
}

#[cfg(target_os = "android")]
static REGISTRATION: ConfigRootRegistration = ConfigRootRegistration(OnceLock::new());

/// Observational only. Missing or mismatched evidence does not alter the
/// existing host's config directory selection.
#[cfg(target_os = "android")]
pub(crate) fn compare_legacy_config_root(effective: &Path) -> ConfigRootMatch {
    REGISTRATION.compare(effective)
}

#[cfg(target_os = "android")]
#[jni::jni_mangle("com.polaris2.app.AndroidUiProcessBootstrap", "registerConfigRoot")]
pub fn register_config_root<'local>(
    mut unowned: jni::EnvUnowned<'local>,
    _class: jni::objects::JClass<'local>,
    path: jni::objects::JString<'local>,
) -> jni::sys::jboolean {
    unowned
        .with_env(|env| -> jni::errors::Result<jni::sys::jboolean> {
            let path = path.try_to_string(env)?;
            Ok(REGISTRATION.register(&path))
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_root_is_read_only_and_same_bytes_may_be_reported_again() {
        let state = ConfigRootRegistration(OnceLock::new());
        let first = "/data/user/0/com.polaris2.app/polaris";
        let other = "/data/user/10/com.polaris2.app/polaris";
        assert_eq!(
            state.compare(Path::new(first)),
            ConfigRootMatch::NotPublished
        );
        assert!(state.register(first));
        assert!(state.register(first));
        assert!(!state.register(other));
        assert_eq!(state.compare(Path::new(first)), ConfigRootMatch::Matches);
        assert_eq!(state.compare(Path::new(other)), ConfigRootMatch::Different);
    }

    #[test]
    fn concurrent_different_registrations_leave_one_immutable_root() {
        let state = ConfigRootRegistration(OnceLock::new());
        let race = std::sync::Barrier::new(2);
        let first = "/data/user/0/com.polaris2.app/polaris";
        let second = "/data/user/10/com.polaris2.app/polaris";
        let (a, b) = std::thread::scope(|threads| {
            let one = threads.spawn(|| {
                race.wait();
                state.register(first)
            });
            let two = threads.spawn(|| {
                race.wait();
                state.register(second)
            });
            (one.join().unwrap(), two.join().unwrap())
        });
        assert_ne!(a, b);
        let winner = if a { first } else { second };
        assert_eq!(state.compare(Path::new(winner)), ConfigRootMatch::Matches);
    }

    #[test]
    fn rejects_malformed_or_alias_paths_without_occupying_the_slot() {
        let state = ConfigRootRegistration(OnceLock::new());
        for invalid in [
            "",
            "polaris",
            "/polaris",
            "./polaris",
            "/data//polaris",
            "/data/./polaris",
            "/data/../polaris",
            "/data/polaris/",
            "/data/polaris.other",
            "/data/\0/polaris",
        ] {
            assert!(!state.register(invalid));
        }
        assert_eq!(
            state.compare(Path::new("/data/测试/polaris")),
            ConfigRootMatch::NotPublished
        );
        assert!(state.register("/data/测试/polaris"));
        assert_eq!(
            state.compare(Path::new("/data/测试/./polaris")),
            ConfigRootMatch::Different
        );
    }
}
