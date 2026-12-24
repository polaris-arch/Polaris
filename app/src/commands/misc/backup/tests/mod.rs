use super::*;
use crate::commands::picked_file::{finish_android_picker, AndroidPickedDocument};
use polaris_store::backup::parse_backup_content;

#[test]
fn ios_document_size_rejection_preserves_the_backup_limit_message() {
    assert_eq!(
        ios_backup_pick_error("Selected document exceeds its size limit"),
        "fileTooLarge"
    );
    for error in [
        "The foreground iOS scene cannot present a document",
        "iOS document transfer failed",
    ] {
        assert_eq!(ios_backup_pick_error(error), "readFailed");
    }
}

#[test]
fn android_picker_back_is_a_successful_optional_file_field() {
    for reply in ["{}", r#"{"file":null}"#] {
        let parsed = serde_json::from_str::<AndroidPickedDocument>(reply);
        assert!(finish_android_picker(Ok::<_, ()>(parsed), "readFailed")
            .unwrap()
            .is_none());
    }
}

#[test]
fn android_picker_delivers_the_same_file_and_optional_display_name() {
    let wire =
        r#"{"file":"content://synthetic.invalid/document/backup%3A1","displayName":"Example"}"#;
    let parsed = serde_json::from_str::<AndroidPickedDocument>(wire);
    let (file, name) = finish_android_picker(Ok::<_, ()>(parsed), "readFailed")
        .unwrap()
        .unwrap();
    assert_eq!(
        file.to_string(),
        "content://synthetic.invalid/document/backup%3A1"
    );
    assert_eq!(name.as_deref(), Some("Example"));
}

#[test]
fn android_picker_failures_do_not_become_cancellation() {
    let join = Err::<Result<AndroidPickedDocument, ()>, _>("synthetic task failure");
    let reject = Ok::<_, ()>(Err::<AndroidPickedDocument, _>("synthetic host failure"));
    let malformed = Ok::<_, ()>(serde_json::from_str::<AndroidPickedDocument>(
        r#"{"file":7}"#,
    ));
    assert_eq!(
        finish_android_picker(join, "readFailed").unwrap_err(),
        "readFailed"
    );
    assert_eq!(
        finish_android_picker(reject, "writeFailed").unwrap_err(),
        "writeFailed"
    );
    assert_eq!(
        finish_android_picker(malformed, "readFailed").unwrap_err(),
        "readFailed"
    );
}

#[test]
fn import_rejection_is_distinct_from_a_disk_failure_without_exposing_values() {
    assert_eq!(
        backup_save_error_code(&polaris_store::StoreError::validation(
            SHARED_DEPENDENCY_CONFLICT,
        )),
        "sharedDependencyConflict"
    );
    assert_eq!(
        backup_save_error_code(&polaris_store::StoreError::validation(
            "invalid bypassLANList CIDR: private value",
        )),
        "invalidBypassLANList"
    );
    assert_eq!(
        backup_save_error_code(&polaris_store::StoreError::validation(
            "unknown: private value"
        )),
        "configValidationFailed"
    );
    assert_eq!(
        backup_save_error_code(&polaris_store::StoreError::validation(
            crate::runtime::config::IDENTITY_AMBIGUOUS,
        )),
        "serverIdentityAmbiguous"
    );
    assert_eq!(
        backup_save_error_code(&polaris_store::StoreError::DnsDependency(
            "private name".into()
        )),
        "DNS_DEPENDENCY_INVALID"
    );
    assert_eq!(
        backup_save_error_code(&polaris_store::StoreError::Io("private local path".into(),)),
        "saveFailed"
    );
}

#[test]
fn backup_failure_exposes_only_the_stable_error_code() {
    let payload = backup_failure("writeFailed");
    assert_eq!(payload["success"], false);
    assert_eq!(payload["errorCode"], "writeFailed");
    assert!(payload.get("error").is_none());
    assert!(payload.get("diagnostic").is_none());
}

#[tokio::test]
async fn backup_operation_remains_busy_until_native_work_finishes() {
    let operation = try_start_backup_operation().unwrap();
    let picker = Arc::clone(&operation);
    drop(operation);
    assert!(try_start_backup_operation().is_none());
    drop(picker);

    let operation = try_start_backup_operation().unwrap();
    let worker_operation = Arc::clone(&operation);
    let (started, waiting) = tokio::sync::oneshot::channel();
    let (finish, work) = std::sync::mpsc::channel();
    let worker = tokio::task::spawn_blocking(move || {
        let _operation = worker_operation;
        started.send(()).unwrap();
        let _ = work.recv();
    });
    waiting.await.unwrap();
    drop(operation);
    assert!(try_start_backup_operation().is_none());
    finish.send(()).unwrap();
    worker.await.unwrap();
    assert!(try_start_backup_operation().is_some());
}

