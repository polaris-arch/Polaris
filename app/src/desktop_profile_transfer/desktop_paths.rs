//! Linux, macOS and Windows product profile location data, without a UI host or file writes.

use std::path::PathBuf;

/// Use Linux XDG or HOME, macOS Application Support, and Windows Roaming AppData.
pub(crate) fn config_base() -> Option<PathBuf> {
    dirs::config_dir()
}

/// Default installed application directory, before the shared profile leaf.
pub(crate) fn default_app_config_dir(identifier: &str) -> Option<PathBuf> {
    qualify_app_config_dir(config_base(), identifier)
}

fn qualify_app_config_dir(base: Option<PathBuf>, identifier: &str) -> Option<PathBuf> {
    base.map(|base| base.join(identifier))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use std::{path::Path, process::Command};

    const ID: &str = "com.polarisarch.polaris";

    #[test]
    fn unavailable_config_base_never_synthesizes_an_installed_profile() {
        assert_eq!(qualify_app_config_dir(None, ID), None);
    }

    #[test]
    fn application_directory_is_namespaced_under_the_platform_base() {
        let base = if cfg!(windows) {
            PathBuf::from(r"C:\Synthetic User\AppData\Roaming")
        } else {
            PathBuf::from("/synthetic-home/Library/Application Support")
        };
        assert_eq!(
            qualify_app_config_dir(Some(base.clone()), ID),
            Some(base.join(ID))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pinned_linux_resolver_accepts_only_absolute_xdg_and_preserves_home_fallback() {
        let module = module_path!().split_once("::").unwrap().1;
        let probe = format!("{module}::read_probe_paths");
        let executable = std::env::current_exe().unwrap();
        let path_matrix = [
            (Some("/synthetic-xdg"), None, "/synthetic-xdg"),
            (
                Some("relative-xdg"),
                Some("/synthetic-home"),
                "/synthetic-home/.config",
            ),
            (None, Some("/synthetic-home"), "/synthetic-home/.config"),
        ];
        for (xdg, home, expected) in path_matrix {
            let mut cmd = Command::new(&executable);
            cmd.args(["--exact", &probe, "--nocapture"])
                .env_clear()
                .env("POLARIS_EXPECT_CONFIG_BASE", expected);
            if let Some(xdg) = xdg {
                cmd.env("XDG_CONFIG_HOME", xdg);
            }
            if let Some(home) = home {
                cmd.env("HOME", home);
            }
            let output = cmd.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_probe_paths() {
        let Some(expected) = std::env::var_os("POLARIS_EXPECT_CONFIG_BASE") else {
            return;
        };
        let expected = Path::new(&expected);
        assert_eq!(config_base().as_deref(), Some(expected));
        assert_eq!(default_app_config_dir(ID), Some(expected.join(ID)));
    }
}
