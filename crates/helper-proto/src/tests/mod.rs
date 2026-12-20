use super::*;

// Shared framing remains unchanged by target-specific mandatory behavior fixes.
// Native advertisement and platform requirements are tested independently below.
#[test]
fn platform_carries_frame_shape_independently_of_behavior_generation() {
    let req = Request::Ping;
    let mac = String::from_utf8(codec::encode(Platform::Mac, "TOK", &req)).unwrap();
    let linux = String::from_utf8(codec::encode(Platform::Linux, "", &req)).unwrap();
    assert_eq!(mac, "TOK\nping\n", "mac 带 token 行");
    assert_eq!(linux, "ping\n", "linux 走 SO_PEERCRED，无 token 行");
    assert_ne!(mac, linux, "平台差异体现在帧结构上");
}

/// 受保护核目录的文件名白名单：每个平台只有核与配套库两个**精确名**。字面量写死在这里：
/// 它们同时是打包脚本落位的文件名、安装脚本播种的文件名。
#[test]
fn core_payload_names_are_exact_per_platform() {
    use core_payload::{core_filename, is_sidecar_name, name_allowed, sidecar_filename};

    assert_eq!(core_filename(Platform::Linux), "sing-box");
    assert_eq!(core_filename(Platform::Mac), "sing-box");
    assert_eq!(core_filename(Platform::Win), "sing-box.exe");
    assert_eq!(sidecar_filename(Platform::Linux), Some("libcronet.so"));
    assert_eq!(sidecar_filename(Platform::Win), Some("libcronet.dll"));
    assert_eq!(sidecar_filename(Platform::Mac), None);
    for platform in [Platform::Android, Platform::Ios, Platform::Other] {
        assert_eq!(sidecar_filename(platform), None, "{platform:?}");
    }

    for platform in Platform::ALL.iter().copied() {
        assert!(name_allowed(core_filename(platform), platform));
        if let Some(sidecar) = sidecar_filename(platform) {
            assert!(name_allowed(sidecar, platform));
            assert!(is_sidecar_name(sidecar, platform));
        }
        // 核文件名不是配套库名。
        assert!(!is_sidecar_name(core_filename(platform), platform));

        for bad in [
            "",
            ".",
            "..",
            "libcronet",
            "libcronet.",
            "libcronet.so.",
            "libcronet.dll.",
            "libcronet.so.119",
            "libcronet.dylib",
            ".libcronet.so",
            ".sing-box",
            "sing-box.",
            "sing-box.exe.",
            "sing-box.bak",
            "sing-box.new",
            "LIBCRONET.so",
            "libcronet..so",
            "libcronet.so/..",
            "libcronet.a/b",
            r"libcronet.a\b",
            "../libcronet.so",
            "libcronet.dll:stream",
            "libcronet.so copy",
            "libcronet.so\n",
            "libcronet.s\u{f6}",
            ".core-seed.json",
        ] {
            assert!(!name_allowed(bad, platform), "{bad:?} on {platform:?}");
            assert!(!is_sidecar_name(bad, platform), "{bad:?} on {platform:?}");
        }
    }

    // 别的平台的名字在本平台就是白名单外的名字。
    assert!(!name_allowed("sing-box.exe", Platform::Linux));
    assert!(!name_allowed("sing-box", Platform::Win));
    assert!(!name_allowed("libcronet.dll", Platform::Linux));
    assert!(!name_allowed("libcronet.so", Platform::Win));
    assert!(!name_allowed("libcronet.so", Platform::Mac));
}

#[test]
fn build_identity_is_a_single_safe_wire_token() {
    assert!(build_identity::is_wire_safe(build_identity::current()));
    assert!(!build_identity::is_wire_safe(""));
    assert!(!build_identity::is_wire_safe("sha with spaces"));
    assert!(!build_identity::is_wire_safe("sha\nsecond-line"));
}

#[test]
fn platform_token_line_semantics() {
    // mac/win 带 token 行；linux 经 SO_PEERCRED 不带（helper-linux/helper.go:333-343）
    assert!(Platform::Mac.has_token_line());
    assert!(Platform::Win.has_token_line());
    assert!(!Platform::Linux.has_token_line());
    // Other 视同 Linux：未知平台无 helper 实现，保守不带 token 行。
    assert!(!Platform::Other.has_token_line());
    // Android 同理：无 helper、无 daemon 可鉴权。
    assert!(!Platform::Android.has_token_line());

    // **全变体穷举**（不是「列几个我想到的」）：ALL 是唯一取材面，新增变体自动进这条断言。
    let with_token: Vec<Platform> = Platform::ALL
        .iter()
        .copied()
        .filter(|p| p.has_token_line())
        .collect();
    assert_eq!(
        with_token,
        vec![Platform::Mac, Platform::Win],
        "带 token 行的平台集合变了。这不是风格问题：多一个平台 = 向一个**未鉴权对端**发送\
         凭据行；少一个 = 该平台的 helper 收不到 token 直接拒。改这里必须有 helper 侧的对应改动。"
    );
}