#[test]
fn selected_invalid_mesh_policy_fails_export_before_file_picker() {
    let mut config = polaris_store::store::default_config();
    config["meshRoutePolicy"] = json!({
        "schemaVersion": 1,
        "candidateOrder": ["ts-a"],
        "authKey": "must-not-export"
    });
    assert_eq!(
        pick_checked_categories(&config, &[BackupCategory::MeshRouting]),
        Err("meshRoutingInvalidPolicy")
    );
    assert!(
        pick_checked_categories(&config, &[BackupCategory::GeneralSettings])
            .unwrap()
            .get("meshRoutePolicy")
            .is_none()
    );
}

/* ══════════════ content-URI 往返门（备份导出 / 导入这一组）══════════════ */
//
// 门的本体与射程自曝在 `commands::picked_file::tests` 的头注里。这里驱动的是**备份腿自己的
// 那两道缝**（`finish_export` / `read_import_source`）——它们回的就是命令回给前端的那个信封，
// 所以「不落 cancelled」在这里是逐字可断言的，而不是靠推。

use crate::commands::picked_file::tests::{
    desktop_target, file_url_of, saf_file_path, RecordingGateway, SAF_URI,
};
use crate::test_support::TestDir;

mod restore_integration;

#[test]
fn exporting_to_a_content_uri_is_not_reported_as_cancelled_and_really_writes() {
    let dir = TestDir::new("polaris-backup-export-uri");
    let gateway = RecordingGateway::new(dir.path().join("saf-doc"));

    let payload = finish_export(&gateway, Some(saf_file_path()), "{\"version\":\"1.1\"}");

    // ① 不落 cancelled —— 这正是 W-18 修掉的那个静默形态。
    assert_eq!(payload["success"], true);
    assert!(
        payload.get("errorCode").is_none(),
        "URI 目标不许被判成失败/取消"
    );
    // ② 回执是 URI 原文：前端把它原样喂回 `backup_import_apply` 才能二次打开同一个文档。
    assert_eq!(payload["filePath"], SAF_URI);
    // ③ 字节真的写出去了 ——「什么都没发生」不会落 cancelled，只有这一条抓得住它。
    assert_eq!(gateway.contents().as_deref(), Some("{\"version\":\"1.1\"}"));
    assert_eq!(gateway.calls(), vec![SAF_URI.to_string()]);
}

#[test]
fn exporting_a_backup_to_a_content_uri_overwrites_a_longer_existing_document() {
    // 上一条只在空文件上写一次 ⇒ 把 `overwrite_opts()` 的 `truncate` 删掉整批门照绿（实测过）。
    // 备份是本仓受害最重的那条腿：没有截断时，新备份带着旧文档的尾巴落盘，**导出当场报成功**，
    // 一直到用户按恢复、`parse_backup_content` 判 invalidFormat 才暴露。
    let dir = TestDir::new("polaris-backup-export-truncate");
    let gateway = RecordingGateway::new(dir.path().join("saf-doc"));
    gateway.seed("{\"version\":\"1.0\",\"config\":{\"OLD\":\"这份旧备份比新的长得多得多\"}}");

    let payload = finish_export(&gateway, Some(saf_file_path()), "{\"v\":\"1.1\"}");

    assert_eq!(payload["success"], true);
    assert_eq!(
        gateway.contents().as_deref(),
        Some("{\"v\":\"1.1\"}"),
        "必须逐字相等 —— 留下旧尾巴同样会让 success / contains 通过，却写出一份解析不了的备份"
    );
}

#[test]
fn exporting_a_backup_to_a_file_url_goes_through_the_gateway() {
    // iOS 形态。射程：iOS 真机未验，见 `picked_file::tests` 头注射程自曝 4。
    let dir = TestDir::new("polaris-backup-export-file-url");
    let gateway = RecordingGateway::new(dir.path().join("ios-doc"));
    let target = file_url_of(&dir.path().join("out.polaris-backup"));

    let payload = finish_export(&gateway, Some(target.clone()), "{\"v\":\"1.1\"}");

    assert_eq!(payload["success"], true);
    assert_eq!(payload["filePath"], target.to_string());
    assert_eq!(gateway.contents().as_deref(), Some("{\"v\":\"1.1\"}"));
    assert_eq!(gateway.calls(), vec![target.to_string()]);
}

