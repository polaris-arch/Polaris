//! Runtime-owned downloaded dashboard assets. The config root is supplied by
//! the existing runtime; no window/provider, endpoint or restart is owned here.

use std::path::{Path, PathBuf};

const DOWNLOAD_OVERRIDE_DIR: &str = "singbox-dashboard";

fn download_override_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(DOWNLOAD_OVERRIDE_DIR)
}

/// Use the downloaded override only if it contains the expected entry file.
pub(crate) fn ready_download_override(config_dir: &Path) -> Option<PathBuf> {
    let dir = download_override_dir(config_dir);
    dir.join("index.html").is_file().then_some(dir)
}

/// Refresh resources for the next Core launch, not the current connection.
/// Preserve the existing best-effort behavior: missing or failed deletion
/// does not report a transport failure and users can retry.
pub(crate) fn clear_download_override(config_dir: &Path) {
    let _ = std::fs::remove_dir_all(download_override_dir(config_dir));
}

#[cfg(test)]
mod build_gate;
#[cfg(test)]
mod tests;
