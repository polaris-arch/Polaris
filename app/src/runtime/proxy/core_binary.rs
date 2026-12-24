//! 核二进制解析 owner：随包资源候选布局、开发树 manifest 目录、现役核解析、
//! sing-box 官方面板 serve 目录。
//!
//! 纯自由函数，零 [`super::ProxyRuntime`] 状态依赖（L0，`proxy` 依赖拓扑的叶）。符号被
//! `proxy` 外部消费（`speedtest.rs` / `tailscale_login_core.rs` / `geo_seed.rs` /
//! `lib.rs`），façade 必须 `pub(crate) use` 再导出。

use std::path::{Path, PathBuf};

use super::platform_contracts::core_platform_dirs;

/// Linux deb/AppImage 的 FHS 资源目录名 —— 就是 `product.json` 的 `productName`，
/// 由 `app/build.rs::export_product_name` 用 `cargo:rustc-env` 在编译期注入。
///
/// **这里刻意不再存第二份字面量**：两份存在过（本常量 + conf），于是需要
/// `verify-packaging.mjs confs` 拿正则去本文件里抓常量再跟 JSON 对拍 —— 代价是整棵
/// `app/src/runtime/` 变成打包判据面，且正则硬锚在本文件上（拆分即失锚）。
/// 塌成一份后那道门已删除，仅存的保险是 `injected_product_name_matches_product_manifest`
/// （对着 conf 逐字核注入值，改 conf 不改注入链即转红）。
pub(super) const LINUX_BUNDLE_PRODUCT_DIR: &str = env!("POLARIS_PRODUCT_NAME");

/// bundled 资源二进制候选路径（sing-box 核 / polaris-helper 共用）。抽纯函数便于**钉 `_up_` 布局回归**。
///
/// 先查安装器写入的 `_up_/resources/`，再查便携包的 `resources/` 和旧版目录。
/// 安装更新后，旧目录可能仍在，不能优先选中旧内核或助手。开发构建可额外传入 manifest 目录。
///
///
/// iOS 的 `exe_dir` 本身是 `Polaris.app`，权威资源优先位于
/// `exe/assets/_up_/resources/`（formal Xcode 复制的实际 assets 文件夹）；
/// macOS 的 `exe_dir` 是 `Contents/MacOS`，仍走既有 `../Resources` 布局。
///
/// `exe_dir` = `current_exe().parent()`（None=取不到）；`manifest_dir` = `CARGO_MANIFEST_DIR`。
pub(crate) fn bundle_resource_candidates(
    exe_dir: Option<&std::path::Path>,
    dev_manifest_dir: Option<&std::path::Path>,
    platform_dirs: &[&str],
    filename: &str,
) -> Vec<PathBuf> {
    let prefixes = bundle_resource_roots(exe_dir, dev_manifest_dir);

    let mut candidates: Vec<PathBuf> = Vec::new();
    for prefix in &prefixes {
        for pdir in platform_dirs {
            candidates.push(prefix.join(pdir).join(filename));
        }
    }
    candidates
}

/// [`bundle_resource_candidates`] 的**前缀腿**：随包资源目录本身（不含平台子目录与文件名）。
pub(crate) fn bundle_resource_roots(
    exe_dir: Option<&std::path::Path>,
    dev_manifest_dir: Option<&std::path::Path>,
) -> Vec<PathBuf> {
    let mut prefixes: Vec<PathBuf> = Vec::new();
    if let Some(dir) = exe_dir {
        // iOS has no Contents/MacOS level: current_exe is directly inside
        // Polaris.app. The checked Xcode folder resource is assets/_up_;
        // use that shipped input before any legacy/development candidates.
        if dir.extension() == Some(std::ffi::OsStr::new("app")) {
            prefixes.push(dir.join("assets").join("_up_").join("resources"));
        }
        // Windows 安装包的资源优先于同目录里的便携版残留。
        prefixes.push(dir.join("_up_").join("resources"));
        prefixes.push(
            dir.join("..")
                .join("Resources")
                .join("_up_")
                .join("resources"),
        );
        // 只有 Linux 的 usr/bin 布局才增加相邻的 usr/lib/<product>/ 资源目录。
        if dir.ends_with(Path::new("usr").join("bin")) {
            prefixes.push(
                dir.join("..")
                    .join("lib")
                    .join(LINUX_BUNDLE_PRODUCT_DIR)
                    .join("_up_")
                    .join("resources"),
            );
        }
        prefixes.push(dir.join("resources"));
        prefixes.push(dir.join("..").join("Resources").join("resources"));
    }
    // 开发树候选：**release 里恒不存在**（`dev_manifest_dir()` 返 `None`），见其文档。
    if let Some(manifest_dir) = dev_manifest_dir {
        prefixes.push(manifest_dir.join("..").join("resources"));
    }
    prefixes
}

