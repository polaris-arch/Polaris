mod set_read_timeout_gate;
mod windows_source_contract_tests;

#[cfg(unix)]
mod unix_tests;

#[cfg(unix)]
mod absolute_deadline_regressions;

mod windows_pipe_selection {
    use crate::connector::open_verified;
    use std::cell::RefCell;
    use std::io;
    use std::path::{Path, PathBuf};

    const SHARED: &str = r"\\.\pipe\polaris-helper";
    const PRIVATE: &str = r"\\.\pipe\polaris-helper-S-1-5-21-1-2-3-1001";

    /// Runs the policy with `opens` (path -> open result) and `trusted` (paths whose server passes
    /// the check). Returns the result plus every open and every check, in order.
    fn select(
        private: bool,
        opens: &[(&str, Result<(), i32>)],
        trusted: &[&str],
    ) -> (io::Result<(PathBuf, bool)>, Vec<String>) {
        let calls = RefCell::new(Vec::new());
        let result = open_verified(
            private.then(|| (PathBuf::from(PRIVATE), "user-sddl".to_owned())),
            (Path::new(SHARED), "shared-sddl"),
            |path| {
                calls.borrow_mut().push(format!("open {}", path.display()));
                match opens.iter().find(|(p, _)| Path::new(p) == path) {
                    Some((_, Ok(()))) => Ok(path.to_path_buf()),
                    Some((_, Err(code))) => Err(io::Error::from_raw_os_error(*code)),
                    None => Err(io::Error::from_raw_os_error(2)),
                }
            },
            |stream: &PathBuf, sddl| {
                calls
                    .borrow_mut()
                    .push(format!("verify {} {sddl}", stream.display()));
                if trusted.iter().any(|p| Path::new(p) == stream) {
                    Ok(())
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                }
            },
        );
        (result, calls.into_inner())
    }

    #[test]
    fn private_pipe_is_preferred_and_verified_against_its_own_descriptor() {
        let (result, calls) = select(true, &[(PRIVATE, Ok(())), (SHARED, Ok(()))], &[PRIVATE]);
        assert_eq!(result.unwrap(), (PathBuf::from(PRIVATE), false));
        assert_eq!(
            calls,
            [
                format!("open {PRIVATE}"),
                format!("verify {PRIVATE} user-sddl")
            ]
        );
    }

    #[test]
    fn missing_or_untrusted_private_pipe_falls_back_to_the_verified_shared_pipe() {
        // Old helper: no private pipe.
        let (result, _) = select(true, &[(SHARED, Ok(()))], &[SHARED]);
        assert_eq!(result.unwrap(), (PathBuf::from(SHARED), true));
        // Squatted private name: its server fails the check and is never used.
        let (result, calls) = select(true, &[(PRIVATE, Ok(())), (SHARED, Ok(()))], &[SHARED]);
        assert_eq!(result.unwrap(), (PathBuf::from(SHARED), true));
        assert_eq!(
            calls.last().unwrap(),
            &format!("verify {SHARED} shared-sddl")
        );
        // Connector without a private pipe goes straight to the shared one.
        let (result, calls) = select(false, &[(PRIVATE, Ok(())), (SHARED, Ok(()))], &[SHARED]);
        assert_eq!(result.unwrap(), (PathBuf::from(SHARED), true));
        assert_eq!(calls[0], format!("open {SHARED}"));
    }

    #[test]
    fn unverified_server_is_never_returned_so_no_token_is_written() {
        let (result, calls) = select(true, &[(PRIVATE, Ok(())), (SHARED, Ok(()))], &[]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(calls.len(), 4, "both pipes opened and rejected: {calls:?}");
    }

    #[test]
    fn busy_private_pipe_is_retried_by_the_caller_not_swapped_for_the_shared_one() {
        let (result, calls) = select(true, &[(PRIVATE, Err(231)), (SHARED, Ok(()))], &[SHARED]);
        assert_eq!(result.unwrap_err().raw_os_error(), Some(231));
        assert_eq!(calls, [format!("open {PRIVATE}")]);
    }
}
