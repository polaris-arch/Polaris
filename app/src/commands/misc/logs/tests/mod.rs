use super::*;
use serde_json::json;

fn temp_log_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "polaris-misc-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

#[test]
fn core_log_tail_keeps_legacy_startup_and_managed_sources_bounded() {
    let dir = temp_log_dir("core-tail");
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(dir.join(LEGACY_SINGBOX_LOG), b"legacy-line\n").unwrap();
    std::fs::write(dir.join(STARTUP_SINGBOX_LOG), b"fatal-line\n").unwrap();
    std::fs::write(dir.join("logs").join(MANAGED_SINGBOX_LOG), b"live-line\n").unwrap();

    let tail = read_core_log_tail(&dir, 192, DiagnosticLanguage::SimplifiedChinese);
    assert!(tail.contains("legacy-line"));
    assert!(tail.contains("fatal-line"));
    assert!(tail.contains("live-line"));
    assert!(tail.len() <= 192, "三路兼容不得让导出重新变成无界");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn live_core_tail_keeps_the_lead_up_to_a_failure_in_the_existing_budget() {
    let dir = temp_log_dir("core-tail-live");
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    let managed = dir.join("logs").join(MANAGED_SINGBOX_LOG);
    let before = "route match\n".repeat(12);
    let after = "new connection\n".repeat(20);
    std::fs::write(
        polaris_log_budget::rotated_path(&managed),
        format!("{before}TLS handshake failed\nAuthorization: Bearer LOCAL_FIXTURE\n"),
    )
    .unwrap();
    std::fs::write(&managed, after).unwrap();
    let tail = read_core_log_tail(&dir, 512, DiagnosticLanguage::English);
    assert!(tail.len() <= 512 && tail.contains("TLS handshake failed"));
    assert!(has_connection_errors(&tail));
    assert!(!tail.contains("LOCAL_FIXTURE"));
    assert!(!has_connection_errors(
        "DNS configuration loaded\nTLS handshake completed"
    ));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn exported_tail_redacts_helper_and_legacy_native_vpn_credentials() {
    let dir = temp_log_dir("core-tail-redaction");
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(
        dir.join(STARTUP_SINGBOX_LOG),
        b"Authorization: Bearer STARTUP_TOKEN\nprivate_key=WG_PRIVATE\n",
    )
    .unwrap();
    std::fs::write(
        dir.join(LEGACY_SINGBOX_LOG),
        b"open URL https://vpn.example/sso/PATH_TOKEN?code=QUERY_TOKEN\n",
    )
    .unwrap();

    let tail = read_core_log_tail(&dir, 2_048, DiagnosticLanguage::SimplifiedChinese);
    for secret in ["STARTUP_TOKEN", "WG_PRIVATE", "PATH_TOKEN", "QUERY_TOKEN"] {
        assert!(!tail.contains(secret), "导出日志泄漏 {secret}: {tail}");
    }
    assert!(tail.contains("<redacted>"));
    assert!(tail.contains("https://vpn.example/<redacted>"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_archive_commits_destination_before_removing_source() {
    let dir = temp_log_dir("archive");
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join(LEGACY_SINGBOX_LOG);
    let destination = dir.join("archive").join("saved.log");
    std::fs::write(&source, b"historical evidence").unwrap();

    assert_eq!(archive_legacy_log(&source, &destination).unwrap(), 19);
    assert!(!source.exists());
    assert_eq!(std::fs::read(&destination).unwrap(), b"historical evidence");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_archive_keeps_both_files_when_authority_expires_before_commit() {
    let dir = temp_log_dir("archive-revoked");
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join(LEGACY_SINGBOX_LOG);
    let destination = dir.join("saved.log");
    std::fs::write(&source, b"historical evidence").unwrap();
    std::fs::write(&destination, b"existing archive").unwrap();

    assert!(archive_legacy_log_if(&source, &destination, || false).is_err());
    assert_eq!(std::fs::read(&source).unwrap(), b"historical evidence");
    assert_eq!(std::fs::read(&destination).unwrap(), b"existing archive");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_archive_replaces_an_approved_existing_target() {
    let dir = temp_log_dir("archive-replace");
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join(LEGACY_SINGBOX_LOG);
    let destination = dir.join("saved.log");
    std::fs::write(&source, b"new evidence").unwrap();
    std::fs::write(&destination, b"old archive").unwrap();

    assert_eq!(archive_legacy_log(&source, &destination).unwrap(), 12);
    assert!(!source.exists());
    assert_eq!(std::fs::read(&destination).unwrap(), b"new evidence");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_archive_refuses_in_place_destination() {
    let dir = temp_log_dir("archive-same");
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join(LEGACY_SINGBOX_LOG);
    std::fs::write(&source, b"keep me").unwrap();
    assert!(archive_legacy_log(&source, &source).is_err());
    assert_eq!(std::fs::read(&source).unwrap(), b"keep me");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_archive_refuses_a_path_alias_to_the_source() {
    let dir = temp_log_dir("archive-alias");
    std::fs::create_dir_all(dir.join("alias")).unwrap();
    let source = dir.join(LEGACY_SINGBOX_LOG);
    let destination = dir.join("alias").join("..").join(LEGACY_SINGBOX_LOG);
    std::fs::write(&source, b"keep me too").unwrap();
    assert!(archive_legacy_log(&source, &destination).is_err());
    assert_eq!(std::fs::read(&source).unwrap(), b"keep me too");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn legacy_delete_is_explicit_regular_file_only_and_idempotent() {
    let dir = temp_log_dir("delete");
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join(LEGACY_SINGBOX_LOG);
    std::fs::write(&source, b"obsolete evidence").unwrap();

    assert_eq!(delete_legacy_log(&source).unwrap(), Some(17));
    assert!(!source.exists());
    assert_eq!(delete_legacy_log(&source).unwrap(), None);

    std::fs::create_dir(&source).unwrap();
    assert!(delete_legacy_log(&source).is_err());
    assert!(source.is_dir(), "非普通文件不得被删除");
    let _ = std::fs::remove_dir_all(dir);
}

// ══════════════════════════════════════════════════════════════════════════
// 核在跑的真实日志级别：级别名投影
// ══════════════════════════════════════════════════════════════════════════

/// **必须是小写**，不只是「好看」：渲染端拿这个串直接与 `config.logLevel`（恒小写）比对来判
/// 「核在跑的级别是否与我写下的值分叉」。返回 `WARN` 的话每一次比对都不相等 ⇒ 徽标恒亮分叉告警，
/// 一个天天喊狼来了的自证等于没有自证。
///
/// **变异锁**：去掉 `to_ascii_lowercase()` → 转红。
#[test]
fn runtime_level_name_is_lowercase_matching_config_log_level() {
    use polaris_singbox_grpc::daemon::LogLevel;
    assert_eq!(runtime_level_name(LogLevel::Warn), "warn");
    assert_eq!(runtime_level_name(LogLevel::Info), "info");
    assert_eq!(runtime_level_name(LogLevel::Debug), "debug");
    // sing-box 独有的两档（本仓生成侧永不写入，但读侧必须能原样说出来）。
    assert_eq!(runtime_level_name(LogLevel::Panic), "panic");
    assert_eq!(runtime_level_name(LogLevel::Trace), "trace");
}

// ══════════════════════════════════════════════════════════════════════════
// R2 出口无效直判终态的**载荷折叠**（`fold_proxy_blocked`，1:1 上游
// `IpInfoService.markProxyBlocked` :187-197）。纯逻辑、不碰任何进程级 static ⇒ 可并行跑，
// 不受 `stale_probe_leg_must_not_overwrite_newer_leg` 那条「唯一碰 static 的测试」约束。
// ══════════════════════════════════════════════════════════════════════════

// Drive the native export transaction through each destination shape.
use crate::commands::picked_file::tests::{
    desktop_target, file_url_of, saf_file_path, RecordingGateway, SAF_URI,
};
use crate::test_support::TestDir;

#[test]
fn exporting_to_a_content_uri_is_not_reported_as_cancelled_and_really_writes() {
    let dir = TestDir::new("polaris-logs-export-uri");
    let gateway = RecordingGateway::new(dir.path().join("saf-doc"));

    let payload = write_activity_export(&gateway, Some(saf_file_path()), "# Polaris 日志导出\n");

    // ① 不落 cancelled —— W-18 之前 content URI 恰恰会落在这里。
    assert_eq!(payload.unwrap().as_deref(), Some(SAF_URI));
    // ③ 字节真的写出去了 ——「什么都没发生」同样不会落 cancelled，只有这一条抓得住它。
    assert_eq!(gateway.contents().as_deref(), Some("# Polaris 日志导出\n"));
    assert_eq!(gateway.calls(), vec![SAF_URI.to_string()]);
}

#[test]
fn exporting_to_a_content_uri_overwrites_a_longer_existing_document() {
    // 上一条只在空文件上写一次 ⇒ `overwrite_opts()` 的 `truncate` 删掉它照样绿（实测过）。
    // 而 `truncate` 是 Android 上唯一决定 `android_mode()` 出 "wt" 而不是 "w" 的那一位：
    // 允许「替换现有文件」的 provider 交回更长的旧文档时，报告会带着旧尾巴落盘、导出仍报成功。
    let dir = TestDir::new("polaris-logs-export-truncate");
    let gateway = RecordingGateway::new(dir.path().join("saf-doc"));
    gateway.seed("# 上一次导出的报告，比这次长得多，长得多，长得多\n");

    let payload = write_activity_export(&gateway, Some(saf_file_path()), "# 新报告\n");

    assert!(payload.unwrap().is_some());
    assert_eq!(
        gateway.contents().as_deref(),
        Some("# 新报告\n"),
        "必须逐字相等 —— 带着旧尾巴同样能让 contains / success 通过"
    );
}

#[test]
fn exporting_to_a_file_url_goes_through_the_gateway_and_echoes_the_url() {
    // iOS 形态（`saveFileDialog` 的 `.exportToService` 回的就是它）。射程：iOS 真机未验，
    // 见 `picked_file::tests` 头注射程自曝 4。
    let dir = TestDir::new("polaris-logs-export-file-url");
    let gateway = RecordingGateway::new(dir.path().join("ios-doc"));
    let target = file_url_of(&dir.path().join("polaris-diagnostic.md"));

    let payload = write_activity_export(&gateway, Some(target.clone()), "ios-report");

    assert_eq!(
        payload.unwrap().as_deref(),
        Some(target.to_string().as_str())
    );
    assert_eq!(gateway.contents().as_deref(), Some("ios-report"));
    assert_eq!(gateway.calls(), vec![target.to_string()]);
}

#[test]
fn exporting_to_a_local_path_still_goes_through_std_fs() {
    // 桌面负侧：只喂**裸路径** —— 桌面的对话框只产得出这一种（见 `file_url_of` 的文档）。
    let dir = TestDir::new("polaris-logs-export-path");
    let out = dir.path().join("polaris-diagnostic.md");
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));

    let payload = write_activity_export(&gateway, Some(desktop_target(&out)), "desktop-report");
    assert_eq!(
        payload.unwrap().as_deref(),
        Some(out.to_string_lossy().as_ref())
    );
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "desktop-report");
    assert!(
        gateway.calls().is_empty(),
        "桌面导出必须仍走 std::fs 原路，一次都不该碰插件网关"
    );
}

#[test]
fn only_a_real_cancel_is_reported_as_cancelled_and_failures_say_why() {
    // 正向对照：上面两条全是成功路径。这一条证明判据分得清取消、失败与成功三态。
    let dir = TestDir::new("polaris-logs-export-negative");
    let gateway = RecordingGateway::new(dir.path().join("no-such-dir").join("doc"));

    let cancelled = write_activity_export(&gateway, None, "body");
    assert_eq!(cancelled.unwrap(), None);

    let failed = write_activity_export(&gateway, Some(saf_file_path()), "body");
    assert!(!failed.unwrap_err().is_empty());
}

#[test]
fn archiving_the_legacy_log_refuses_a_content_uri_instead_of_pretending_to_be_cancelled() {
    // `logs_archive_legacy` 的落盘是同目录临时文件 + rename 事务，content URI 上表达不出来。
    // 处置是**显式报错**：这里钉住那条分派判据本身 —— URI 目标不得被 `classify` 判成路径，
    // 否则命令会带着一个不存在的路径往下走 `archive_legacy_log`。
    assert!(
        matches!(classify(&saf_file_path()), PickedTarget::Uri(_)),
        "content URI 必须落进 URI 侧 ⇒ 命令那一支返回显式错误，而不是 cancelled"
    );
    let dir = TestDir::new("polaris-logs-archive-path");
    let dest = dir.path().join("legacy.log");
    assert_eq!(
        classify(&desktop_target(&dest)),
        PickedTarget::Path(dest),
        "桌面归档腿必须仍拿到本机路径（rename 事务的前提）"
    );
    // `file:` URL 在本批之后落 URI 侧 ⇒ 归档腿对它同样是**显式报错**。桌面产不出这种形态，
    // 故这不是桌面回归；如实登记：iOS 上归档旧日志今天**不支持**，只是不假装成取消。
    assert!(matches!(
        classify(&file_url_of(&dir.path().join("ios.log"))),
        PickedTarget::Uri(_)
    ));
}

#[test]
fn diagnostic_export_gateway_receives_redacted_vpn_config_and_unicode_identities() {
    let dir = TestDir::new("polaris-diagnostic-vpn-redaction");
    let gateway = RecordingGateway::new(dir.path().join("diagnostic-doc"));
    let source = polaris_stats_engine::DiagnosticReportSource {
        user_config: json!({"servers": [{
            "address": "vpn.example", "name": "İstanbul VPN",
            "openvpnClientSettings": {"tls": {
                "client_key": ["-----BEGIN PRIVATE KEY-----", "EXPORT_PRIVATE_BODY", "-----END PRIVATE KEY-----"],
                "certificate": ["PUBLIC_EXPORT_CA"],
                "control_wrap": {"type":"tls_auth", "key":["EXPORT_WRAP_BODY"]}
            }}
        }]}),
        singbox_config: json!({"endpoints": [{
            "type": "openvpn-client", "server": "vpn.example", "static_key": ["EXPORT_STATIC_BODY"]
        }]}),
        app_log_tail: with_export_memory("İİ dial VPN.EXAMPLE through İSTANBUL VPN K".into()),
        ..Default::default()
    };
    let markdown = polaris_stats_engine::assemble_diagnostic_report(&source);
    let payload = write_activity_export(&gateway, Some(saf_file_path()), &markdown);
    assert!(payload.unwrap().is_some());
    let exported = gateway.contents().expect("diagnostic bytes written");
    assert!(exported.contains("app_memory scope=process"));
    assert!(exported.contains("event=export"));
    for private in [
        "EXPORT_PRIVATE_BODY",
        "EXPORT_WRAP_BODY",
        "EXPORT_STATIC_BODY",
        "vpn.example",
        "VPN.EXAMPLE",
        "İstanbul VPN",
        "İSTANBUL VPN",
    ] {
        assert!(
            !exported.contains(private),
            "exported diagnostic leaks {private}"
        );
    }
    assert!(exported.contains("PUBLIC_EXPORT_CA"));
    assert!(exported.contains("<domain-1>"));
    assert!(exported.contains("<node-1>"));
}

#[test]
fn report_language_uses_only_three_diagnostic_locales() {
    use crate::i18n::Lang;
    assert_eq!(report_language(Lang::ZhCN).language_tag(), "zh-Hans");
    assert_eq!(report_language(Lang::ZhTW).language_tag(), "zh-Hant");
    for lang in [Lang::EnUS, Lang::Ru, Lang::Fa] {
        assert_eq!(report_language(lang).empty(), "(empty)");
        assert_eq!(report_language(lang).language_tag(), "en-US");
    }
    assert_eq!(
        report_language(Lang::ZhCN).pick("简体", "繁體", "English"),
        "简体"
    );
    assert_eq!(
        report_language(Lang::ZhTW).pick("简体", "繁體", "English"),
        "繁體"
    );
}