/// [`Platform::ALL`] 必须真的覆盖每一个变体。
///
/// 强制力来自下面这个**穷举 match**：新增变体时它编译不过，作者被迫回来加一行；而那一行
/// 又要求对应变体出现在 `ALL` 里，否则断言红。`ALL` 是本仓所有「全变体」判据的取材面，
/// 它漏一个变体，那个变体就不受任何全变体判据管辖。
#[test]
fn platform_all_covers_every_variant() {
    for probe in [
        Platform::Mac,
        Platform::Win,
        Platform::Linux,
        Platform::Android,
        Platform::Ios,
        Platform::Other,
    ] {
        // 穷举 match：新增变体 ⇒ 此处 E0004 ⇒ 必须回来补。
        let named = match probe {
            Platform::Mac => "Mac",
            Platform::Win => "Win",
            Platform::Linux => "Linux",
            Platform::Android => "Android",
            Platform::Ios => "Ios",
            Platform::Other => "Other",
        };
        assert!(
            Platform::ALL.contains(&probe),
            "{named} 不在 Platform::ALL 里 —— 补上，否则它逃出所有全变体判据"
        );
    }
    assert_eq!(
        Platform::ALL.len(),
        6,
        "ALL 长度变了：新增变体请同步本断言与上面的穷举 match（两处都改才算真的加进来了）"
    );
}

#[test]
fn platform_current_matches_compile_target() {
    // current() 由编译 target 决定；CI 本机 Linux → Linux。
    let cur = Platform::current();
    if cfg!(target_os = "macos") {
        assert_eq!(cur, Platform::Mac);
    } else if cfg!(target_os = "windows") {
        assert_eq!(cur, Platform::Win);
    } else if cfg!(target_os = "android") {
        // Android 的 `target_os` 是 "android" 而非 "linux"，故必须排在 linux 之前判。
        // 这条腿在本机（Linux）跑不到，靠 `--target aarch64-linux-android` 的交叉门覆盖编译面。
        assert_eq!(cur, Platform::Android);
    } else if cfg!(target_os = "ios") {
        // iOS 的 `target_os` 是 "ios" 而非 "macos"，与上面 macos 那支互斥。
        // iOS 交叉 Clippy 检查编译，本断言需要 iOS 测试运行时执行。
        assert_eq!(cur, Platform::Ios);
    } else if cfg!(target_os = "linux") {
        assert_eq!(cur, Platform::Linux);
    } else {
        assert_eq!(cur, Platform::Other);
    }
}

#[test]
fn platform_parse_maps_known_strings() {
    // 对齐 上游 `process.platform` 口径 + 兼容各处历史传参写法。
    assert_eq!(Platform::parse("darwin"), Platform::Mac);
    assert_eq!(Platform::parse("macos"), Platform::Mac);
    assert_eq!(Platform::parse("win32"), Platform::Win);
    assert_eq!(Platform::parse("windows"), Platform::Win);
    assert_eq!(Platform::parse("linux"), Platform::Linux);
    // "android" = `std::env::consts::OS` 在 Android 上的原值，config-engine 直传给本函数。
    // 它此前落进 `Other`，靠「log builder 视 Other 同 Linux」顺带得到正确的日志落盘行为；
    // 给 Android 具名后必须由本条覆盖，否则那条腿断掉（回归而非旧缺陷）。
    assert_eq!(Platform::parse("android"), Platform::Android);
    // "ios" = `std::env::consts::OS` 在 iOS 上的原值（Node 的 `process.platform` 同名，
    // 不像 darwin/win32 那样有第二套写法）。它此前落进 `Other`：那条腿在**字符串轴**上顺带
    // 给对了一部分答案（未知平台 = 桌面口径），也顺带给错了另一部分（见本批 inbounds 的
    // mixed 入站与回环排除两格）。具名之后两部分都必须逐处显式答，本条只钉桥本身。
    assert_eq!(Platform::parse("ios"), Platform::Ios);
    // 未知串 → Other（非 std FromStr，不报错）。
    assert_eq!(Platform::parse("freebsd"), Platform::Other);
    assert_eq!(Platform::parse(""), Platform::Other);
}

/// 端到端往返：Request → encode → Response::parse 应覆盖典型路径。
/// 这是「core 发、helper 收」的 wire 兼容性最关键的契约 —— 锁住编码/解码对称。
#[test]
fn end_to_end_wire_roundtrip_ping() {
    let req = Request::Ping;
    let bytes = codec::encode(Platform::Mac, "TOK", &req);
    let wire = String::from_utf8(bytes).unwrap();
    // 模拟 helper 回复 ping
    let resp = Response::parse("OK pong uid=0 v9");
    assert!(matches!(resp, Response::Ok(ResponseKind::Pong(_))));
    // wire 形态断言
    assert_eq!(wire, "TOK\nping\n");
}

