#[path = "src/runtime/dashboard_assets/build_gate.rs"]
mod dashboard_build_gate;
#[path = "../crates/core-supervisor/build/selected_core.rs"]
mod selected_core;
use std::path::Path;

/// 随包 `resources/data/` 必须携带的 `.srs` 数量 = `builtin_geo_rulesets()` 的条目数。
///
/// **这里是副本，不是真值**：build script 不引 config-engine（避免为一次打包断言给 host 侧多挂一条
/// 依赖边），故数量在此硬编码。漂移由 `runtime/geo_seed.rs` 的
/// `build_rs_expected_count_matches_builtin_table` 守着——它读本文件、正则出这个常量、与
/// `builtin_geo_rulesets().len()` 对账，不一致即 gate 转红。**改表必改这里，否则测试先炸。**
const EXPECTED_SRS_COUNT: usize = 28;

fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ARCH");
    let target = std::env::var("CARGO_CFG_TARGET_OS").expect("target OS");
    println!("cargo:rustc-check-cfg=cfg(desktop)");
    println!("cargo:rustc-check-cfg=cfg(mobile)");
    match target.as_str() {
        "android" | "ios" => println!("cargo:rustc-cfg=mobile"),
        _ => println!("cargo:rustc-cfg=desktop"),
    }
    if target == "android" {
        // Do not rely on the NDK r30 linker default page size. Keep every PT_LOAD segment
        // compatible with 16 KB devices, for both debug and release builds.
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,max-page-size=16384");
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,common-page-size=16384");
        // Android packed relocations work on API 23+. RELR requires API 28.
        println!("cargo:rustc-link-arg-cdylib=-Wl,--pack-dyn-relocs=android");
    }
    // rustls draws TLS keys and nonces from getrandom; a
    // `--cfg getrandom_backend=...` in RUSTFLAGS would silently move them off the OS CSPRNG.
    assert!(
        std::env::var_os("CARGO_CFG_GETRANDOM_BACKEND").is_none(),
        "getrandom_backend must stay unset: random numbers have to come from the operating system"
    );
    let package = export_product_name();
    selected_core::emit();
    assert_bundled_geo_data();
    assert_bundled_dashboard();
    embed_windows_manifest_for_msvc();
    if is_windows_msvc()
        && std::env::var_os("CARGO_FEATURE_NATIVE_PRODUCTION_VERIFICATION").is_some()
    {
        // The debug verifier polls the full lifecycle future on its main thread.
        println!("cargo:rustc-link-arg-bin=native-admission-verifier=/STACK:8388608");
    }
    if target == "windows" {
        embed_windows_resources(&package);
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            stage_windows_resources(&package);
        }
    }
}

