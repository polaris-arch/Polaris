//! Informational argument vocabulary shared by the two desktop launchers.
//! A query does not know or select a product host, profile, or process lease.

/// Informational CLI requests never select a profile or construct a desktop host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopCliQuery {
    Version,
    Help,
}

/// Both launchers answer these queries before loading the native UI or an executor.
pub fn desktop_cli_query<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> Option<DesktopCliQuery> {
    let has = |flags: &[&str]| {
        args.iter().any(|argument| {
            flags
                .iter()
                .any(|flag| argument.as_ref() == std::ffi::OsStr::new(flag))
        })
    };
    if has(&["-V", "--version"]) {
        Some(DesktopCliQuery::Version)
    } else if has(&["-h", "--help"]) {
        Some(DesktopCliQuery::Help)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_os_arguments_keep_query_precedence_and_do_not_classify_launch_modes() {
        use std::ffi::OsString;

        let native = ["--linux-desktop-admission", "--help", "-V"].map(OsString::from);
        assert_eq!(desktop_cli_query(&native), Some(DesktopCliQuery::Version));
        assert_eq!(
            desktop_cli_query(&[OsString::from("-h")]),
            Some(DesktopCliQuery::Help),
        );
        assert_eq!(
            desktop_cli_query(&[OsString::from("--headless-check")]),
            None
        );
        assert_eq!(
            desktop_cli_query(&[OsString::from("--prepare-deb-removal")]),
            None,
        );
        assert_eq!(desktop_cli_query(&[OsString::from("--unknown")]), None);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let lookalike = OsString::from_vec(b"--version\xff".to_vec());
            assert_eq!(desktop_cli_query(&[lookalike]), None);
        }
    }
}
