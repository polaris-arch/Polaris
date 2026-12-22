//! Desktop workspace custody and its startup notice, without a window host.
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

/// The result of the installed desktop profile admission. Holds the exact root used
/// during transfer, so startup cannot accidentally build stores at another
/// path after completing transfer or takeover checks.
///
/// The entrypoint must already hold its platform startup authority. This is
/// neither a process lease nor a way to admit an argv/environment-selected
/// profile. It does not create directories, start services or modify settings.
#[must_use = "use the admitted root when constructing the desktop runtime"]
pub(crate) struct InstalledDesktopWorkspace {
    root: PathBuf,
    notice: Option<StartupProfileNotice>,
}

impl InstalledDesktopWorkspace {
    pub(super) fn admit(
        root: PathBuf,
        prepare: impl FnOnce(&Path) -> io::Result<Option<StartupProfileNotice>>,
    ) -> io::Result<Self> {
        let notice = prepare(&root)?;
        Ok(Self { root, notice })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn notice(&self) -> Option<StartupProfileNotice> {
        self.notice
    }

    /// Use this admission once with the host's runtime constructor.
    pub(crate) fn start_runtime<T>(self, start: impl FnOnce(PathBuf) -> T) -> T {
        start(self.root)
    }
}

/// A fresh isolated profile, never an installed startup receipt. It cannot
/// publish the installed product's Core root or enter its paired exit owner.
#[cfg(any(feature = "slint-desktop-host", test))]
#[must_use = "use the checked root when constructing the isolated runtime"]
pub(crate) struct StagingDesktopWorkspace(PathBuf);

#[cfg(any(feature = "slint-desktop-host", test))]
impl StagingDesktopWorkspace {
    pub(crate) fn admit_fresh_staging(root: PathBuf) -> io::Result<Self> {
        if !root.is_absolute()
            || root.canonicalize()? != root
            || root.read_dir()?.next().transpose()?.is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "desktop proof requires a fresh absolute profile",
            ));
        }
        Ok(Self(root))
    }

    pub(crate) fn start_runtime<T>(self, start: impl FnOnce(PathBuf) -> T) -> T {
        start(self.0)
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
    fn only_the_prepared_root_reaches_the_runtime_constructor() {
        let chosen = PathBuf::from("synthetic-platform-root").join("polaris");
        let calls = std::cell::Cell::new(0);
        let workspace = InstalledDesktopWorkspace::admit(chosen.clone(), |root| {
            assert_eq!(root, chosen);
            assert_eq!(calls.replace(1), 0);
            Ok(Some(StartupProfileNotice::ImportWithRecovery))
        })
        .unwrap();
        assert_eq!(workspace.root(), chosen);
        assert_eq!(
            workspace.notice(),
            Some(StartupProfileNotice::ImportWithRecovery)
        );
        let result = workspace.start_runtime(|root| {
            assert_eq!(root, chosen);
            assert_eq!(calls.replace(2), 1);
            Err::<(), _>("runtime constructor error")
        });
        assert_eq!(result, Err("runtime constructor error"));
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn staging_consumes_only_the_exact_empty_root() {
        let profile = tempfile::tempdir().unwrap();
        let root = profile.path().canonicalize().unwrap();
        let admitted = StagingDesktopWorkspace::admit_fresh_staging(root.clone()).unwrap();
        assert_eq!(admitted.start_runtime(|root| root), root);

        let relative = PathBuf::from("not-an-absolute-profile");
        assert!(matches!(
            StagingDesktopWorkspace::admit_fresh_staging(relative),
            Err(error) if error.kind() == ErrorKind::InvalidInput
        ));
        let missing = root.join("missing");
        assert!(matches!(
            StagingDesktopWorkspace::admit_fresh_staging(missing.clone()),
            Err(error) if error.kind() == ErrorKind::NotFound
        ));
        assert!(!missing.exists());

        std::fs::write(root.join("config.json"), b"fixture").unwrap();
        assert!(matches!(
            StagingDesktopWorkspace::admit_fresh_staging(root.clone()),
            Err(error) if error.kind() == ErrorKind::InvalidInput
        ));
        assert_eq!(std::fs::read(root.join("config.json")).unwrap(), b"fixture");
    }

    #[test]
    fn failed_admission_cannot_invoke_the_runtime_constructor() {
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::WouldBlock,
            ErrorKind::AlreadyExists,
        ] {
            let root = PathBuf::from("synthetic-blocked-root").join("polaris");
            let result = InstalledDesktopWorkspace::admit(root, |_| Err(kind.into()))
                .map(|workspace| workspace.start_runtime(|_| panic!("runtime must not start")));
            assert_eq!(result.unwrap_err().kind(), kind);
        }
    }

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
