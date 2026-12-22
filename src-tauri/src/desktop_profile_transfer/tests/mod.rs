use super::*;

#[test]
fn desktop_startup_destination_never_turns_fallback_into_import_authority() {
    use std::cell::RefCell;

    for (initial, later, expected_root, expected_warning) in [
        (Ok("/approved-config"), Ok("/approved-config"), "/approved-config/polaris", None),
        (Ok("/approved-config"), Err("notice path unavailable"), "/approved-config/polaris", None),
        (Err("initial path unavailable"), Ok("/later-host-config"), "./polaris", Some("initial path unavailable")),
        (Err("initial path unavailable"), Err("notice path unavailable"), "./polaris", Some("initial path unavailable")),
    ] {
        let admissions = RefCell::new([initial, later].into_iter());
        let resolve = || admissions.borrow_mut().next().expect("one result per invocation");
        let mut warnings = Vec::new();
        let root = startup_config_root(resolve().map(PathBuf::from), |error| warnings.push(error));
        assert_eq!(root, PathBuf::from(expected_root));
        assert_eq!(warnings, expected_warning.into_iter().collect::<Vec<_>>());
        assert_eq!(admissions.borrow().len(), 1, "keep later resolution lazy");
        let import_dir = resolve().ok().map(PathBuf::from);
        assert_eq!(import_dir, later.ok().map(PathBuf::from));
        assert_eq!(admissions.borrow().len(), 0);
    }
}

