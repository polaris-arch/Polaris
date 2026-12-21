//! Select the current startup notice without requiring a window host.
use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartupProfileNotice {
    Import,
    ImportWithRecovery,
    Unreadable,
    MeshRetained,
}

impl StartupProfileNotice {
    #[must_use]
    pub(crate) fn wire_value(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::ImportWithRecovery => "importWithRecovery",
            Self::Unreadable => "unreadable",
            Self::MeshRetained => "meshRetained",
        }
    }
}

/// Transfer errors stop startup. A later failure to inspect the previous
/// profile only changes the visible notice, as it does in the shipping host.
pub(super) fn classify(
    transfer: impl FnOnce() -> io::Result<bool>,
    read_previous: impl FnOnce() -> io::Result<Option<PathBuf>>,
    pending_takeover: impl FnOnce(&Path) -> io::Result<bool>,
) -> io::Result<Option<StartupProfileNotice>> {
    use StartupProfileNotice::*;
    if transfer()? {
        return Ok(Some(MeshRetained));
    }
    Ok(match read_previous() {
        Ok(None) => None,
        Ok(Some(previous)) => Some(match pending_takeover(&previous) {
            Ok(false) => Import,
            Ok(true) => ImportWithRecovery,
            Err(_) => Unreadable,
        }),
        Err(_) => Some(Unreadable),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    #[test]
    fn transfer_denial_stops_startup_before_any_read() {
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::AlreadyExists,
            ErrorKind::WouldBlock,
        ] {
            let err = classify(
                || Err(io::Error::new(kind, "startup must stop")),
                || panic!("must not look up the import source after transfer failure"),
                |_| panic!("must not touch takeover markers after transfer failure"),
            )
            .unwrap_err();
            assert_eq!(err.kind(), kind);
            assert_eq!(err.to_string(), "startup must stop");
        }
    }

    #[test]
    fn retained_mesh_and_missing_previous_skip_marker_probe() {
        let retained = classify(
            || Ok(true),
            || panic!("retained mesh must not be reported as an import"),
            |_| panic!("no marker probe after a retained-mesh receipt"),
        )
        .unwrap();
        assert_eq!(retained, Some(StartupProfileNotice::MeshRetained));
        assert_eq!(
            classify(|| Ok(false), || Ok(None), |_| panic!("no previous path")).unwrap(),
            None
        );
    }

    #[test]
    fn only_the_discovered_previous_path_is_checked_for_takeover() {
        let previous = PathBuf::from("synthetic-previous");
        for (pending, expected) in [
            (false, StartupProfileNotice::Import),
            (true, StartupProfileNotice::ImportWithRecovery),
        ] {
            let result = classify(
                || Ok(false),
                || Ok(Some(previous.clone())),
                |path| {
                    assert_eq!(path, previous.as_path());
                    Ok(pending)
                },
            )
            .unwrap();
            assert_eq!(result, Some(expected));
        }
    }

    #[test]
    fn failed_previous_read_or_marker_check_is_a_notice_not_admission_failure() {
        let read_failed = classify(
            || Ok(false),
            || Err(io::Error::from(ErrorKind::PermissionDenied)),
            |_| panic!("cannot probe a path that was not read"),
        );
        let probe_failed = classify(
            || Ok(false),
            || Ok(Some(PathBuf::from("synthetic-previous"))),
            |_| Err(io::Error::from(ErrorKind::PermissionDenied)),
        );
        for result in [read_failed, probe_failed] {
            assert_eq!(result.unwrap(), Some(StartupProfileNotice::Unreadable));
        }
    }

    #[test]
    fn existing_web_notice_contract_is_unchanged() {
        use StartupProfileNotice::*;
        assert_eq!(
            [Import, ImportWithRecovery, Unreadable, MeshRetained]
                .map(StartupProfileNotice::wire_value),
            ["import", "importWithRecovery", "unreadable", "meshRetained"],
        );
    }
}