/// 开发树的 crate 根（`CARGO_MANIFEST_DIR`）。**Formal release 构建里恒为 `None`**。
///
/// # 为什么是 `#[cfg]` 而不是 `cfg!()`
///
/// `cfg!(debug_assertions)` 是**运行期**布尔，两条腿都会被编译 ⇒ `env!("CARGO_MANIFEST_DIR")`
/// 那个字面量照样进 `.rodata`。2026-08-30 对发行产物实测：`strip = "symbols"` 之后仍有
/// **143 处** `/home/fixture-user/Code/polaris` 字样，其中开发者仓库路径正是这么泄出去的
/// （余下来自 `btls-sys` 编译 BoringSSL 时 C 编译器写进去的 `__FILE__`）。
/// `#[cfg]` 是**编译期**分叉，release 那条腿里根本没有这个 `env!`。
///
/// # 它在开发态还有用
///
/// `cargo run` / `cargo test` 时二进制在 `target/debug/`，随包资源并不在 exe 旁边，
/// 只能靠 `<crate 根>/../resources` 找到。测试构建 `debug_assertions` 恒开，故取材面不变。
#[cfg(any(debug_assertions, feature = "local-development-selection"))]
pub(crate) fn dev_manifest_dir() -> Option<&'static std::path::Path> {
    Some(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
}

/// [`dev_manifest_dir`] 的 Formal release 腿：没有开发树，也**不留下那个字面量**。
#[cfg(not(any(debug_assertions, feature = "local-development-selection")))]
pub(crate) fn dev_manifest_dir() -> Option<&'static std::path::Path> {
    None
}

/// 从按权威度排序的 bundled 候选中取第一个真实文件（core / helper 共用同一选择语义）。
pub(crate) fn first_existing_bundle_candidate(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|path| path.is_file()).cloned()
}

/// A process environment variable cannot admit a replacement core. Explicit
/// per-runtime cfg(test) injection remains separate from shipped debug code.
#[cfg(any(debug_assertions, test))]
pub(super) fn dev_core_binary_override() -> Result<Option<PathBuf>, String> {
    if std::env::var_os("POLARIS_SINGBOX_PATH").is_some() {
        return Err("POLARIS_SINGBOX_PATH 不允许替换配套内核；请使用已验证的编译期内核选择".into());
    }
    Ok(None)
}

/// Candidate-selection invalidation token for ledger reads. File execution
/// still requires the query's retained admitted owner and exact purpose.
#[derive(Clone, Debug)]
pub(super) struct CoreSelectionObservation {
    path: PathBuf,
    #[cfg(desktop)]
    origin: SelectionOrigin,
    bundle: Option<std::sync::Arc<crate::runtime::core_identity::AdmittedPayload>>,
}
#[derive(Clone, Debug)]
#[cfg(desktop)]
enum SelectionOrigin {
    Bundled(Vec<PathBuf>),
    #[cfg(all(desktop, test))]
    Fixture,
}
static VERIFIED_SELECTION: std::sync::Mutex<Option<CoreSelectionObservation>> =
    std::sync::Mutex::new(None);
impl CoreSelectionObservation {
    #[cfg(desktop)]
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
    #[cfg(desktop)]
    pub(super) fn is_current(&self) -> bool {
        let selected = match &self.origin {
            SelectionOrigin::Bundled(candidates) => {
                #[cfg(any(debug_assertions, test))]
                if !matches!(dev_core_binary_override(), Ok(None)) {
                    return false;
                }
                first_existing_bundle_candidate(candidates).as_deref() == Some(self.path.as_path())
            }
            #[cfg(all(desktop, test))]
            SelectionOrigin::Fixture => true, // The owning per-runtime fixture checks its selection slot.
        };
        selected
            && self
                .bundle
                .as_ref()
                .is_none_or(|bundle| bundle.is_current())
    }
    #[cfg(all(desktop, test))]
    pub(super) fn fixture(path: PathBuf) -> Self {
        Self {
            path,
            origin: SelectionOrigin::Fixture,
            bundle: None,
        }
    }
}
#[cfg(all(desktop, not(test)))]
pub(super) fn verified_selection_observation() -> Option<CoreSelectionObservation> {
    VERIFIED_SELECTION
        .lock()
        .ok()?
        .clone()
        .filter(CoreSelectionObservation::is_current)
}

/// 应用侧的内核解析：只认随包核（[`resolve_bundled_core_binary`]）。
///
/// debug / test 构型明确拒绝环境路径超驰；release 不读取该变量。
/// 用户配置目录、`PATH`、配置字段都不参与解析。本函数给出的是路径；那个路径上的文件是否
/// 仍是出厂内容、经提权助手运行时实际执行的是哪一份，不由本函数保证。
///
/// 找不到 → Err（**不静默回落 PATH**：误起系统里别的 sing-box 比起不来更糟）。
pub(crate) fn resolve_core_binary() -> Result<PathBuf, String> {
    #[cfg(any(debug_assertions, test))]
    {
        dev_core_binary_override()?;
    }
    resolve_bundled_core_binary()
}

