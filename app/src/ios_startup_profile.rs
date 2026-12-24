//! Selects the single iOS product configuration root before Runtime creation.
//! The caller supplies platform paths before the runtime opens the profile.

use std::path::PathBuf;

/// Preserve lookup and diagnostic order; the App Group provider already
/// returns the complete config root. A sandbox root is only the fallback.
pub(crate) fn resolve<S, G>(
    sandbox: impl FnOnce() -> Result<PathBuf, S>,
    group: impl FnOnce() -> Result<PathBuf, G>,
    sandbox_unavailable: impl FnOnce(S),
    group_unavailable: impl FnOnce(G),
) -> PathBuf {
    let fallback = match sandbox() {
        Ok(path) => path.join("polaris"),
        Err(error) => {
            sandbox_unavailable(error);
            PathBuf::from("./polaris")
        }
    };
    match group() {
        Ok(path) => path,
        Err(error) => {
            group_unavailable(error);
            fallback
        }
    }
}

#[cfg(test)]
mod tests {
    use super::resolve;
    use std::{cell::RefCell, path::PathBuf};

    #[test]
    fn exactly_one_lookup_per_owner_and_unchanged_diagnostic_order() {
        let sandbox_root = PathBuf::from("/sandbox/application");
        // The Swift provider returns the complete root, including this suffix.
        let group_root = PathBuf::from("/group/Library/Application Support/polaris");
        for (has_sandbox, has_group, expected_root, expected_calls) in [
            (true, true, group_root.clone(), vec!["sandbox", "group"]),
            (
                false,
                true,
                group_root.clone(),
                vec!["sandbox", "sandbox warning", "group"],
            ),
            (
                true,
                false,
                sandbox_root.join("polaris"),
                vec!["sandbox", "group", "group warning"],
            ),
            (
                false,
                false,
                PathBuf::from("./polaris"),
                vec!["sandbox", "sandbox warning", "group", "group warning"],
            ),
        ] {
            let calls = RefCell::new(Vec::new());
            let root = resolve(
                || {
                    calls.borrow_mut().push("sandbox");
                    has_sandbox
                        .then(|| sandbox_root.clone())
                        .ok_or("sandbox error")
                },
                || {
                    calls.borrow_mut().push("group");
                    has_group.then(|| group_root.clone()).ok_or("group error")
                },
                |error| {
                    assert_eq!(error, "sandbox error");
                    calls.borrow_mut().push("sandbox warning");
                },
                |error| {
                    assert_eq!(error, "group error");
                    calls.borrow_mut().push("group warning");
                },
            );
            assert_eq!(root.as_os_str(), expected_root.as_os_str());
            assert_eq!(calls.into_inner(), expected_calls);
        }
    }
}