#[test]
fn installed_import_path_keeps_host_lookup_lazy_and_authoritative() {
    use std::cell::Cell;

    #[cfg(windows)]
    let base = PathBuf::from(r"C:\synthetic-config");
    #[cfg(not(windows))]
    let base = PathBuf::from("/synthetic-config");
    let installed = base.join(NEW_ID);
    let old_path = base.join(OLD_ID).join(PROFILE);
    let relative = PathBuf::from("relative-config");
    let non_product_override = base.join("configured-other-app-directory");

    for (id, app, parent, expected, lookups) in [
        (NEW_ID, None, Some(base.clone()), None, 1),
        ("foreign.example", Some(installed.clone()), Some(base.clone()), None, 2),
        (NEW_ID, Some(installed.clone()), None, None, 3),
        (NEW_ID, Some(base.clone()), Some(base.clone()), None, 3),
        (NEW_ID, Some(non_product_override), Some(base.clone()), None, 3),
        (NEW_ID, Some(relative.join(NEW_ID)), Some(relative), None, 3),
        (NEW_ID, Some(installed), Some(base), Some(old_path), 3),
    ] {
        let step = Cell::new(0);
        let candidate = installed_legacy_import_path(
            || {
                assert_eq!(step.replace(1), 0);
                app
            },
            || {
                assert_eq!(step.replace(2), 1);
                id
            },
            || {
                assert_eq!(step.replace(3), 2);
                parent
            },
        );
        assert_eq!(candidate, expected);
        assert_eq!(step.get(), lookups);
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[test]
fn installed_config_overrides_still_use_the_tauri_app_handle() {
    use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};

    let make_app = |path: &str| {
        let mut context = mock_context::<MockRuntime, _>(noop_assets());
        context.config_mut().app.app_directories_override =
            Some(serde_json::from_value(serde_json::json!({ "config": path })).unwrap());
        mock_builder().build(context).unwrap()
    };
    #[cfg(target_os = "windows")]
    let synthetic = r"C:\Polaris synthetic override";
    #[cfg(target_os = "linux")]
    let synthetic = "/polaris-synthetic-override";
    let app = make_app(synthetic);
    assert_eq!(
        installed_app_config_dir(app.handle()).unwrap(),
        PathBuf::from(synthetic),
    );
    let rejected = make_app("$POLARIS_UNKNOWN_BASE/never-resolved");
    assert!(matches!(
        installed_app_config_dir(rejected.handle()),
        Err(tauri::Error::InvalidAppDirectoriesOverride(_, _))
    ));
}

fn profiles(base: &Path) -> (PathBuf, PathBuf) {
    let current = base.join(NEW_ID).join(PROFILE);
    let legacy = legacy_path(base, &current).unwrap();
    fs::create_dir_all(&legacy).unwrap();
    (legacy, current)
}

fn put(directory: &Path, relative: &str, contents: &str) {
    let path = directory.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn settings() -> String {
    polaris_store::default_config().to_string()
}

/// `prepare_on_start` refuses an elevated Windows process: an elevated token's
/// default owner is often BUILTIN\Administrators, not TokenUser, so every object
/// these fixtures and the transfer create fails the private-profile check.
/// Hosted Windows runners are elevated (UAC disabled); skip there.
fn elevated_windows() -> bool {
    #[cfg(windows)]
    if polaris_helper::platform::windows::native_caller::require_non_elevated_process().is_err() {
        eprintln!("skipped: the desktop profile transfer runs only without Windows elevation");
        return true;
    }
    false
}

#[test]
fn transfers_same_user_settings_assets_and_mesh_state_and_retires_only_known_entries() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    let mut config = polaris_store::default_config();
    config["hardwareAcceleration"] = false.into();
    config["privacyPasswordHash"] = "legacy".into();
    let settings = config.to_string();
    let password = polaris_store::privacy_lock::hash_password("test password", &[5; 16]).unwrap();
    let password_bytes = serde_json::to_string(&password).unwrap();
    let durable = [
        ("config.json", settings.as_str()),
        ("privacy-lock.json", &password_bytes),
        ("rules/private.srs", "rules"),
        ("rule-resource/cached.json", "resource"),
        ("custom-rules/inline.json", "custom rules"),
        ("icons/custom.png", "icon"),
        ("tailscale/homelab/tailscaled.state", "login"),
        ("tailscale/homelab/Taildrop/document.txt", "received file"),
    ];
    for (name, bytes) in durable {
        put(&old, name, bytes);
    }
    put(&old, "helper-client.token", "old client");
    put(&old, "logs/polaris.log", "diagnostic history");
    put(
        &old,
        "tailscale/homelab/Taildrop/receiving.partial",
        "unfinished file",
    );
    put(
        old.parent().unwrap(),
        ".window-state.json",
        r#"{"main":{}}"#,
    );
    fs::create_dir(old.join("rules/.update")).unwrap();
    put(&old, "staged-config.pending", "old process");
    put(&old, "rules/personal-notes.txt", "unknown");
    assert!(!transfer_profile(&old, &new).unwrap());
    for (name, bytes) in durable {
        assert_eq!(fs::read_to_string(new.join(name)).unwrap(), bytes);
        assert!(!old.join(name).exists());
    }
    let migrated_lock: polaris_store::PrivacyPasswordHash =
        serde_json::from_reader(File::open(new.join("privacy-lock.json")).unwrap()).unwrap();
    assert!(polaris_store::privacy_lock::verify(
        "test password",
        &migrated_lock
    ));
    for name in [
        "helper-client.token",
        "staged-config.pending",
        "logs/polaris.log",
        "rules/.update",
    ] {
        assert!(!old.join(name).exists());
        assert!(!new.join(name).exists());
    }
    for name in [
        "rules/personal-notes.txt",
        "tailscale/homelab/Taildrop/receiving.partial",
    ] {
        assert!(old.join(name).exists());
        assert!(!new.join(name).exists());
    }
    assert!(new.parent().unwrap().join(".window-state.json").is_file());
    assert!(!old.parent().unwrap().join(".window-state.json").exists());
}

#[test]
fn keeps_the_old_profile_and_credentials_while_takeover_recovery_is_pending() {
    if elevated_windows() {
        return;
    }
    for marker in TAKEOVER_MARKERS {
        let base = tempfile::tempdir().unwrap();
        let (old, new) = profiles(base.path());
        put(&old, CONFIG, &settings());
        put(&old, "helper-client.token", "old client");
        assert!(!pending_takeover(&old).unwrap());
        put(&old, marker, "pending system recovery");
        assert!(pending_takeover(&old).unwrap());
        assert_eq!(
            transfer_profile(&old, &new).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert!(!new.parent().unwrap().exists());
        for name in [CONFIG, "helper-client.token", marker] {
            assert!(old.join(name).is_file());
        }
        put(&new, CONFIG, &settings());
        assert!(!transfer_profile(&old, &new).unwrap());
        assert!(pending_takeover(&old).unwrap());
    }
}

#[test]
fn preserves_managed_tailscale_payload_without_recreating_its_custody() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    let root = if cfg!(windows) {
        WINDOWS_TAILSCALE
    } else {
        "tailscale"
    };
    let directory = format!("{root}/node");
    let incarnation = format!("{directory}/{DIRECTORY_INCARNATION}");
    let login = format!("{directory}/tailscaled.state");
    let received = format!("{directory}/Taildrop/file.txt");
    let control = ".polaris-directory-control-example/domain.json";
    for name in [&incarnation, &login, &received, control] {
        put(&old, name, "legacy data");
    }
    put(&old, CONFIG, &settings());
    assert!(transfer_profile(&old, &new).unwrap());
    assert!(new.join(CONFIG).is_file());
    assert!(!old.join(CONFIG).exists());
    for name in [&incarnation, &login, &received, control] {
        assert!(old.join(name).is_file());
        assert!(!new.join(name).exists());
    }
    assert!(transfer_profile(&old, &new).unwrap());
    fs::remove_file(old.join(login)).unwrap();
    assert!(transfer_profile(&old, &new).unwrap());
    fs::remove_file(old.join(received)).unwrap();
    assert!(!transfer_profile(&old, &new).unwrap());
}

#[test]
fn does_not_report_a_managed_scope_with_only_incarnation_metadata() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    let root = if cfg!(windows) {
        WINDOWS_TAILSCALE
    } else {
        "tailscale"
    };
    let marker = format!("{root}/node/{DIRECTORY_INCARNATION}");
    put(&old, &marker, "incarnation");
    put(&old, CONFIG, &settings());
    assert!(!transfer_profile(&old, &new).unwrap());
    assert!(old.join(marker).is_file());
    assert!(!new.join(root).exists());

    #[cfg(windows)]
    {
        // An existing native path that fails the directory check is retained and
        // reported without reopening or replacing the migrated configuration.
        fs::remove_dir_all(old.join(root)).unwrap();
        put(&old, root, "uninspectable native path");
        assert!(transfer_profile(&old, &new).unwrap());
        assert!(old.join(root).is_file());
        assert!(!new.join(root).exists());
    }
}

