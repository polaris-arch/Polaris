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
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn one_lookup_registers_and_returns_the_identical_path() {
        let path = PathBuf::from("synthetic bundle")
            .join("resources")
            .join("sing-box");
        let phase = Cell::new(0);
        let result = prepare_core_candidate(
            || {
                assert_eq!(phase.replace(1), 0);
                Ok::<_, &'static str>(path.clone())
            },
            |candidate| {
                assert_eq!(phase.replace(2), 1);
                assert_eq!(candidate.as_os_str(), path.as_os_str());
            },
        )
        .unwrap();
        assert_eq!(phase.get(), 2);
        assert_eq!(result.as_os_str(), path.as_os_str());
    }

    #[test]
    fn rejected_candidate_never_registers_or_substitutes_a_path() {
        for error in [
            "fixture: bundled path missing",
            "fixture: override rejected",
        ] {
            let called = Cell::new(false);
            let received = prepare_core_candidate(
                || {
                    assert!(!called.replace(true));
                    Err(error)
                },
                |_| panic!("cannot update the version candidate after a failed lookup"),
            );
            assert_eq!(received, Err(error));
            assert!(called.get());
        }
    }
}