/// 随包核：只解析打进安装包的资源目录。
fn resolve_bundled_core_binary() -> Result<PathBuf, String> {
    let filename = if cfg!(windows) {
        "sing-box.exe"
    } else {
        "sing-box"
    };
    let platform_dirs = core_platform_dirs(std::env::consts::OS, std::env::consts::ARCH);
    let selected_dirs = crate::runtime::core_identity::selected_payload_dirs(&platform_dirs)?;
    let platform_dirs: Vec<&str> = selected_dirs.iter().map(String::as_str).collect();

    let exe = std::env::current_exe().ok();
    let candidates = bundle_resource_candidates(
        exe.as_deref().and_then(std::path::Path::parent),
        dev_manifest_dir(),
        &platform_dirs,
        filename,
    );
    let mut selection = candidate_observation(candidates)?;
    let bundle = crate::runtime::core_identity::verify_bundled(&selection.path)?;
    selection.bundle = Some(bundle);
    let core = selection.path.clone();
    if let Ok(mut selected) = VERIFIED_SELECTION.lock() {
        *selected = Some(selection);
    }
    Ok(core)
}

/// Candidate lookup grants no execution authority. Helper installation's stage
/// transaction independently rehashes every member and the selected Helper.
pub(crate) fn resolve_core_candidate() -> Result<PathBuf, String> {
    resolve_core_candidate_observation().map(|selection| selection.path)
}

/// Candidate selection is data only: the consumer admits its own purpose.
pub(super) fn resolve_core_candidate_observation() -> Result<CoreSelectionObservation, String> {
    #[cfg(any(debug_assertions, test))]
    {
        dev_core_binary_override()?;
    }
    let filename = if cfg!(windows) {
        "sing-box.exe"
    } else {
        "sing-box"
    };
    let dirs = core_platform_dirs(std::env::consts::OS, std::env::consts::ARCH);
    let dirs = crate::runtime::core_identity::selected_payload_dirs(&dirs)?;
    let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
    let exe = std::env::current_exe().ok();
    let candidates = bundle_resource_candidates(
        exe.as_deref().and_then(Path::parent),
        dev_manifest_dir(),
        &refs,
        filename,
    );
    let selection = candidate_observation(candidates)?;
    if let Ok(mut selected) = VERIFIED_SELECTION.lock() {
        *selected = Some(selection.clone());
    }
    Ok(selection)
}

pub(super) fn candidate_observation(
    candidates: Vec<PathBuf>,
) -> Result<CoreSelectionObservation, String> {
    let path = first_existing_bundle_candidate(&candidates).ok_or_else(||
        "CORE_ADMISSION_Missing: selected packaged payload missing; recovery=ReinstallCurrentApp".to_string())?;
    Ok(CoreSelectionObservation {
        path,
        #[cfg(desktop)]
        origin: SelectionOrigin::Bundled(candidates),
        bundle: None,
    })
}

/// 内核文件是否可执行（Unix：任一可执行位；其它平台没有这个概念，恒 `Ok`）。
///
/// 内核直接从安装包里执行，应用不改写安装包内的文件，所以权限位不对时这里只报告、不修复。
///
/// # Errors
///
/// 读不到文件元数据，或文件没有任何可执行位。
#[cfg(desktop)]
pub(crate) fn ensure_core_executable(core: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = std::fs::metadata(core)
            .map_err(|e| format!("读取内核文件属性失败 {}: {e}", core.display()))?;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(format!(
                "安装包内的内核文件没有可执行权限，无法启动：{}。请重新安装应用。",
                core.display()
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = core;
    Ok(())
}

/// 解析 sing-box 官方面板 `services[].dashboard.path`（对齐 上游 `resolveDashboardServeDir`）。
///
/// 优先级：**运行时下载覆盖**（`<config_dir>/singbox-dashboard` 含 `index.html`）→ **随包内置**
/// （`scripts/fetch-dashboard.mjs` 提供的 `resources/dashboard/index.html`）→
/// 两者皆无返 `None`。
///
/// `None` 时 config-engine 省略 `path` → 核回落**联网下载**兜底（保「异常打包不 brick」）；该下载会在进程 CWD 下
/// 相对 mkdir `dashboard`，故必须配合起核 `.current_dir(<可写目录>)`（见 spawner `working_dir` / helper spawn）
/// 避免 CWD=`/` 下的只读 mkdir 噪音。命中（有 `path`）时核直接 serve 本地文件、**零联网下载、打开即时离线可用**
/// ——根治噪音的首选路径。
pub(crate) fn resolve_dashboard_serve_dir(config_dir: &std::path::Path) -> Option<String> {
    // 1) 运行时下载覆盖优先。
    if let Some(override_dir) =
        crate::runtime::dashboard_assets::ready_download_override(config_dir)
    {
        return Some(override_dir.to_string_lossy().into_owned());
    }
    // 2) 随包内置 resources/dashboard（非平台特定 → 借 bundle_resource_candidates 以 "dashboard" 作子目录、
    //    "index.html" 作探针；命中即取其父目录 = serve 根）。
    let exe = std::env::current_exe().ok();
    bundle_resource_candidates(
        exe.as_deref().and_then(std::path::Path::parent),
        dev_manifest_dir(),
        &["dashboard"],
        "index.html",
    )
    .iter()
    .find(|c| c.is_file())
    .and_then(|c| c.parent())
    .map(|p| p.to_string_lossy().into_owned())
}