// Version fields come from the same Cargo package as the executable. The
// common-controls manifest is linked separately, including in test binaries.
fn embed_windows_resources(package: &serde_json::Value) {
    use std::fmt::Write as _;

    fn rc_string(value: &str) -> String {
        value
            .replace('\\', "\\\\")
            .replace('"', "\"\"")
            .replace('\n', "\\n")
            .replace('\t', "\\t")
            .replace('\r', "\\r")
    }

    let bundle = &package["bundle"];
    let name = package["productName"].as_str().unwrap();
    let icon = bundle["icon"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .find(|path| path.ends_with(".ico"))
        .expect("Windows bundle icon");
    // The resource compiler may run from OUT_DIR when cross-compiling.
    let icon = Path::new(env!("CARGO_MANIFEST_DIR")).join(icon);
    let icon = icon.to_str().expect("UTF-8 Windows icon path");
    println!("cargo:rerun-if-changed={icon}");
    // Fixed PE versions have four numeric components. Explorer's string
    // values retain the full Cargo version, including a prerelease suffix.
    let version = concat!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        ", ",
        env!("CARGO_PKG_VERSION_MINOR"),
        ", ",
        env!("CARGO_PKG_VERSION_PATCH"),
        ", 0"
    );
    let mut rc = format!(
        r#"#pragma code_page(65001)
1 VERSIONINFO
FILEVERSION {version}
PRODUCTVERSION {version}
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
FILEFLAGSMASK 0x3f
FILEFLAGS 0x0
{{
    BLOCK "StringFileInfo"
    {{
        BLOCK "000004b0"
        {{
"#
    );
    for (key, value) in [
        ("CompanyName", bundle["publisher"].as_str().unwrap()),
        ("FileDescription", name),
        ("FileVersion", env!("CARGO_PKG_VERSION")),
        ("LegalCopyright", bundle["copyright"].as_str().unwrap()),
        ("ProductName", name),
        ("ProductVersion", env!("CARGO_PKG_VERSION")),
    ] {
        if !value.is_empty() {
            writeln!(rc, "            VALUE \"{key}\", \"{}\"", rc_string(value)).unwrap();
        }
    }
    write!(
        rc,
        r#"        }}
    }}
    BLOCK "VarFileInfo"
    {{
        VALUE "Translation", 0x0, 0x04b0
    }}
}}
32512 ICON "{}"
"#,
        rc_string(icon)
    )
    .unwrap();

    let path =
        Path::new(&std::env::var_os("OUT_DIR").expect("Cargo output dir")).join("resource.rc");
    std::fs::write(&path, rc).expect("write Windows version and icon resources");
    embed_resource::compile_for_everything(path, embed_resource::NONE)
        .manifest_required()
        .expect("compile Windows version and icon resources");
}

// The Windows inventory checks the release tree independently of the NSIS
// installer. Use the bundler's resource list and its parent-directory mapping.
fn stage_windows_resources(package: &serde_json::Value) {
    fn copy(source: &Path, destination: &Path) -> std::io::Result<()> {
        if source.is_dir() {
            std::fs::create_dir_all(destination)?;
            for entry in std::fs::read_dir(source)? {
                let entry = entry?;
                copy(&entry.path(), &destination.join(entry.file_name()))?;
            }
        } else {
            std::fs::create_dir_all(destination.parent().unwrap())?;
            std::fs::copy(source, destination)?;
        }
        Ok(())
    }

    let out = std::env::var_os("OUT_DIR").unwrap();
    // Cargo can put the package name and hash in separate directories below build/.
    let release = Path::new(&out)
        .ancestors()
        .find(|dir| dir.ends_with("build"))
        .and_then(Path::parent)
        .expect("Cargo profile directory above build/");
    let resources = package["bundle"]["resources"]
        .as_array()
        .expect("product resources");
    for source in resources
        .iter()
        .map(|entry| entry.as_str().expect("bundle resource path"))
        .chain(["../resources/win/"])
    {
        let target = source.replacen("../", "_up_/", 1);
        println!("cargo:rerun-if-changed={source}");
        copy(Path::new(source), &release.join(target))
            .unwrap_or_else(|error| panic!("staging {source}: {error}"));
    }
}

fn is_windows_msvc() -> bool {
    std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
}

/// Linux DEB and AppImage install resources under /usr/lib/<productName>.
fn export_product_name() -> serde_json::Value {
    let conf = Path::new(env!("CARGO_MANIFEST_DIR")).join("product.json");
    println!("cargo:rerun-if-changed={}", conf.display());

    let raw = std::fs::read_to_string(&conf).unwrap_or_else(|e| {
        panic!(
            "读不到 {}（{e}）—— productName 无真值来源，拒绝继续构建",
            conf.display()
        )
    });
    let parsed: serde_json::Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("{} 不是合法 JSON（{e}）", conf.display()));
    // 非空 + 不含换行：值要原样拼进 `cargo:rustc-env=` 这一行，换行会把后半截当成另一条
    // build 指令，是「构建成功但注入值不是你写的那个」的另一种形态。
    let name = match parsed.get("productName") {
        Some(serde_json::Value::String(s)) if !s.is_empty() && !s.contains(['\n', '\r']) => s,
        other => panic!(
            "{}: productName 必须是非空且不含换行的字符串，实为 {other:?} —— 拒绝取默认值继续：\n\
             注入值错会让 Linux 包的 /usr/lib/<productName>/ 资源目录名错，构建仍会成功，\n\
             运行期 core/helper/geo/dashboard 一起判成缺失。",
            conf.display()
        ),
    };
    println!("cargo:rustc-env=POLARIS_PRODUCT_NAME={name}");
    parsed
}

/// App, integration tests and lib tests all need Common Controls v6.
/// A tests-only linker argument misses the lib test executable.
fn embed_windows_manifest_for_msvc() {
    if !is_windows_msvc() {
        return;
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("desktop crate must be inside the workspace")
        .join("packaging/windows/windows-test-manifest.xml");
    // 本 build.rs 已有显式 rerun-if-changed 声明 ⇒ cargo 只按声明路径重跑：manifest 编辑
    // 必须自己声明，否则测试二进制静默沿用旧嵌入内容（复审 F1）。
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
}

/// **桌面随包 dashboard 完整性断言（打包期硬门）**。
///
/// 在 build script 中直接检查资源，避免平台 shell 和 hook 工作目录差异。
///
/// 判据用 **非空**而不是「文件存在」：0 字节 / 404 HTML 占位文件打进包里，与没有它同一后果 ——
/// 核只能回落联网下载面板（离线不可用；CWD 只读时还会刷 mkdir 报错）。
///
/// **只在 release 生效**。Android 和 iOS 的目标配置只打包 geo 和许可文本，不携带桌面 dashboard；
/// build script 在宿主执行，因此必须读取 Cargo 的 target OS，不能使用宿主 `cfg!`。
///
/// ⚠️ **不再顺手拉取**。原 hook 在有 node 时会替你跑一次 `fetch-dashboard.mjs`；build script 里不做
/// 这件事（build script 不该联网，且它在 sandbox / 离线构建下会变成硬失败）。CI 侧本来就有独立的
/// `Fetch sing-box dashboard` 步，不受影响；本机构建按下面 panic 文案里给的命令手动拉一次即可。
fn assert_bundled_dashboard() {
    let target = std::env::var("CARGO_CFG_TARGET_OS").ok();
    if !dashboard_build_gate::expects_bundled_dashboard(target.as_deref()) {
        return;
    }
    let index = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("resources")
        .join("dashboard")
        .join("index.html");
    println!("cargo:rerun-if-changed={}", index.display());

    if std::env::var("PROFILE").as_deref() != Ok("release") {
        return;
    }

    let size = std::fs::metadata(&index).map(|m| m.len()).unwrap_or(0);
    assert!(
        size > 0,
        "随包 dashboard 资源缺失或为 0 字节，拒绝出包：{}\n\
         后果：面板资源为空仍会被 bundler 原样打进安装包，核只能回落联网下载面板 —— \
         离线不可用，且 CWD 只读时还会刷 mkdir 报错。\n\
         修复（有 Node 的机器）：node scripts/fetch-dashboard.mjs\n\
         修复（无 Node 的打包机）：先在有 Node 的机器跑上面那条，再把 resources/dashboard/ rsync 过来。",
        index.display()
    );
}

/// **随包 geo 资源完整性断言（打包期硬门）**。
///
/// 为什么要有：`resources/data/` 的 28 个 `.srs` 是「智能分流能不能工作」的物理前提——缺了它们
/// `runtime_rules_dir` 种不满 → route builder fail-closed 剪掉全部 geo 规则 → 叠加回国模式即
/// **全量明文直连**（真机 2026-07-20）。此前唯一盯着这件事的是 `geo_seed.rs` 的 cargo test，而它读
/// **工作树**：本机工作树里有、但漏 `git add` 时本机 gate 照样全绿，只有 CI 干净 clone 才转红；
/// 而打包机拿的是工作树 rsync，于是「随包资源缺失」这条腿在真正出包的那台机器上**没有门**。
///
/// 另一条随包资源链（dashboard）的对等断言是本文件的 [`assert_bundled_dashboard`]
/// （2026-08-05 从 `beforeBundleCommand` 搬来，理由见那个函数的文档）。两条链现在守门强度一致、
/// 机制同源：同一个 build script、同样 release-only、同样按「内容有效」而非「文件存在」判定。
///
/// 校验用 **SRS 魔数**而非「文件存在」：0 字节 / 404 HTML 污染的占位文件打进包里，与没有它是同一个后果
/// （route builder 的 `is_valid_srs_fn` 判无效 → 照剪）。判据与运行时那侧逐字节同源。
///
/// **只在 release 生效**：debug（开发 / CI 单测）不阻断——那里由 `geo_seed.rs` 的
/// `real_bundled_resources_cover_every_builtin_tag` 按真值表逐 tag 覆盖。release ⟺ 会被打包分发的那份。
fn assert_bundled_geo_data() {
    let data_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("resources")
        .join("data");
    println!("cargo:rerun-if-changed={}", data_dir.display());

    if std::env::var("PROFILE").as_deref() != Ok("release") {
        return;
    }

    let mut valid = 0usize;
    let mut bad: Vec<String> = Vec::new();
    match std::fs::read_dir(&data_dir) {
        Ok(entries) => {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.ends_with(".srs") {
                    continue;
                }
                if has_srs_magic(&e.path()) {
                    valid += 1;
                } else {
                    bad.push(name);
                }
            }
        }
        Err(e) => panic!(
            "随包 geo 资源目录读不到，拒绝出包：{} ({e})\n\
             后果：runtime rules 目录种不满 → route builder fail-closed 剪掉全部 geo 分流规则；\
             叠加回国模式即全量明文直连。",
            data_dir.display()
        ),
    }

    assert!(
        bad.is_empty(),
        "随包 geo 资源魔数校验失败（0 字节 / 下载污染），拒绝出包：{}\n目录：{}",
        bad.join(", "),
        data_dir.display()
    );
    assert!(
        valid >= EXPECTED_SRS_COUNT,
        "随包 geo 资源不足：{valid} / {EXPECTED_SRS_COUNT} 个有效 .srs，拒绝出包。\n\
         目录：{}\n\
         后果：runtime rules 目录种不满 → route builder fail-closed 剪掉引用它们的分流规则；\
         叠加回国模式即全量明文直连（真机 2026-07-20）。\n\
         修复：确认 resources/data/ 已随仓库提交（git status 查 untracked），\
         或从有完整资源的机器 rsync 该目录后重打包。",
        data_dir.display()
    );
}

/// SRS 魔数（`'S' 'R' 'S'`）判定。与 `config_engine::user_config::builtin_geo_rulesets::is_valid_srs_file`
/// 同判据——build script 不引 config-engine，故此处是 3 字节的独立实现（不值得为它加一条依赖边）。
fn has_srs_magic(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; 3];
    f.read_exact(&mut buf).is_ok() && &buf == b"SRS"
}