#[test]
fn exporting_to_a_local_path_still_goes_through_std_fs() {
    // 桌面负侧：只喂**裸路径** —— 桌面的对话框只产得出这一种（见 `file_url_of` 的文档）。
    let dir = TestDir::new("polaris-backup-export-path");
    let out = dir.path().join("polaris-backup.polaris-backup");
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));

    let payload = finish_export(
        &gateway,
        Some(desktop_target(&out)),
        "{\"version\":\"1.0\"}",
    );
    assert_eq!(payload["success"], true);
    // 桌面回执逐字不变：仍是路径字符串，不是 URL。
    assert_eq!(payload["filePath"], out.to_string_lossy().as_ref());
    assert_eq!(
        std::fs::read_to_string(&out).unwrap(),
        "{\"version\":\"1.0\"}"
    );
    assert!(
        gateway.calls().is_empty(),
        "桌面导出必须仍走 std::fs 原路，一次都不该碰插件网关"
    );
}

#[test]
fn only_a_real_cancel_is_reported_as_cancelled() {
    let dir = TestDir::new("polaris-backup-export-cancel");
    let gateway = RecordingGateway::new(dir.path().join("saf-doc"));

    // 正向对照：这套判据分得清「取消」与「写成了」——上面两条全绿的同时，这一条必须是 cancelled。
    let payload = finish_export(&gateway, None, "{}");
    assert_eq!(payload["success"], false);
    assert_eq!(payload["errorCode"], "cancelled");
    assert!(gateway.contents().is_none());
}

#[test]
fn a_write_failure_is_reported_as_write_failed_not_as_cancelled() {
    // 第二条正向对照：喂一个已知打不开的目标，证明失败真的报得出来，而不是被吃成取消。
    let dir = TestDir::new("polaris-backup-export-failure");
    let gateway = RecordingGateway::new(dir.path().join("no-such-dir").join("doc"));

    let payload = finish_export(&gateway, Some(saf_file_path()), "{}");
    assert_eq!(payload["errorCode"], "writeFailed");
}

#[test]
fn importing_from_a_content_uri_is_not_reported_as_cancelled_and_really_reads() {
    let dir = TestDir::new("polaris-backup-import-uri");
    let gateway = RecordingGateway::new(dir.path().join("saf-doc"));
    gateway.seed("{\"version\":\"1.1\",\"config\":{}}");

    let outcome = read_import_source(&gateway, Some(saf_file_path()));

    assert_eq!(
        outcome,
        ImportSource::Loaded {
            parsed: parse_backup_content("{\"version\":\"1.1\",\"config\":{}}").unwrap(),
            file_path: SAF_URI.to_string(),
            preview_digest: polaris_updater::sha256_hex(b"{\"version\":\"1.1\",\"config\":{}}"),
        },
        "URI 目标必须真的读到正文，且回执是能二次打开的那个 URI"
    );
    assert_eq!(gateway.calls(), vec![SAF_URI.to_string()]);
}

#[test]
fn importing_from_a_local_path_still_goes_through_std_fs() {
    // 桌面负侧：只喂**裸路径**。
    let dir = TestDir::new("polaris-backup-import-path");
    let src = dir.path().join("in.polaris-backup");
    std::fs::write(&src, "{\"version\":\"1.0\",\"config\":{}}").unwrap();
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));

    assert_eq!(
        read_import_source(&gateway, Some(desktop_target(&src))),
        ImportSource::Loaded {
            parsed: parse_backup_content("{\"version\":\"1.0\",\"config\":{}}").unwrap(),
            file_path: src.to_string_lossy().into_owned(),
            preview_digest: polaris_updater::sha256_hex(b"{\"version\":\"1.0\",\"config\":{}}"),
        }
    );
    assert!(gateway.calls().is_empty(), "桌面导入必须仍走 std::fs 原路");
}

#[test]
fn a_dropped_backup_reads_like_the_same_file_picked_by_path() {
    let dir = TestDir::new("polaris-backup-import-drop");
    let src = dir.path().join("in.polaris-backup");
    let content = "{\"version\":\"1.0\",\"config\":{}}";
    std::fs::write(&src, content).unwrap();
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));

    let ImportSource::Loaded {
        parsed,
        preview_digest,
        ..
    } = read_import_source(&gateway, Some(desktop_target(&src)))
    else {
        panic!("picked file must load");
    };
    assert_eq!(
        read_dropped_source(content),
        ImportSource::Loaded {
            parsed,
            file_path: String::new(),
            preview_digest
        }
    );
    assert_eq!(
        read_dropped_source("nope"),
        ImportSource::Failed("invalidFormat")
    );
}

