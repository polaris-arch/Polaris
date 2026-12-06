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
            private
                .then(|| (PathBuf::from(PRIVATE), "user-sddl".to_owned()))
                .into_iter()
                .collect(),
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
            |path| calls.borrow_mut().push(format!("wait {}", path.display())),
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
    fn busy_private_pipe_gets_one_bounded_wait_then_the_shared_pipe_is_used() {
        // A stale or overloaded private name that stays busy cannot hold the caller up.
        let (result, calls) = select(true, &[(PRIVATE, Err(231)), (SHARED, Ok(()))], &[SHARED]);
        assert_eq!(result.unwrap(), (PathBuf::from(SHARED), true));
        assert_eq!(
            calls,
            [
                format!("open {PRIVATE}"),
                format!("wait {PRIVATE}"),
                format!("open {PRIVATE}"),
                format!("open {SHARED}"),
                format!("verify {SHARED} shared-sddl"),
            ]
        );
        // A busy shared pipe is left to the caller's retry loop.
        let (result, _) = select(true, &[(PRIVATE, Err(231)), (SHARED, Err(231))], &[]);
        assert_eq!(result.unwrap_err().raw_os_error(), Some(231));
    }

    #[test]
    fn private_pipe_freed_during_the_wait_is_used() {
        use std::cell::Cell;
        let opens = Cell::new(0);
        let result = open_verified(
            vec![(PathBuf::from(PRIVATE), "user-sddl".to_owned())],
            (Path::new(SHARED), "shared-sddl"),
            |path| {
                opens.set(opens.get() + 1);
                if path == Path::new(PRIVATE) && opens.get() == 1 {
                    Err(io::Error::from_raw_os_error(231))
                } else {
                    Ok(path.to_path_buf())
                }
            },
            |_, _| Ok(()),
            |_| {},
        );
        assert_eq!(result.unwrap(), (PathBuf::from(PRIVATE), false));
        assert_eq!(opens.get(), 2);
    }

    #[test]
    fn private_pipe_reopened_after_the_wait_is_still_verified() {
        // The second open after a busy wait goes through the same server check: a name taken in
        // the meantime must not receive the token, so the shared pipe is used.
        use std::cell::Cell;
        let opens = Cell::new(0);
        let calls = RefCell::new(Vec::new());
        let result = open_verified(
            vec![(PathBuf::from(PRIVATE), "user-sddl".to_owned())],
            (Path::new(SHARED), "shared-sddl"),
            |path| {
                opens.set(opens.get() + 1);
                if path == Path::new(PRIVATE) && opens.get() == 1 {
                    Err(io::Error::from_raw_os_error(231))
                } else {
                    Ok(path.to_path_buf())
                }
            },
            |stream: &PathBuf, sddl| {
                calls
                    .borrow_mut()
                    .push(format!("verify {} {sddl}", stream.display()));
                if stream == Path::new(SHARED) {
                    Ok(())
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                }
            },
            |_| {},
        );
        assert_eq!(result.unwrap(), (PathBuf::from(SHARED), true));
        assert_eq!(
            calls.into_inner(),
            [
                format!("verify {PRIVATE} user-sddl"),
                format!("verify {SHARED} shared-sddl"),
            ]
        );
    }

    #[test]
    fn private_pipes_are_tried_in_order_and_unverified_ones_skipped() {
        const ADMIN: &str = r"\\.\pipe\polaris-helper-admin-0";
        let calls = RefCell::new(Vec::new());
        let result = open_verified(
            vec![
                (PathBuf::from(ADMIN), "admin-sddl".to_owned()),
                (PathBuf::from(PRIVATE), "user-sddl".to_owned()),
            ],
            (Path::new(SHARED), "shared-sddl"),
            |path| {
                calls.borrow_mut().push(format!("open {}", path.display()));
                Ok(path.to_path_buf())
            },
            |stream: &PathBuf, sddl| {
                calls
                    .borrow_mut()
                    .push(format!("verify {} {sddl}", stream.display()));
                if stream == Path::new(PRIVATE) {
                    Ok(())
                } else {
                    Err(io::ErrorKind::PermissionDenied.into())
                }
            },
            |_| unreachable!("no pipe is busy"),
        );
        assert_eq!(result.unwrap(), (PathBuf::from(PRIVATE), false));
        assert_eq!(
            calls.into_inner(),
            [
                format!("open {ADMIN}"),
                format!("verify {ADMIN} admin-sddl"),
                format!("open {PRIVATE}"),
                format!("verify {PRIVATE} user-sddl"),
            ]
        );
    }

    #[test]
    fn name_file_must_be_readable_and_name_a_private_pipe_of_its_owner() {
        use crate::connector::private_pipe;
        use polaris_helper_proto::user_endpoint::{windows_pipe_name, windows_sddl, WINDOWS_ADMIN};
        let sid = "S-1-5-21-1-2-3-1001";
        let nonce = "0123456789abcdef0123456789abcdef";
        let name = windows_pipe_name(sid, nonce);
        assert_eq!(
            private_pipe(sid, Ok(name.clone())),
            Some((PathBuf::from(&name), windows_sddl(sid)))
        );
        let admin = windows_pipe_name(WINDOWS_ADMIN, nonce);
        assert_eq!(
            private_pipe(WINDOWS_ADMIN, Ok(admin.clone())),
            Some((PathBuf::from(&admin), windows_sddl(WINDOWS_ADMIN)))
        );
        // Unreadable (an ordinary user and the administrators' file), another owner's pipe, a
        // remote or non-pipe path: no private pipe, so nothing is opened and no token is sent
        // there; the caller goes on to the verified shared pipe.
        assert_eq!(
            private_pipe(WINDOWS_ADMIN, Err(io::ErrorKind::PermissionDenied.into())),
            None
        );
        assert_eq!(private_pipe(sid, Err(io::ErrorKind::NotFound.into())), None);
        assert_eq!(private_pipe(WINDOWS_ADMIN, Ok(name.clone())), None);
        assert_eq!(
            private_pipe(sid, Ok(name.replace(r"\\.\", r"\\host\"))),
            None
        );
        assert_eq!(private_pipe(sid, Ok(format!("{name}\n"))), None);
        assert_eq!(private_pipe(sid, Ok(r"C:\Users\Public\x".into())), None);
    }
}