#[test]
fn keeps_both_profiles_when_current_configuration_exists() {
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    put(&old, CONFIG, r#"{"logLevel":"warn"}"#);
    put(&old, "rules/legacy.srs", "old");
    put(&new, CONFIG, r#"{"logLevel":"info"}"#);
    transfer_profile(&old, &new).unwrap();
    assert_eq!(
        fs::read_to_string(old.join(CONFIG)).unwrap(),
        r#"{"logLevel":"warn"}"#
    );
    assert_eq!(
        fs::read_to_string(new.join(CONFIG)).unwrap(),
        r#"{"logLevel":"info"}"#
    );
    assert!(!new.join("rules").exists());
}

#[test]
fn ignores_cache_only_legacy_and_nonstandard_target() {
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    put(&old, "logs/polaris.log", "legacy cache");
    transfer_profile(&old, &new).unwrap();
    assert!(!new.exists());
    let custom = base.path().join("isolated").join(PROFILE);
    assert!(legacy_path(base.path(), &custom).is_none());
}

#[test]
fn semantic_failure_keeps_old_config_and_retries_without_an_empty_new_profile() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    put(&old, CONFIG, r#"{"servers":"invalid list"}"#);
    put(&old, "rules/legacy.srs", "immutable rule");
    assert!(transfer_profile(&old, &new).is_err());
    assert!(old.join(CONFIG).is_file());
    assert!(!new.exists());
    put(&old, CONFIG, &settings());
    transfer_profile(&old, &new).unwrap();
    assert!(new.join(CONFIG).is_file());
    assert!(!old.parent().unwrap().exists());
}

#[test]
fn previous_startup_logs_matching_rules_and_window_state_do_not_block_transfer() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    put(&old, CONFIG, &settings());
    put(&old, "rules/legacy.srs", "same known rule");
    put(&new, "rules/legacy.srs", "same known rule");
    put(&new, "logs/polaris.log", "new log");
    put(old.parent().unwrap(), ".window-state.json", "old window");
    put(new.parent().unwrap(), ".window-state.json", "new window");
    transfer_profile(&old, &new).unwrap();
    assert_eq!(fs::read_to_string(new.join(CONFIG)).unwrap(), settings());
    assert_eq!(
        fs::read_to_string(new.join("logs/polaris.log")).unwrap(),
        "new log"
    );
    assert_eq!(
        fs::read_to_string(old.parent().unwrap().join(".window-state.json")).unwrap(),
        "old window"
    );
    assert_eq!(
        fs::read_to_string(new.parent().unwrap().join(".window-state.json")).unwrap(),
        "new window"
    );
}

#[test]
fn replaces_an_existing_empty_leaf_without_overwriting_user_data() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    put(&old, CONFIG, &settings());
    for name in RETIRED_STARTUP_LOGS {
        put(&old, name, "old startup diagnostics");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(old.join(name), fs::Permissions::from_mode(0o000)).unwrap();
        }
    }
    fs::create_dir_all(&new).unwrap();
    transfer_profile(&old, &new).unwrap();
    assert_eq!(fs::read_to_string(new.join(CONFIG)).unwrap(), settings());
    assert!(!old.exists());
}