#[test]
fn import_cancel_and_import_read_failure_stay_distinguishable() {
    let dir = TestDir::new("polaris-backup-import-negative");
    let gateway = RecordingGateway::new(dir.path().join("no-such-dir").join("doc"));

    assert_eq!(read_import_source(&gateway, None), ImportSource::Cancelled);
    assert_eq!(
        read_import_source(&gateway, Some(saf_file_path())),
        ImportSource::Failed("readFailed"),
        "读不出来是 readFailed，不是 cancelled —— 两者混同正是本批修掉的缺陷"
    );
}

/* ────── 二次打开（`backup_import_apply`）：本批第一版一条判据都没有的那条腿 ────── */
//
// 它是五条腿里唯一真正执行整类替换的那条。pick / 预览成功而 apply 失败，用户看到的是
// 「选好了、类目也列出来了、按恢复没反应」。第一版把它留在命令体里没抽缝：实测把入参改成
// `file_path.trim_start_matches("content://")` 后**全仓门照绿**，而真机上每一次恢复都会失败。

#[test]
fn reapplying_a_content_uri_goes_through_the_gateway_and_really_reads() {
    let dir = TestDir::new("polaris-backup-apply-uri");
    let gateway = RecordingGateway::new(dir.path().join("saf-doc"));
    gateway.seed("{\"version\":\"1.1\",\"config\":{}}");

    // 喂的是**字符串**，而且是 `backup_import_pick` 真会回给前端的那一个（`display_of` 的输出）——
    // 这条同时钉住 `display_of` → 前端 → `FilePath::from_str` 的整条往返。
    let echoed = crate::commands::picked_file::display_of(&saf_file_path());
    assert_eq!(echoed, SAF_URI, "前提：pick 回给前端的就是这个字符串");

    assert_eq!(
        read_apply_source(
            &gateway,
            &echoed,
            &polaris_updater::sha256_hex(b"{\"version\":\"1.1\",\"config\":{}}")
        )
        .expect("content URI 必须读得出来"),
        parse_backup_content("{\"version\":\"1.1\",\"config\":{}}").unwrap()
    );
    assert_eq!(
        gateway.calls(),
        vec![SAF_URI.to_string()],
        "content URI 必须经插件网关二次打开 —— 剥 scheme / 当路径解析都会让恢复 100% 失败"
    );
}

#[test]
fn reopened_stream_binds_exact_preview_bytes_not_the_equivalent_json() {
    let preview = r#"{"version":"1.1","config":{}}"#;
    let digest = polaris_updater::sha256_hex(preview.as_bytes());
    assert_eq!(
        parse_reopened_backup(Ok(preview.as_bytes()), &digest),
        parse_backup_content(preview).map_err(|_| "invalidFormat"),
    );
    let equivalent = format!("{preview}\n");
    assert_eq!(
        parse_reopened_backup(Ok(equivalent.as_bytes()), &digest),
        Err("changedSincePreview"),
    );
}

#[test]
fn reopened_stream_preserves_open_read_format_and_size_failures_before_digest() {
    let denied = io::Error::new(io::ErrorKind::PermissionDenied, "synthetic provider denial");
    assert_eq!(
        parse_reopened_backup(Err::<io::Empty, _>(denied), "nonmatching"),
        Err("readFailed"),
    );
    struct BrokenReader;
    impl Read for BrokenReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("synthetic provider read failure"))
        }
    }
    assert_eq!(
        parse_reopened_backup(Ok(BrokenReader), "nonmatching"),
        Err("readFailed"),
    );
    assert_eq!(
        parse_reopened_backup(Ok(&b"not-json"[..]), "nonmatching"),
        Err("invalidFormat"),
    );
    assert_eq!(
        parse_reopened_backup(
            Ok(io::repeat(b' ').take(MAX_BACKUP_BYTES + 1)),
            "nonmatching"
        ),
        Err("fileTooLarge"),
    );
}

