//! Prepare the existing desktop startup consumers with one bundled path.
//! The resolver continues to own candidate selection, and the downstream
//! consumers continue to own their individual version/check admission.

use std::path::PathBuf;

/// Give the updater's version lookup and the later rule-check leg the same
/// candidate without resolving again. This is a path only, not authorization
/// to execute it. Errors do not call the updater registration or fall back.
pub(super) fn prepare_core_candidate<E>(
    resolve: impl FnOnce() -> Result<PathBuf, E>,
    bind_version_candidate: impl FnOnce(PathBuf),
) -> Result<PathBuf, E> {
    let candidate = resolve()?;
    bind_version_candidate(candidate.clone());
    Ok(candidate)
}

#[cfg(test)]
mod tests;
