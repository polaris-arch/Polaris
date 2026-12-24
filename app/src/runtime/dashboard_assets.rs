//! Runtime-owned downloaded dashboard assets. The config root is supplied by
//! the existing runtime; no window/provider, endpoint or restart is owned here.

#[cfg(any(desktop, test))]
use std::io;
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

/// Refresh resources for the next Core launch. An already absent override is
/// the requested state. Other IO failures leave the action unconfirmed.
#[cfg(any(desktop, test))]
pub(crate) fn clear_download_override(config_dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(download_override_dir(config_dir)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod build_gate;
#[cfg(test)]
mod tests;