#[test]
fn reapplying_a_desktop_path_never_touches_the_gateway() {
    // 桌面负侧：`backup_import_pick` 在桌面回的是 `path.to_string_lossy()`，原样喂回来。
    let dir = TestDir::new("polaris-backup-apply-path");
    let src = dir.path().join("in.polaris-backup");
    std::fs::write(&src, "{\"version\":\"1.0\",\"config\":{}}").unwrap();
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));

    let echoed = crate::commands::picked_file::display_of(&desktop_target(&src));
    assert_eq!(echoed, src.to_string_lossy().as_ref());
    assert_eq!(
        read_apply_source(
            &gateway,
            &echoed,
            &polaris_updater::sha256_hex(b"{\"version\":\"1.0\",\"config\":{}}")
        )
        .expect("桌面路径必须读得出来"),
        parse_backup_content("{\"version\":\"1.0\",\"config\":{}}").unwrap()
    );
    assert!(
        gateway.calls().is_empty(),
        "桌面二次打开必须仍走 std::fs 原路，一次都不该碰插件网关"
    );
}

#[test]
fn reapplying_a_windows_drive_letter_is_a_path_not_a_url() {
    // `FilePath::from_str` 把**单字母 scheme** 留给 Windows 盘符
    //（见 picked_file::FilePath）。这是桌面侧唯一没被别处断言过的分流点：
    // 判错的话 Windows 上每一次恢复都会被送去插件网关。
    let dir = TestDir::new("polaris-backup-apply-windows");
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));

    // 本机读不到这个路径（这里不是要它成功），要的是**它一次都不许碰网关**。
    let outcome = read_apply_source(&gateway, "C:\\Users\\chen\\polaris.polaris-backup", "");

    assert!(
        outcome.is_err(),
        "本机不存在该路径 ⇒ 必须报错，而不是静默返回空串"
    );
    assert!(
        gateway.calls().is_empty(),
        "Windows 盘符必须落 Path 侧 —— 被当成 URL 送进网关，Windows 上恢复会全线失败"
    );
}

#[test]
fn a_reapply_read_failure_is_reported_and_not_swallowed() {
    // 正向对照：上面两条都是成功路径，这一条喂一个已知打不开的目标，证明这组判据分得清
    // 「读到了」与「读不到」——而不是对任何输入都点头。
    let dir = TestDir::new("polaris-backup-apply-negative");
    let gateway = RecordingGateway::new(dir.path().join("no-such-dir").join("doc"));

    assert!(read_apply_source(&gateway, SAF_URI, "").is_err());
    assert_eq!(
        gateway.calls(),
        vec![SAF_URI.to_string()],
        "失败也必须是「经网关试过了」，不是「压根没走到那一步」"
    );
}

#[tokio::test]
async fn android_backup_preserves_bindings_without_polling_active_network_inventory() {
    let names = import_interface_names_from(polaris_helper_proto::Platform::Android, async {
        panic!("active Network snapshot is not an interface inventory")
    })
    .await;
    assert!(names.is_none());
    let mut config = json!({"networkInterfaces": {"proxy": "rmnet0"}});
    let cleared = names.as_ref().map_or(0, |names| {
        sanitize_unavailable_interface_bindings(
            &mut config,
            names,
            &[BackupCategory::GeneralSettings],
        )
    });
    assert_eq!(cleared, 0);
    assert_eq!(config["networkInterfaces"]["proxy"], "rmnet0");
}

#[tokio::test]
async fn desktop_backup_inventory_keeps_empty_success_distinct_from_failure() {
    assert_eq!(
        import_interface_names_from(polaris_helper_proto::Platform::Linux, async { Ok(vec![]) })
            .await,
        Some(BTreeSet::new())
    );
    assert!(
        import_interface_names_from(polaris_helper_proto::Platform::Linux, async {
            Err("failed".into())
        })
        .await
        .is_none()
    );
    let names = import_interface_names_from(polaris_helper_proto::Platform::Linux, async {
        Ok(vec![crate::commands::system::NetworkInterfaceInfo {
            name: "eth0".into(),
            display_name: "Ethernet".into(),
            is_up: false,
            addresses: vec![],
        }])
    })
    .await
    .unwrap();
    assert_eq!(names, BTreeSet::from(["eth0".to_owned()]));
}