#[test]
fn refuses_different_existing_auxiliary_files() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    put(&old, CONFIG, &settings());
    put(&old, "rules/same.srs", "old rule");
    put(&new, "rules/same.srs", "independent rule");
    assert!(transfer_profile(&old, &new).is_err());
    assert!(old.join(CONFIG).is_file());
    assert!(!new.join(CONFIG).exists());
    assert_eq!(
        fs::read_to_string(new.join("rules/same.srs")).unwrap(),
        "independent rule"
    );
}

#[test]
#[cfg(unix)]
fn does_not_copy_or_delete_linked_entries() {
    use std::os::unix::fs::symlink;

    let base = tempfile::tempdir().unwrap();
    let (old, new) = profiles(base.path());
    put(&old, CONFIG, &settings());
    put(base.path(), "elsewhere/hidden.srs", "outside");
    let elsewhere = base.path().join("elsewhere");
    symlink(&elsewhere, old.join("rules")).unwrap();
    assert!(transfer_profile(&old, &new).is_err());
    fs::remove_file(old.join("rules")).unwrap();
    fs::create_dir(old.join("rules")).unwrap();
    fs::hard_link(elsewhere.join("hidden.srs"), old.join("rules/hidden.srs")).unwrap();
    assert!(transfer_profile(&old, &new).is_err());
    assert!(old.join(CONFIG).is_file());
    assert!(!new.exists());
    assert_eq!(
        fs::read_to_string(elsewhere.join("hidden.srs")).unwrap(),
        "outside"
    );

    fs::remove_file(old.join("rules/hidden.srs")).unwrap();
    symlink(
        elsewhere.join("hidden.srs"),
        old.join(RETIRED_STARTUP_LOGS[0]),
    )
    .unwrap();
    fs::hard_link(
        elsewhere.join("hidden.srs"),
        old.join(RETIRED_STARTUP_LOGS[1]),
    )
    .unwrap();
    transfer_profile(&old, &new).unwrap();
    for name in RETIRED_STARTUP_LOGS {
        assert!(fs::symlink_metadata(old.join(name)).is_ok());
    }
    assert_eq!(
        fs::read_to_string(elsewhere.join("hidden.srs")).unwrap(),
        "outside"
    );
}

