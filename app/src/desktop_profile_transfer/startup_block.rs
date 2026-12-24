//! Presentation data for an already blocked product-profile admission.
//! This does not perform a transfer, authorize an opener or own a runtime.

use std::{io, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    OriginalAccountRequired,
    PermissionDenied,
    Conflict,
    TakeoverPending,
    Unavailable,
}

pub(crate) struct StartupProfileBlock {
    reason: Reason,
    previous: Option<PathBuf>,
}

impl StartupProfileBlock {
    #[cfg(desktop)]
    pub(crate) fn installed(kind: io::ErrorKind) -> Self {
        use super::{desktop_paths, installed_legacy_import_path, legacy_source_at, NEW_ID};

        Self::from_error(
            kind,
            || {
                #[cfg(windows)]
                return polaris_helper::platform::windows::native_caller::require_non_elevated_process()
                    .is_err();
                #[cfg(not(windows))]
                false
            },
            || {
                legacy_source_at(installed_legacy_import_path(
                    || desktop_paths::default_app_config_dir(NEW_ID),
                    || NEW_ID,
                    desktop_paths::config_base,
                ))
            },
        )
    }

    pub(crate) fn from_error(
        kind: io::ErrorKind,
        wrong_account: impl FnOnce() -> bool,
        previous_profile: impl FnOnce() -> io::Result<Option<PathBuf>>,
    ) -> Self {
        let reason = match kind {
            io::ErrorKind::PermissionDenied if wrong_account() => Reason::OriginalAccountRequired,
            io::ErrorKind::PermissionDenied => Reason::PermissionDenied,
            io::ErrorKind::AlreadyExists => Reason::Conflict,
            io::ErrorKind::WouldBlock => Reason::TakeoverPending,
            _ => Reason::Unavailable,
        };
        Self {
            reason,
            previous: previous_profile().ok().flatten(),
        }
    }

    #[cfg(desktop)]
    pub(crate) const fn message_key(&self) -> &'static str {
        use crate::i18n::key;
        match self.reason {
            Reason::OriginalAccountRequired => key::NATIVE_TRANSFER_AS_USER,
            Reason::PermissionDenied => key::NATIVE_TRANSFER_PERMISSION,
            Reason::Conflict => key::NATIVE_TRANSFER_CONFLICT,
            Reason::TakeoverPending => key::NATIVE_TRANSFER_TAKEOVER,
            Reason::Unavailable => key::NATIVE_TRANSFER_FAILED,
        }
    }

    pub(crate) fn can_open_previous(&self) -> bool {
        self.previous.is_some()
    }

    /// Complete the already-blocked host's one answer. Opening is optional;
    /// quitting remains mandatory even when nothing was opened.
    pub(crate) fn finish<T>(
        self,
        confirmed: bool,
        open: impl FnOnce(PathBuf),
        quit: impl FnOnce() -> T,
    ) -> T {
        if let Some(dir) = self.take_previous_on_confirmation(confirmed) {
            open(dir);
        }
        quit()
    }

    /// Only the positive answer can consume the exact discovered location.
    fn take_previous_on_confirmation(self, confirmed: bool) -> Option<PathBuf> {
        self.previous.filter(|_| confirmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use io::ErrorKind;

    #[test]
    fn only_permission_denied_consults_the_original_account_probe() {
        for (kind, expected) in [
            (ErrorKind::AlreadyExists, Reason::Conflict),
            (ErrorKind::WouldBlock, Reason::TakeoverPending),
            (ErrorKind::NotFound, Reason::Unavailable),
        ] {
            let block = StartupProfileBlock::from_error(
                kind,
                || panic!("should not inspect process account"),
                || Ok(None),
            );
            assert_eq!(block.reason, expected);
        }
        for (wrong, expected) in [
            (true, Reason::OriginalAccountRequired),
            (false, Reason::PermissionDenied),
        ] {
            let order = std::cell::Cell::new(0);
            let block = StartupProfileBlock::from_error(
                ErrorKind::PermissionDenied,
                || {
                    assert_eq!(order.replace(1), 0);
                    wrong
                },
                || {
                    assert_eq!(order.replace(2), 1);
                    Ok(None)
                },
            );
            assert_eq!(block.reason, expected);
            assert_eq!(order.get(), 2);
        }
    }

    #[test]
    fn missing_or_unreadable_previous_profile_has_no_open_action() {
        for previous in [Ok(None), Err(ErrorKind::PermissionDenied.into())] {
            let block = StartupProfileBlock::from_error(
                ErrorKind::WouldBlock,
                || unreachable!(),
                || previous,
            );
            assert!(!block.can_open_previous());
            assert_eq!(block.take_previous_on_confirmation(true), None);
        }
    }

    #[test]
    fn opens_only_the_exact_previous_profile_on_confirmation() {
        let previous = PathBuf::from("/synthetic/old-profile");
        for (confirmed, expected) in [(true, Some(previous.clone())), (false, None)] {
            let block = StartupProfileBlock::from_error(
                ErrorKind::AlreadyExists,
                || unreachable!(),
                || Ok(Some(previous.clone())),
            );
            assert!(block.can_open_previous());
            assert_eq!(block.take_previous_on_confirmation(confirmed), expected);
        }
    }

    #[test]
    fn blocked_answer_opens_only_exact_confirmed_source_then_quits_once() {
        use std::cell::RefCell;

        let old = PathBuf::from("/synthetic/old-profile");
        for source in [
            Ok(Some(old.clone())),
            Ok(None),
            Err(ErrorKind::PermissionDenied),
        ] {
            for confirmed in [true, false] {
                for opener_succeeds in [true, false] {
                    let block = StartupProfileBlock::from_error(
                        ErrorKind::AlreadyExists,
                        || unreachable!(),
                        || source.clone().map_err(std::io::Error::from),
                    );
                    let events = RefCell::new(Vec::new());
                    block.finish(
                        confirmed,
                        |path| {
                            assert_eq!(path, old);
                            events.borrow_mut().push("open");
                            let attempt: Result<(), ErrorKind> = if opener_succeeds {
                                Ok(())
                            } else {
                                Err(ErrorKind::PermissionDenied)
                            };
                            let _ = attempt;
                        },
                        || events.borrow_mut().push("quit"),
                    );
                    let opened = confirmed && matches!(source, Ok(Some(_)));
                    assert_eq!(
                        events.into_inner().as_slice(),
                        if opened {
                            &["open", "quit"][..]
                        } else {
                            &["quit"][..]
                        },
                    );
                }
            }
        }
    }
}