#[cfg(unix)]
#[test]
fn local_backup_replaces_existing_contents_with_private_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TestDir::new("polaris-backup-private-export-");
    let path = dir.path().join("backup.polaris-backup");
    std::fs::write(&path, "old backup").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let gateway = RecordingGateway::new(dir.path().join("unused-saf"));
    let target = FilePath::Path(path.clone());
    assert_eq!(
        finish_export(&gateway, Some(target), "new complete backup")["success"],
        true
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "new complete backup"
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[cfg(unix)]
#[test]
fn local_backup_rejects_symlink_without_changing_its_target() {
    let dir = TestDir::new("polaris-backup-symlink-export-");
    let path = dir.path().join("backup.polaris-backup");
    let existing = dir.path().join("existing");
    std::fs::write(&existing, "keep").unwrap();
    std::os::unix::fs::symlink(&existing, &path).unwrap();
    let gateway = RecordingGateway::new(dir.path().join("unused-saf"));
    assert_eq!(
        finish_export(&gateway, Some(FilePath::Path(path)), "replacement")["errorCode"],
        "writeFailed"
    );
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "keep");
}

#[test]
fn backup_stream_parser_preserves_formats_and_errors() {
    let dir = TestDir::new("polaris-backup-stream");
    let path = dir.path().join("backup");
    let gateway = RecordingGateway::new(path.clone());
    for raw in [
        r#"{"version":"1.2","platform":"linux","config":{"servers":[]}}"#,
        r#"{"servers":[{"id":"one"}]}"#,
        r#"{"unrelated":true}"#,
        "not json",
    ] {
        std::fs::write(&path, raw).unwrap();
        let expected = parse_backup_content(raw).map_err(|_| "invalidFormat");
        for target in [desktop_target(&path), saf_file_path()] {
            let digest = polaris_updater::sha256_hex(raw.as_bytes());
            assert_eq!(
                read_backup(&gateway, &target).map(|(parsed, actual)| {
                    assert_eq!(actual, digest);
                    parsed
                }),
                expected
            );
        }
    }
    std::fs::write(&path, [0xff]).unwrap();
    assert_eq!(
        read_backup(&gateway, &desktop_target(&path)).map(|(parsed, _)| parsed),
        Err("invalidFormat")
    );
}

#[test]
fn backup_export_uses_pretty_json_then_compact_json_at_the_limit() {
    let mut backup = json!({"servers": []});
    assert_eq!(encode_backup(&backup).unwrap(), "{\n  \"servers\": []\n}");

    let overhead = r#"{"servers":[""]}"#.len();
    backup["servers"] = Value::Array(vec![Value::String(
        "x".repeat(MAX_BACKUP_BYTES as usize - overhead),
    )]);
    let encoded = encode_backup(&backup).unwrap();
    assert_eq!(encoded.len(), MAX_BACKUP_BYTES as usize);
    assert_eq!(serde_json::from_str::<Value>(&encoded).unwrap(), backup);
    drop(encoded);

    backup["extra"] = Value::Bool(true);
    assert_eq!(encode_backup(&backup), Err("fileTooLarge"));
}

#[test]
fn backup_export_buffer_caps_growth_and_rejects_oversized_writes() {
    use std::io::Write as _;

    let limit = MAX_BACKUP_BYTES as usize;
    let mut output = BackupBuffer(Vec::new());
    let chunk = vec![b'x'; limit / 2 + 1];
    output.write_all(&chunk).unwrap();
    output.write_all(b"x").unwrap();
    assert!(output.0.capacity() <= limit);
    assert_eq!(
        output.write_all(&chunk).unwrap_err().kind(),
        io::ErrorKind::FileTooLarge
    );
    assert_eq!(output.0.len(), chunk.len() + 1);
}

#[test]
fn backup_import_rejects_one_byte_over_the_limit_for_path_and_saf() {
    use std::io::Write as _;

    let dir = TestDir::new("polaris-backup-bound");
    let path = dir.path().join("backup");
    let gateway = RecordingGateway::new(path.clone());
    let mut file = std::fs::File::create(&path).unwrap();
    let document = br#"{"servers":[]}"#;
    file.write_all(document).unwrap();
    std::io::copy(
        &mut std::io::repeat(b' ').take(MAX_BACKUP_BYTES - document.len() as u64),
        &mut file,
    )
    .unwrap();
    assert!(read_backup(&gateway, &desktop_target(&path)).is_ok());
    file.write_all(b" ").unwrap();
    assert_eq!(
        read_import_source(&gateway, Some(saf_file_path())),
        ImportSource::Failed("fileTooLarge")
    );
    assert_eq!(
        read_apply_source(&gateway, path.to_str().unwrap(), "").unwrap_err(),
        "fileTooLarge"
    );
}