#[test]
fn startup_profile_keeps_existing_config_and_reports_prior_takeover() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (previous, current) = profiles(base.path());
    let previous_config = br#"{"logLevel":"warn"}"#;
    let current_config = br#"{"logLevel":"info"}"#;
    fs::write(previous.join(CONFIG), previous_config).unwrap();
    fs::create_dir_all(&current).unwrap();
    fs::write(current.join(CONFIG), current_config).unwrap();
    let prior_takeover = previous.join(TAKEOVER_MARKERS[0]);
    for expected in [
        StartupProfileNotice::Import,
        StartupProfileNotice::ImportWithRecovery,
    ] {
        if expected == StartupProfileNotice::ImportWithRecovery {
            fs::write(&prior_takeover, b"synthetic marker").unwrap();
        }
        let workspace = prepare_on_start(
            NEW_ID,
            current.clone(),
            || Some(base.path().to_path_buf()),
            || Some(base.path().join(NEW_ID)),
        )
        .unwrap();
        assert_eq!(workspace.notice(), Some(expected));
        assert_eq!(workspace.start_runtime(|root| root), current);
        assert_eq!(fs::read(previous.join(CONFIG)).unwrap(), previous_config);
        assert_eq!(fs::read(current.join(CONFIG)).unwrap(), current_config);
    }
    assert_eq!(fs::read(prior_takeover).unwrap(), b"synthetic marker");
}

#[test]
fn startup_profile_does_not_grant_transfer_to_nonstandard_profile_or_identifier() {
    use std::cell::Cell;
    let base = tempfile::tempdir().unwrap();
    let (previous, current) = profiles(base.path());
    put(&previous, CONFIG, r#"{"logLevel":"warn"}"#);
    let fallback = base.path().join("isolated").join(PROFILE);
    let examined_install = Cell::new(false);
    let workspace = prepare_on_start(
        NEW_ID,
        fallback.clone(),
        || Some(base.path().to_path_buf()),
        || {
            examined_install.set(true);
            None
        },
    )
    .unwrap();
    assert_eq!(workspace.notice(), None);
    assert_eq!(workspace.start_runtime(|root| root), fallback);
    assert!(examined_install.get());
    assert!(!fallback.exists());

    let workspace = prepare_on_start(
        OLD_ID,
        current.clone(),
        || panic!("another identifier must not resolve the config root"),
        || Some(base.path().join(NEW_ID)),
    )
    .unwrap();
    assert_eq!(workspace.notice(), None);
    assert_eq!(workspace.start_runtime(|root| root), current);
    assert!(!current.exists());
    assert!(previous.join(CONFIG).is_file());
}

#[test]
fn takeover_marker_blocks_workspace_before_default_profile_creation() {
    if elevated_windows() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (previous, current) = profiles(base.path());
    put(&previous, CONFIG, r#"{"logLevel":"warn"}"#);
    put(
        &previous,
        TAKEOVER_MARKERS[0],
        "synthetic recovery in progress",
    );
    let result = prepare_on_start(
        NEW_ID,
        current.clone(),
        || Some(base.path().to_path_buf()),
        || panic!("a blocked transfer must not probe import metadata"),
    )
    .map(|workspace| workspace.start_runtime(|_| panic!("runtime must not start")));
    assert_eq!(result.unwrap_err().kind(), ErrorKind::WouldBlock);
    assert!(!current.exists());
    assert!(previous.join(CONFIG).is_file());
    assert!(previous.join(TAKEOVER_MARKERS[0]).is_file());
}