/// start 完整往返：args 顺序 + fwd 字符串化 + ppid 可选行。
#[test]
fn end_to_end_start_roundtrip() {
    let req = Request::Start(StartParams {
        cfg: "/tmp/c.json".into(),
        log: "".into(),
        fwd: true,
        parent_pid: Some(999),
    });
    // mac 帧
    let mac_bytes = codec::encode(Platform::Mac, "T", &req);
    assert_eq!(
        String::from_utf8(mac_bytes).unwrap(),
        "T\nstart\n/tmp/c.json\n\n1\n999\n"
    );
    // linux 帧（无 token 行，但 LinuxStart 多 singbox 行）
    let lreq = Request::LinuxStart(LinuxStartParams {
        singbox_path: "/core/sing-box".into(),
        common: StartParams {
            cfg: "/tmp/c.json".into(),
            log: "".into(),
            fwd: false,
            parent_pid: None,
        },
    });
    let linux_bytes = codec::encode(Platform::Linux, "", &lreq);
    assert_eq!(
        String::from_utf8(linux_bytes).unwrap(),
        "start-reap-safe\n/core/sing-box\n/tmp/c.json\n\n0\n"
    );
}

#[test]
fn native_advertisement_matches_target_behavior_generation() {
    assert_eq!(
        proto_version::CURRENT,
        proto_version::for_platform(Platform::current())
    );
}

/// The ledger records each desktop platform's Helper generation next to the code constant.
#[test]
fn helper_behavior_ledger_records_each_platform_generation() {
    let ledger: serde_json::Value =
        serde_json::from_str(include_str!("../../helper-behavior-ledger.json")).unwrap();
    for (name, platform) in [
        ("linux", Platform::Linux),
        ("macos", Platform::Mac),
        ("windows", Platform::Win),
    ] {
        assert_eq!(
            ledger[name]["generation"],
            proto_version::for_platform(platform),
            "{name}"
        );
    }
}

#[test]
fn user_endpoint_convention_covers_every_platform() {
    use std::path::Path;
    let linux = Path::new("/run/polaris/helper.sock");
    assert_eq!(
        user_endpoint::path(linux, 1000),
        Path::new("/run/polaris/users/1000/helper.sock")
    );
    let mac = Path::new("/Library/Application Support/Polaris/helper.sock");
    assert_eq!(
        user_endpoint::path(mac, 501),
        Path::new("/Library/Application Support/Polaris/users/501/helper.sock")
    );
    assert_eq!(
        user_endpoint::path(linux, 0),
        Path::new("/run/polaris/users/0/helper.sock")
    );
    let sid = "S-1-5-21-1-2-3-1001";
    let nonce = "0123456789abcdef0123456789abcdef";
    let name = user_endpoint::windows_pipe_name(sid, nonce);
    assert_eq!(
        name,
        r"\\.\pipe\polaris-helper-S-1-5-21-1-2-3-1001-0123456789abcdef0123456789abcdef"
    );
    assert!(user_endpoint::is_windows_pipe_name(&name, sid));
    // Another owner's name, a missing or short nonce, or anything outside the local pipe
    // namespace is not this owner's pipe.
    assert!(!user_endpoint::is_windows_pipe_name(
        &name,
        "S-1-5-21-1-2-3-100"
    ));
    assert!(!user_endpoint::is_windows_pipe_name(
        &name,
        user_endpoint::WINDOWS_ADMIN
    ));
    for bad in [
        format!(r"{}-{sid}", windows_helper::PIPE_NAME),
        user_endpoint::windows_pipe_name(sid, &nonce[1..]),
        user_endpoint::windows_pipe_name(sid, &nonce.to_uppercase()),
        name.replace(r"\\.\", r"\\host\"),
    ] {
        assert!(!user_endpoint::is_windows_pipe_name(&bad, sid), "{bad}");
    }
    assert_eq!(
        user_endpoint::windows_name_file(Path::new(windows_helper::DEFAULT_SUPPORT_DIR), sid),
        Path::new(windows_helper::DEFAULT_SUPPORT_DIR)
            .join("pipes")
            .join(sid)
    );
    assert_eq!(
        user_endpoint::windows_sddl("S-1-5-21-1-2-3-1001"),
        windows_helper::PIPE_SDDL.replace(";;;IU)", ";;;S-1-5-21-1-2-3-1001)")
    );
    assert_eq!(
        user_endpoint::windows_sddl(user_endpoint::WINDOWS_ADMIN),
        windows_helper::PIPE_SDDL.replace(";;;IU)", ";;;BA)")
    );
    let refusal = Error::parse("ERR auth shared-endpoint").unwrap();
    assert!(user_endpoint::is_shared_refusal(&refusal));
    assert!(!user_endpoint::is_shared_refusal(&Error::new(
        ErrorCode::Auth
    )));
}
