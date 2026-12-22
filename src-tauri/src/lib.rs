//! Polaris — 应用装配根（桌面 bin 与移动端入口共用的**唯一**一份）。
//!
//! 装配：17 个 domain crate（经 `runtime::AppRuntime` 注入真实 I/O 实现）+ Tauri 2 原生插件
//! （single-instance / shell / dialog / notification / autostart / os / process / fs）+ 全部 IPC command 注册。
//!
//! 架构 / 进程模型见 `docs/polaris/design/polaris-system-design.md` §B.1。
//! IPC 命令 / 事件映射见 §B.3（Polaris IPC channels → Tauri commands，语义不变）。
//!
//! 命令面：`commands` 模块按 上游 `main/ipc/handlers/` 文件划分组织，统一返回
//! `response::ApiResponse<T>`（上游 `{ success, data, error, code }` 信封）。
//!
//! # 为什么装配在 lib 而不在 `main.rs`
//!
//! Android/iOS 上**没有 `main()` 可言**：系统加载的是一个 `cdylib`（`.so`），由 `NativeActivity`
//! 经 JNI 调进 `#[tauri::mobile_entry_point]` 标注的函数。装配留在 `main.rs` 就等于它只存在于
//! 桌面 bin target 里，移动端拿不到；把它下沉到 lib 后，桌面 bin 与移动端 `.so` 消费的是**同一份**
//! 装配代码，「两个平台各写一份 setup」这类漂移在结构上不可能发生。
//!
//! [不选「移动端另起一个 crate」：那会让 18 个 `mod` 与全部 command 注册各存两份，
//!  而它们正是本仓源码级门最密集的一段——判据面一分为二，两侧漂移无人发现]
//!
//! `main.rs` 因此收成薄壳（只剩 `windows_subsystem` 属性与一句 `run()`）；桌面专属能力仍留在
//! 本文件内、由 `#[cfg(desktop)]` 门控，而不是搬进 `main.rs` —— 搬过去它就只在 bin target 里，
//! 源码级门（取材面是 crate 根）与 `cargo doc` 的判据面都会跟着一分为二。

#[cfg(any(target_os = "android", test))]
mod android_product_init;
#[cfg(target_os = "android")]
mod android_tls;
#[cfg(any(target_os = "android", test))]
mod android_ui_bootstrap;
#[cfg(any(target_os = "macos", test))]
mod app_language;
#[cfg(desktop)]
mod app_tray;
mod clean_exit;
mod commands;
#[cfg(target_os = "linux")]
mod deb_removal;
#[cfg(desktop)]
mod desktop_profile_transfer;
#[cfg(desktop)]
mod desktop_recall_startup;
#[cfg(desktop)]
mod desktop_runtime_init;
mod events;
mod exit_lifecycle;
mod graphics_compat;
mod i18n;
mod icon_cache;
mod idle_lightweight;
#[cfg(any(target_os = "ios", test))]
mod ios_startup_profile;
#[cfg(target_os = "ios")]
mod ios_quick_routing;
#[cfg(target_os = "linux")]
mod linux_gtk_theme;
#[cfg(target_os = "linux")]
mod linux_main_window_identity;
#[cfg(target_os = "linux")]
mod linux_session_end;
mod logging;
mod response;
mod runtime;
#[cfg(any(windows, test))]
mod session_restore;
#[cfg(all(desktop, feature = "slint-desktop-host"))]
pub mod slint_desktop;
mod startup;
#[cfg(test)]
mod test_support;
mod tray;
mod ui_read;
mod webview_read_retirement;
mod window_health;
#[cfg(any(target_os = "linux", all(desktop, feature = "slint-desktop-host")))]
mod window_theme;
#[cfg(windows)]
mod windows_file_id;
#[cfg(windows)]
mod windows_session_end;
#[cfg(target_os = "windows")]
mod windows_single_instance;

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(mobile)]
use std::sync::Arc;

#[cfg(target_os = "linux")]
use linux_gtk_theme::{current as linux_theme, observe as observe_linux_gtk_theme};
use polaris_helper_proto::Platform;
use tauri::{Manager, WebviewWindowBuilder};
#[cfg(desktop)]
use tauri_plugin_autostart::MacosLauncher;

#[cfg(desktop)]
use crate::app_tray::*;
use crate::commands::*;
use crate::runtime::AppRuntime;
#[cfg(all(desktop, not(target_os = "macos")))]
use crate::startup::commit_maximized_observation;
pub(crate) use crate::startup::{
    cli_help_text, config_minimize_to_tray, config_remember_window_size, config_silent_start,
    refresh_stats_visibility, resolve_close_action, resolve_startup, set_macos_dock_visible,
    CloseAction,
};
#[cfg(mobile)]
pub(crate) use crate::startup::RestartState;
pub(crate) use crate::startup::{LightweightState, QuitState, StartupAction, StartupConfigFlags};
use crate::window_health::{MountGateEvent, WindowHealth};

/// macOS 只驻托盘时隐藏 Dock 图标；主窗重新呈现前恢复。其它平台保持 no-op，调用点无需散落 cfg。
/// 把**已存在**的主窗真正推上屏：unminimize + show + focus。
///
/// 失败静默——窗可能已析构，非致命。unminimize 先行：窗若只被最小化而仍存在，只 show 不够，
/// 得先出最小化态才会真正可见（dock/任务栏重开路径尤其需要）；未最小化时 unminimize 是 no-op。
///
/// **只负责「呈现」，绝不建窗**（建窗归 [`show_main_window`]）：本函数还被 `window_health` 的兑现腿
/// （ready / 兜底期限）异步调用，而那时窗口可能已被轻量模式销毁 —— 那种情况下必须安静地什么都不做，
/// 绝不能凭一个几秒前的上屏意图凭空重建一个用户没要的窗。
fn present_main_window(app: &tauri::AppHandle) {
    // A previously queued reveal may arrive after the product committed exit.
    #[cfg(desktop)]
    if exit_lifecycle::exit_is_committed(app) {
        window_health::log_show_probe(app, "exit-committed", true);
        return;
    }
    let Some(w) = app.get_webview_window("main") else {
        return;
    };
    // macOS 收托盘时会隐藏 Dock 图标；先恢复再上屏，避免窗口已出现而 Dock 仍缺席的一帧错位。
    set_macos_dock_visible(app, true);
    // 移动端无最小化态可解除（Tauri 在 mobile 上无此方法）；`show` + `set_focus` 已是全部语义。
    #[cfg(desktop)]
    let _ = w.unminimize();
    let show_result = w.show();
    let _ = w.set_focus();
    // 显隐写入点：主窗刚变可见 → 立刻刷 stats 降流门（park 中的三条 poller 由此即刻恢复，
    // 不必等它们各自的 1s 兜底拍）。`Focused` 事件在部分平台/路径上不保证跟着 show 发。
    refresh_stats_visibility(app);
    window_health::log_show_probe(
        app,
        if show_result.is_ok() {
            "shown"
        } else {
            "show-failed"
        },
        true,
    );
}

/// 唤出主窗（托盘浮层的明确入口 / Linux 托盘「显示」菜单 / macOS dock 重开 共用）。
///
/// 上屏时机交 [`window_health::show_timing`] 判：窗在且内容已就绪 → 立刻呈现（常态，零延迟）；
/// 窗在但当前文档还没 mount 成功（启动期 / webview 崩溃后 Tauri 内置 reload 在途）→ **不把空窗推给
/// 用户**，扣在隐藏态等 `renderer:ready`（超期有兜底，见 `window_health::defer_show`）。
///
/// 所有调用先统一投到主线程，再由 [`show_main_window_on_main_thread`] 执行。这个边界不能只包
/// `apply_vibrancy`：重建窗的 builder、原生材质和窗口事件装配是一项不可拆的主线程事务。托盘 WebView
/// command 会从异步 IPC 线程进入；若直接在那条线程重建，macOS 会拒绝 vibrancy，而前端仍按“材质已开”
/// 让侧栏透明，最终露出桌面。首建在 setup 主线程、重建在 IPC 线程的分叉必须在入口处消掉。
fn show_main_window(app: &tauri::AppHandle) {
    #[cfg(desktop)]
    if transfer_blocked(app) {
        return;
    }
    // W18 第二层（2026-08-20 真机翻案）：本函数的调用方会从**主线程的消息分发帧**进来——
    // single-instance 插件的 WM_COPYDATA WndProc（跨进程 `SendMessageW` 同步栈内）、托盘
    // 浮层 command 的 IPC 分发栈。`run_on_main_thread` 从主线程调用是**内联直执**——帧内
    // 直接重建主窗（WebView2 创建）会把同步对端卡死（真机实证：关窗后双击 = 第二实例
    // 永不退出 + 首实例重建卡在 WndProc 里）。故先跳 async 线程（脱离分发帧）再排回主
    // 线程执行；从非主线程进来的调用方只多一跳（µs 级），行为不变。
    window_health::begin_show_probe(app, app.get_webview_window("main").is_none());
    let app_for_main = app.clone();
    tauri::async_runtime::spawn(async move {
        let h = app_for_main.clone();
        if let Err(error) = app_for_main.run_on_main_thread(move || {
            window_health::log_show_probe(&h, "main-thread", false);
            show_main_window_on_main_thread(&h);
        }) {
            log::error!("主窗唤出投递主线程失败：{error}");
            window_health::log_show_probe(&app_for_main, "dispatch-failed", true);
        }
    });
}

/// 主线程内完成“复用现有主窗或完整重建”的唯一实现。
fn show_main_window_on_main_thread(app: &tauri::AppHandle) {
    // A previously queued reveal may arrive after the product committed exit.
    #[cfg(desktop)]
    if exit_lifecycle::exit_is_committed(app) {
        window_health::log_show_probe(app, "exit-committed", true);
        return;
    }
    // The native receiver can be live before app setup. Retain an early
    // delivered recall, but do not look up or build a window yet.
    #[cfg(desktop)]
    if transfer_blocked(app)
        || !app.state::<desktop_recall_startup::StartupRecall>().request()
    {
        return;
    }
    if let Some(w) = app.get_webview_window("main") {
        match window_health::show_timing(app, Some(&w)) {
            window_health::ShowTiming::Now => present_main_window(app),
            window_health::ShowTiming::WhenReady => window_health::defer_show(app),
        }
    } else {
        // C16 轻量模式已**销毁**主窗 webview（`get_webview_window` 返 None）→ 重建（可见）。所有 per-window
        // 装配（特效 / 白屏自愈门 / 关闭进轻量事件）都在 `create_main_window` 一处，故重建与首建等价。
        // 失败仅记日志（托盘 / 核仍在，用户可重试唤出）；`start_hidden=false`——用户显式唤出即要可见。
        window_health::log_show_probe(app, "build-start", false);
        if let Err(e) = create_main_window(app, false) {
            log::error!("主窗重建失败（轻量模式返回）：{e}");
            window_health::log_show_probe(app, "build-failed", true);
        }
    }
}

/// 按代理连接态切托盘图标；连接/断开靠**形态**区分（实心 vs 空心），三平台**全单色自适应**（不再彩色）。
/// 图标在编译期内嵌（`include_image!`，走 `image-png` feature），运行期零文件 IO。托盘可能整体缺失
/// （Linux 无 StatusNotifier）→ `tray_by_id` 返 None 时静默跳过。
///
/// # 图标策略（R15：用户已裁决「全自适应、丢彩色」）
///
/// 「彩色品牌」与「系统自适应」在 macOS template 机制下不可兼得（template 只吃 alpha、由系统自动反色，
/// 保不住彩色），用户拍板**全自适应**。连接/断开不靠颜色、靠**形态**区分：连接=**实心星**、断开=**空心
/// 描边星**（都单色、随明暗反色），实心/空心一眼区分——macOS 惯例（VPN app 连=实心盾 / 断=空心盾）。
/// 素材从 `assets/branding/polaris-logo.svg` 星形派生（`assets/branding/tray/tray-star-{filled,outline}.svg` → 四张
/// `tray-{on,off}-{black,white}.png`，alpha 即形状，无外部素材）。
///   · **macOS**：`template=true`（conf `iconAsTemplate:true` + 此处），系统按菜单栏明暗**自动反色**
///     （深=白、浅=黑）。template 只取 alpha 忽略 RGB → 用黑色变体即可（连=on-black / 断=off-black）。
///   · **Win/Linux**：**无** template 自动反色机制 → Windows 用任务栏探测，Linux 用 GTK 窗口外观回退，深色任务栏
///     用白变体、浅色用黑变体；并监听 `WindowEvent::ThemeChanged` 实时换（见主窗 `on_window_event`）。
///     检测取不到 → 默认深色任务栏用白，避免深底黑星融入。
///
/// # 四态（A2：此前只有 connected 二态）
///
/// 形态轴从「实心 / 空心」扩到四种**轮廓可辨**的图形（16px 下二值可分，不靠粗细微差）：
/// 连接=实心星+厚环 / 起核中=**实心星无环** / 未连接=空心星+细环+**单斜杠** / 异常=空心星+细环+**双斜杠**。
/// 未连接那道斜杠是 2026-07-29 真机加的：「实心 vs 空心」在 22pt 菜单栏几乎不可分，斜杠才是二值特征；
/// 异常态随之从单斜杠升双斜杠，否则两态撞形（22px 实测比选，见 `assets/branding/tray/tray-star-error.svg` 头注）。
/// 素材同源派生（`assets/branding/tray/tray-star-{connecting,error}.svg` → `tray-{connecting,error}-{black,white}.png`）。
/// 对齐 上游 `TrayManager.ts:54` 的三态 + `:265` 的 `hasError` 分支（Polaris 侧此前二者都缺）。
///
/// ⚠️ macOS 反色、Windows 任务栏主题、Linux portal 主题检测本机（Linux）均验不全 → 待真机（R15）。
/// Win/Linux 托盘图标黑/白变体的**系统真值**读取（W13 正解，复审修法②）。
///
/// - **Windows**：直读注册表 `Personalize`（任务栏跟随系统主题，故取 `SystemUsesLightTheme`，
///   缺失时退应用档 `AppsUseLightTheme`）。零窗口依赖——主窗/浮层窗全销毁的轻量态恒可用，
///   且不受显式 uiTheme 的 `set_theme` 钉窗失真影响（复审 Med-1：窗口 `theme()` 读的是应用外观）。
///   实时性：无窗时收不到 `WM_SETTINGCHANGE`，由既有 30s 自愈轮询（[`TRAY_ICON_POLL`]）兜住。
/// - **Linux**：没有独立任务栏色，沿用窗口外观回退。
#[cfg(all(desktop, target_os = "windows"))]
fn system_dark_bg() -> Option<bool> {
    windows_dark_preference("SystemUsesLightTheme")
        .or_else(|| windows_dark_preference("AppsUseLightTheme"))
}

#[cfg(target_os = "windows")]
fn windows_dark_preference(value: &str) -> Option<bool> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let subkey = wide(PERSONALIZE);
    let val = wide(value);
    let mut data: u32 = 0;
    let mut size: u32 = 4;
    // SAFETY: subkey/value 是调用期间存活且 NUL 终止的 UTF-16；RRF_RT_REG_DWORD 把成功结果
    // 限定为 4 字节 DWORD，data/size 都是可写本栈对象且长度精确。
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut std::ffi::c_void,
            &mut size,
        )
    };
    (rc == ERROR_SUCCESS).then_some(data != 1)
}

/// Linux 没有独立任务栏探测，使用调用方的窗口外观回退。
#[cfg(all(desktop, not(target_os = "windows"), not(target_os = "macos")))]
fn system_dark_bg() -> Option<bool> {
    None
}

/// Win/Linux 托盘图标黑/白变体的明暗探测（W13 抽出的纯函数）。
///
/// `primary` 依序取第一个 `Some`：注册表真值（Win）→ 主窗外观（含显式 uiTheme）。
/// `fallback` = 托盘浮层窗（限时存活：轻量转场与 120s 空闲回收都会销毁它，聊胜于无的末位兜底）。
/// 全部取不到 → 默认深色任务栏用白（沿用原取向：深底黑星融入不可辨）。
#[cfg(all(desktop, not(target_os = "macos")))]
fn dark_bg_from_probe(primary: Option<bool>, fallback: Option<bool>) -> bool {
    primary.or(fallback).unwrap_or(true)
}

#[cfg(target_os = "linux")]
fn apply_linux_native_theme(theme: Option<tauri::Theme>) {
    linux_gtk_theme::set_override(theme.map(|theme| theme == tauri::Theme::Dark));
}

#[cfg(target_os = "android")]
fn reopen_main_window(app: &tauri::AppHandle) {
    if let Err(error) = create_main_window(app, false) {
        log::error!("重新打开界面失败: {error}");
    }
}

fn create_main_window(
    app: &tauri::AppHandle,
    start_hidden: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    // Linux neither applies WebView materials nor needs to discover a
    // second profile path to build or re-open a window.
    #[cfg(target_os = "linux")]
    if transfer_blocked(app) {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    let window_runtime = app
        .try_state::<AppRuntime>()
        .ok_or("cannot create the Linux main window before runtime publication")?;
    // Android consumes no desktop material predicate. Its startup still
    // selects the real profile once; opening a Wry window must not look it up again.
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let apply_effects = {
        // Keep the other hosts' existing raw-text graphics escape hatch.
        let config_dir = app
            .path()
            .app_config_dir()
            .map(|p| p.join("polaris"))
            .unwrap_or_else(|_| std::path::PathBuf::from("./polaris"));
        let raw_config = graphics_compat::read_config_raw(&config_dir);
        graphics_compat::should_apply_window_effects(raw_config.as_deref())
    };

    // 用官方文档化的 `WebviewWindowBuilder::from_config` 复用同一份 conf 声明（`tauri-utils/src/config.rs`
    // 的 doc 示例即此模式），零字段重复、行为与 conf 直建逐字节相同。保留建窗模式（而非 conf create:true）是为
    // **B6 窗口铬**：mac `hiddenInset`+vibrancy / Windows Mica 需要 per-platform 的 `transparent`（builder-only、
    // 运行期不可改），单条 conf window 声明表达不了。
    let mut window_config = app
        .config()
        .app
        .windows
        .first()
        .cloned()
        .ok_or_else(|| "tauri.conf.json 未声明主窗".to_string())?;

    // ── 移动端装载面：主窗文档换成移动端独立入口 ──────────────────────────────
    //
    // `WindowConfig::url` 缺省是 `App("index.html")`，而 `index.html` 是**桌面**入口：它的模块图里
    // 静态挂着 `src/styles/index.css` 那条五层层叠链，与移动端 token 契约 A1（唯一入口
    // `src/styles/tokens.resolved.css`）直接冲突。移动端因此有自己的文档 `ui/mobile.html`
    // （vite 多入口，见 `ui/vite.config.ts`），本行是**它在 Android/iOS 上被打开的唯一原因**。
    //
    // 为什么落在 Rust 而不是 `tauri.android.conf.json`（那份 conf 会与 base 自动合并，看起来更该管这事）：
    // `scripts/verify-packaging.mjs` 的 `confs` 门把该 conf 的**顶层键集合恰等于** `["identifier","bundle"]`
    // 钉死了（登记表 `NON_CORE_CONFS`），多一个 `app` 键即红 —— 那条门守的是"平台 conf 能静默覆盖 base
    // 任何键"这个缺口，不该为一个入口名把它拆掉。故装载面收在这一行，前端侧由
    // `ui/src/mobile/mobile-entry.test.ts` 反查本行存在（入口在、却没人装载 = 门在但没牙）。
    //
    // 尺寸/最小尺寸仍**只**来自 conf：
    // 这里改的是文档 URL，不是几何。
    #[cfg(mobile)]
    {
        window_config.url = tauri::WebviewUrl::App("mobile.html".into());
    }
    // per-platform 窗口铬（B6）：先 from_config 复用 conf 声明，再按平台覆盖 transparent，最后 build，再挂特效。
    //   · mac/win：开 transparent（配合前端 `.win` 圆角 + 半透底，让圆角内容成为可见轮廓）。
    //   · Linux：**恒不开** transparent、**不调用任何特效**——transparent:false 是白屏逃生门路径，绝不翻转。
    #[cfg(target_os = "linux")]
    let native_theme = window_runtime
        .config()
        .with_current(|config| {
            use window_theme::SavedWindowTheme;
            // Preserve the existing Linux adapter's legacy whitespace support.
            let saved = config.get("uiTheme").and_then(serde_json::Value::as_str);
            match SavedWindowTheme::from_saved(saved.map(str::trim)) {
                SavedWindowTheme::Light => Some(tauri::Theme::Light),
                SavedWindowTheme::Dark => Some(tauri::Theme::Dark),
                SavedWindowTheme::System => None,
            }
        })
        .ok()
        .flatten();
    #[cfg(target_os = "ios")]
    let native_theme = {
        use window_theme::SavedWindowTheme;
        let saved = app
            .try_state::<AppRuntime>()
            .map(|runtime| {
                ui_read::UiReadDispatch::from_owner(runtime.inner()).ios_startup_window_theme()
            })
            .unwrap_or(SavedWindowTheme::System);
        match saved {
            SavedWindowTheme::Light => Some(tauri::Theme::Light),
            SavedWindowTheme::Dark => Some(tauri::Theme::Dark),
            SavedWindowTheme::System => None,
        }
    };
    #[cfg(not(any(target_os = "linux", target_os = "ios")))]
    let native_theme = tray::native_theme_override(tray::ui_theme(app).as_deref());
    // iOS 建主窗前没有可查询的窗口。跟随系统时让 Wry 用与启动页一致的
    // systemBackground，首个文档由 prefers-color-scheme 选色。
    let ios_system_theme = cfg!(target_os = "ios") && native_theme.is_none();
    if ios_system_theme {
        window_config.background_color = None;
    }
    let mut builder = WebviewWindowBuilder::from_config(app, &window_config)?;
    // Pass the startup outcome only. The previous profile stays on disk until preview.
    #[cfg(desktop)]
    if let Some(previous) = app.try_state::<PreviousProfile>() {
        let notice = match *previous {
            PreviousProfile::Notice(notice) => notice.wire_value(),
            PreviousProfile::Blocked => return Ok(()),
        };
        builder = builder
            .initialization_script(format!("window.__POLARIS_PREVIOUS_PROFILE__ = '{notice}';"));
    }
    // WebView2 启动参数（图形逃生门 `--disable-gpu`）：四个建窗点同值，唯一真值在 graphics_compat。
    // conf 不得声明 `additionalBrowserArgs`（`graphics_compat/tests` 守着），故这里不存在与 conf 的覆盖冲突。
    if let Some(args) = graphics_compat::webview_additional_browser_args() {
        builder = builder.additional_browser_args(args);
    }
    #[cfg(target_os = "macos")]
    if let Some(script) = i18n::webview_system_languages_script() {
        builder = builder.initialization_script(script);
    }

    // 窗口底色在 macOS、Windows 接入透明窗口特效之前设置。
    let dark = if let Some(theme) = native_theme {
        theme == tauri::Theme::Dark
    } else {
        #[cfg(target_os = "linux")]
        {
            apply_linux_native_theme(None);
            linux_theme().gtk_dark
        }
        #[cfg(target_os = "windows")]
        {
            // 不透明窗口的底色跟应用主题走，任务栏可以有不同的明暗。
            windows_dark_preference("AppsUseLightTheme").unwrap_or(false)
        }
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            tray::native_dark(app)
        }
    };
    if !ios_system_theme {
        if native_theme.is_some() || cfg!(mobile) {
            builder = builder.initialization_script(tray::theme_boot_script(dark));
        }
        builder = builder.background_color(tray::window_bg_color(dark));
    }
    // A1 首帧种子腿：轻量模式销毁主窗后经托盘「打开设置」重建时，事件腿必丢（订阅还没挂上）→
    // 目标屏随文档注入。take 语义 ⇒ 消费一次即清，不会在后续重建里反复跳屏。
    if let Some(screen) = tray::take_pending_screen(app) {
        builder = builder.initialization_script(tray::tray_screen_boot_script(screen));
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if apply_effects {
        // mac/win：真透明窗。transparent(true) 覆盖 conf 的 transparent:false；并把 conf 的方形不透明
        // backgroundColor(#0B0F14) 覆盖成**全透明**——否则该纯色底铺满方形 rect，会在前端 `.win` 14px 圆角**外**
        // 露方角。清背景后圆角轮廓由 vibrancy/Mica（radius=14）+ 前端 `.win`（--r-lg:14px）共同构成。
        builder = builder
            .transparent(true)
            .background_color(tauri::window::Color(0, 0, 0, 0));
    } else {
        // 特效关（windowEffects=false 或图形逃生门开）→ 保持 conf 的 transparent:false 实色底，但底色
        // **按主题覆写**（conf 里写死的是深色 #0B0F14）——不做上面的透明覆盖。
        // 这一支是必需的、不是可省的优化：前端 `.side`（mac）与 `.win`/`.stage`（mac 且特效开）在 CSS 里是
        // `background:transparent`，指望原生特效当底。若这里仍建透明窗而不上特效，
        // 侧栏会直接透出桌面 = 半透明穿透窗，与开关文案承诺的「纯色背景」相反。透明只为透出特效而存在，
        // 没特效就不该透明。此时不透明窗的方角由 mac 原生 decorations(true) 圆角收边；Windows 无原生圆角，
        // 关特效即方角窗——这正是 Mica 关掉后该有的样子，不再自绘伪圆角。
        log::info!(
            "窗口特效已关（windowEffects=false 或 hardwareAcceleration=false）→ 建不透明窗，实色底按 uiTheme 折算（dark={dark}）"
        );
    }
    // ── macOS 原生窗口铬（P1：交通灯点击无反应 + 窗口拖不动 根因修复）──
    // conf 的 `decorations:false` 会剥掉 mac 原生窗口控制的**功能**（styleMask 全被剥），此处翻回 true：
    // 重挂交通灯功能 + 原生标题栏拖动 + 四角原生圆角；titleBarStyle:Overlay + hiddenTitle:true 仍由 conf 套上。
    #[cfg(target_os = "macos")]
    {
        // ⚠️ 这里**不再重复设尺寸**：`from_config`（:942）已把 conf 的 width/height/minWidth/minHeight
        // 套上，mac 分支曾另写一份 `inner_size(925,740)` + `min_inner_size(760,560)` 覆盖掉它 ——
        // 于是 conf 里那四个值在 mac 上恒为死值，改 conf 不生效（陈先生 2026-07-29 真机报「没有锁定
        // 最小限制」，实测最小可缩到 760×560 而非 conf 写的值）。尺寸单一真值收回 conf。
        builder = builder
            .decorations(true)
            .resizable(true)
            // 首帧就按系统标题栏排版，不等渲染器挂载后再切换到 Mac 布局。
            .initialization_script("document.documentElement.dataset.os = 'mac';")
            // 按系统标题栏起始侧对齐折叠卡片中线（8 + 80 / 2 = 48 pt），展开不移位。
            // Wry 的纵向参数是标题栏比按钮多出的高度，按钮上沿实测距卡片 10 pt。
            .traffic_light_position(tauri::LogicalPosition::new(18.0, 23.0));
    }
    // C15/C16：start_hidden（--hidden / silentStart / 轻量前的隐藏建窗）→ 建成隐藏窗，覆盖 conf 的可见默认。
    // 靠托盘浮层的明确入口/Dock 唤出（`show_main_window`）；托盘缺失时 setup 末尾兜底显示（见 setup 无锚点分支）。
    //
    // iOS 由 UIKit 在场景连接时显示主窗。页面就绪后再 show 和聚焦会闪黑，仍保留页面挂载超时恢复。
    // 其余平台等首帧可绘再显示，避免启动空窗。新窗传 None，不能沿用轻量模式销毁前的就绪状态。
    let defer_show = !cfg!(target_os = "ios")
        && !start_hidden
        && window_health::show_timing(app, None) == window_health::ShowTiming::WhenReady;
    if start_hidden || defer_show {
        builder = builder.visible(false);
    }
    let window = builder.build()?;
    #[cfg(target_os = "linux")]
    let linux_close_owner = app
        .try_state::<WindowHealth>()
        .map(|health| health.register_linux_close_window());
    window_health::log_show_probe(app, "window-built", false);
    // Tauri 的窗口 registry 在 destroy/create 过渡期不等同于“可用 WebView”。把建窗成功作为明确的
    // 生命周期提交点，供 stats/logs 的非阻塞可见性门共享；窗口此刻仍隐藏，renderer ready 后再翻可见。
    #[cfg(target_os = "linux")]
    window_runtime.stats().mark_main_window_created();
    #[cfg(not(target_os = "linux"))]
    if let Some(rt) = app.try_state::<AppRuntime>() {
        rt.stats().mark_main_window_created();
    }

    // ── 原生窗口外观跟随 `config.uiTheme`（不是跟随系统）──
    // vibrancy/Mica 的明暗由 **NSWindow/HWND 的 appearance** 决定，而不是网页里的 `data-theme`。
    // 此前从未设过窗口外观 ⇒ 原生面恒跟系统：系统深色 + 应用内选浅色时，`NSVisualEffectMaterial::Sidebar`
    // 渲染深色变体，表现为「浅色模式下侧栏透明效果是黑的」（陈先生 2026-07-29 真机报）。
    // 判定复用 [`crate::tray::native_theme_override`] —— 托盘原生面已在用同一条判据，两处各写一份必然分叉。
    // `uiTheme=system` 时显式传 `None`：交回给系统跟随，而不是把当下探到的值钉死（否则用户改系统
    // 明暗后窗口外观不跟）。
    #[cfg(target_os = "linux")]
    if native_theme.is_some() {
        apply_linux_native_theme(native_theme);
    }
    #[cfg(not(target_os = "linux"))]
    if let Err(e) = window.set_theme(native_theme) {
        log::warn!("主窗原生外观设置失败（vibrancy 明暗可能与应用内主题不一致）：{e}");
    }

    // 特效仅 mac/win；任何失败绝不 fatal——窗背景已在建窗时清成全透明，失败即无 blur，可见底改由前端 `.win`
    // 自绘兜底。特效门控：hardwareAcceleration=false（图形逃生门开启）→ 跳过，与逃生门联动一致。
    #[cfg(target_os = "macos")]
    {
        if !apply_effects {
            log::info!("窗口特效已关 → 跳过 macOS vibrancy；窗口已建为不透明实色底（见上）");
        } else {
            use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial, NSVisualEffectState};
            if let Err(e) = apply_vibrancy(
                &window,
                NSVisualEffectMaterial::Sidebar,
                Some(NSVisualEffectState::Active),
                Some(14.0),
            ) {
                log::warn!("macOS vibrancy 失败，降级纯色底：{e}");
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if !apply_effects {
            log::info!("窗口特效已关 → 跳过 Windows Mica；窗口已建为不透明实色底（见上）");
        } else {
            use window_vibrancy::apply_mica;
            if let Err(e) = apply_mica(&window, None) {
                log::warn!("Windows Mica 失败（非 Win11），降级纯色底：{e}");
            }
        }
    }
    // Linux：不 transparent、不调用任何特效 —— WebKitGTK 无 vibrancy/Mica 等价物，特效分支根本不编译进
    // Linux 目标。故 windowEffects 在 Linux 是结构性 no-op，UI 侧同步隐藏该行（不留死开关）。
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = apply_effects; // Retain the existing no-op on hosts without material effects.

    // ── 武装 mount 健康门 ──
    // 若 WebView 已提供绝对 URL，先记下恢复目标；Android 建窗时 URL 可能仍是相对地址，
    // 已有 on_page_load 的首个 Started 会用 Tauri 解析后的绝对 URL 补齐。
    if let Some(health) = app.try_state::<WindowHealth>() {
        if let Ok(url) = window.url() {
            health.capture_app_url(url);
        }
        if health.gate_enabled() {
            log::info!("mount 健康门已武装（等待 renderer:ready）");
        }
    }
    // 登记「等就绪再上屏」**必须早于** PageStarted 武装：兑现腿挂在 `renderer:ready` 上，意图晚于 ready
    // 到达就再也没人来兑现 = 窗口永不出现。二者都在主线程同步段内、webview 的 JS 此刻还跑不起来，本无
    // 竞态可言；这里排在前面是把「不可能」写成「结构上不可能」。
    if defer_show {
        window_health::defer_show(app);
    }
    // 窗口创建即武装：这是唯一不依赖任何平台信号的武装点（macOS/Linux 加载失败时 Started 也不触发）。
    window_health::dispatch(app, MountGateEvent::PageStarted);

    // 窗口可见性 → stats relay 门控（stats-worker 据此降流）+ 关窗语义（放行退出 / 收托盘 / 真退出）。
    // Win/Linux 另桥接原生 maximize 变化：双击拖动带 / 系统菜单 / 拖顶不会经过自绘按钮 command，
    // 只能从 WindowEvent::Resized 回读真值；AtomicBool 只在值变化时发事件，普通 resize 零噪音。
    #[cfg(all(desktop, not(target_os = "macos")))]
    let maximized_state = AtomicBool::new(window.is_maximized().unwrap_or(false));
    #[cfg(all(desktop, not(target_os = "macos")))]
    let event_window = window.clone();
    let app_handle = app.clone();
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::Destroyed
            if cfg!(desktop) && !app_handle.state::<QuitState>().0.load(Ordering::SeqCst) =>
        {
            // A successful destroy() only queues the event. Wait until the
            // old renderer can no longer receive Prepare and dispatch Save.
            if let Some(rt) = app_handle.try_state::<AppRuntime>() {
                rt.mesh().retire_main_window_tailscale_drafts();
            }
        }
        tauri::WindowEvent::Focused(focused) => {
            // A UIKit interruption can regain active state without entering from background.
            #[cfg(target_os = "ios")]
            if *focused {
                if let Some(stats) = app_handle.try_state::<runtime::stats::StatsRelay>() {
                    stats.set_ios_stats_foreground(true);
                }
            }
            #[cfg(not(target_os = "ios"))]
            let _ = focused;
            // **不取 focused 的值**：失焦 ≠ 隐藏。窗口失焦但仍在屏上时依然有 UI 消费者，按 focused
            // 降流会让用户看着的首页拓扑/连接明细直接冻住。Tauri 2 的 `WindowEvent` 又没有 show/hide
            // 变体，故这里只把 Focused 当「显隐可能刚变」的**即时触发器**：真值由 stats 侧回读窗口实况
            //（`is_visible() && !is_minimized()`）派生，并在变化时立刻唤醒降流中的 poller（恢复不等整拍）。
            // 不发 Focused 的显隐（如托盘在窗口本就失焦时隐藏它）由 poller 每拍的实况回读兜底。
            refresh_stats_visibility(&app_handle);
        }
        #[cfg(all(desktop, not(target_os = "macos")))]
        tauri::WindowEvent::Resized(_) => match event_window.is_maximized() {
            Ok(maximized) => {
                if commit_maximized_observation(&maximized_state, maximized) {
                    commands::window::emit_window_maximize_changed(&app_handle, maximized);
                }
            }
            Err(e) => log::warn!("回读主窗最大化状态失败，标题栏图标可能暂时不同步：{e}"),
        },
        // 关闭主窗语义：判定收在纯函数 [`resolve_close_action`]（含 #10 的 `config.minimizeToTray`
        // 门控），此处只执行。托盘存在与否 + minimizeToTray **都动态查**：本闭包在托盘 setup 前也可能
        // 装上（首建），且设置改完须即时生效——不捕获任何陈旧快照。
        tauri::WindowEvent::CloseRequested { api, .. } => {
            let quitting = app_handle.state::<QuitState>().0.load(Ordering::SeqCst);
            let tray_present = crate::tray::tray_present(&app_handle);
            match resolve_close_action(quitting, tray_present, config_minimize_to_tray(&app_handle))
            {
                CloseAction::AllowClose => {}
                CloseAction::EnterLightweight => {
                    api.prevent_close();
                    // A same-label replacement is not the window that asked
                    // to close. Do not hide or schedule work for it.
                    #[cfg(target_os = "linux")]
                    let owns_linux_close = move |app: &tauri::AppHandle| {
                        linux_close_owner.is_some_and(|owner| {
                            app.try_state::<WindowHealth>()
                                .is_some_and(|health| health.owns_linux_close_window(owner))
                        })
                    };
                    #[cfg(target_os = "linux")]
                    if !owns_linux_close(&app_handle) {
                        return;
                    }
                    // 明确点“关闭”与最小化分流：前者进入轻量驻留，后者仍只 minimize。暂存层已经
                    // 持久化到 localStorage，可跨 WebView 重建恢复；正在编辑但尚未提交的弹窗草稿按
                    // 关闭窗口语义丢弃。自动轻量开关只控制 idle 触发，不控制本条显式关闭腿。
                    //
                    // W18（2026-08-19 真机）：**不得在本回调帧内同步销毁 WebView2**。Windows 上
                    // CloseRequested 跑在窗口自身 close 消息的分发栈里，帧内 `destroy()` 主窗 +
                    // 托盘浮层两个 WebView 会把消息泵楔死——症状：首实例托盘全无响应，双击桌面
                    // 再起一个进程、双托盘图标、主窗谁也弹不出，只能任务管理器全杀。帧内只做两件
                    // 轻事：挡关闭 + 立即隐藏（视觉即时关闭）；转场销毁排到帧外——先跳 async
                    // 线程再 `run_on_main_thread` 排回事件循环（注意：从主线程调
                    // `run_on_main_thread` 是内联直执，不跳线程等于没排）。排队失败只 warn：主窗
                    // 已隐藏、可经托盘唤出重建，不比不修差。
                    if let Some(win) = app_handle.get_webview_window("main") {
                        let _ = win.hide();
                    }
                    let h = app_handle.clone();
                    tauri::async_runtime::spawn(async move {
                        let h2 = h.clone();
                        if let Err(e) = h.run_on_main_thread(move || {
                            // Reject a replaced window before even probing its
                            // visibility. A hidden replacement is still a different window.
                            #[cfg(target_os = "linux")]
                            if !owns_linux_close(&h2) {
                                return;
                            }
                            // F2 复核（评审）：排队期间（极端调度饥饿下）用户可能已把主窗唤回
                            // （show_main_window 对未销毁的窗走 present）。此刻可见 = 用户意图
                            // 已翻盘，放弃本轮销毁——LightweightState 由转场本体置位，跳过即
                            // 无需回滚。idle 巡检腿对同一函数有同款复核，这里补齐对称。
                            if let Some(win) = h2.get_webview_window("main") {
                                if win.is_visible().unwrap_or(false) {
                                    log::info!(
                                        "轻量转场复核：主窗在排队期间被重新唤出，放弃本轮销毁"
                                    );
                                    return;
                                }
                            }
                            crate::tray::enter_lightweight_transition(h2);
                        }) {
                            log::warn!("轻量转场排队失败（主窗已隐藏，可经托盘唤出重建）：{e}");
                        }
                    });
                }
                CloseAction::QuitApp => {
                    // 保留窗口直到 Ready：失败时仍有可见表面承载原因与下一次退出重试。
                    api.prevent_close();
                    exit_lifecycle::queue_quit(&app_handle);
                }
            }
        }
        // 系统明暗切换 → Win/Linux 按新主题重选黑/白托盘图标（无 template 自动反色机制）。
        // 经汇流点（回读真值），故主题切换顺带也修正一次可能已漂移的连接态图标。
        #[cfg(all(desktop, not(target_os = "macos")))]
        tauri::WindowEvent::ThemeChanged(_) => {
            reconcile_tray(&app_handle);
        }
        _ => {}
    });
    Ok(())
}

#[cfg(desktop)]
enum PreviousProfile {
    Notice(desktop_profile_transfer::StartupProfileNotice),
    Blocked,
}

#[cfg(desktop)]
fn transfer_blocked(app: &tauri::AppHandle) -> bool {
    app.try_state::<PreviousProfile>()
        .is_some_and(|state| matches!(*state, PreviousProfile::Blocked))
}

#[cfg(desktop)]
fn report_transfer_error(app: &tauri::AppHandle, error: &std::io::Error) {
    use desktop_profile_transfer::startup_block::StartupProfileBlock;
    use i18n::{app_lang, key, t};
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    use tauri_plugin_opener::OpenerExt;

    eprintln!("Polaris profile transfer: {error}");
    app.manage(PreviousProfile::Blocked);
    let lang = app_lang(app);
    let block = StartupProfileBlock::from_error(
        error.kind(),
        || {
            #[cfg(windows)]
            {
                polaris_helper::platform::windows::native_caller::require_non_elevated_process()
                    .is_err()
            }
            #[cfg(not(windows))]
            {
                false
            }
        },
        || desktop_profile_transfer::legacy_profile_source(app),
    );
    let quit = t(lang, key::TRAY_QUIT);
    let buttons = if block.can_open_previous() {
        MessageDialogButtons::OkCancelCustom(t(lang, key::NATIVE_SHOW_PREVIOUS), quit)
    } else {
        MessageDialogButtons::OkCustom(quit)
    };
    let handle = app.clone();
    app.dialog()
        .message(t(lang, block.message_key()))
        .title("Polaris")
        .kind(MessageDialogKind::Error)
        .buttons(buttons)
        .show(move |show| {
            block.finish(
                show,
                |dir| {
                    let _ = handle
                        .opener()
                        .open_path(dir.to_string_lossy(), None::<&str>);
                },
                || handle.exit(1),
            );
        });
}

/// Tauri command 注册表：Polaris IPC channels → `#[tauri::command]`。
///
/// 语法：Tauri 2 的 `generate_handler![]`（与 Tauri 1 一致；插件 API 改了，handler 宏未变）。
/// 命令名 = Rust fn 名（snake_case），前端经 `invoke('proxy_start', { config })` 调用（camelCase 自动转换）。
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // ── Android：平台证书校验器必须**已经**到场（早于本进程的任何一次 HTTPS）──
    //
    // 这一行是接线判据，不是初始化本身：初始化由 `PolarisApplication.onCreate` 经 JNI 打进
    // `android_tls::init_platform_verifier`（进程内最早的应用代码，早于 Activity、早于本函数）。
    // 光有那个函数存在证明不了生产代码走到过它 —— 本行在「reqwest client 还没建、一次 HTTPS 都
    // 还没发」的这一刻断言它确实跑过了，接缝断掉即当场炸并点名补法。
    // 理由（为什么是 panic 而不是 log::error）见 `android_tls::assert_ready_before_any_https`。
    #[cfg(target_os = "android")]
    android_tls::assert_ready_before_any_https();

    // ── C15 CLI 早退 + 启动模式（在起 Tauri GUI 之前）──
    // version/help/headless 早退在 Tauri GUI 初始化之前跑（对齐 上游：早于 requestSingleInstanceLock/whenReady），
    // 避免 headless 环境（SSH/CI 无 DISPLAY）走到 WebKitGTK 初始化崩溃/segfault。
    let args: Vec<String> = std::env::args().collect();
    #[cfg(target_os = "linux")]
    if args.get(1).is_some_and(|arg| arg == deb_removal::CHECK_ARG) {
        std::process::exit(i32::from(
            args.len() != 2 || deb_removal::prepare().is_err(),
        ));
    }
    #[cfg(target_os = "linux")]
    let has_display =
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    #[cfg(not(target_os = "linux"))]
    let has_display = true;
    let arg_hidden = match resolve_startup(&args, has_display) {
        StartupAction::Version => {
            println!("{}", startup::desktop_cli_version_line());
            return;
        }
        StartupAction::Help => {
            print!("{}", cli_help_text());
            return;
        }
        StartupAction::HeadlessExit => {
            eprintln!(
                "Polaris requires a graphical display (no DISPLAY/WAYLAND_DISPLAY found). Start it from a desktop session."
            );
            std::process::exit(1);
        }
        StartupAction::Run { hidden } => hidden,
    };

    run_legacy_host(arg_hidden);
}

/// The current product host owns platform initialization and installed instance admission.
/// Keep the host-free process preflight in run(), before entering this host.
fn run_legacy_host(arg_hidden: bool) {
    // The first Wry process entry owns product assembly. A new Activity is
    // only a client of that owner; it must not register the bridge again.
    #[cfg(target_os = "android")]
    let android_init_permit = match android_product_init::claim() {
        Ok(permit) => permit,
        Err(state) => {
            eprintln!("Android product UI startup already claimed: {state:?}");
            return;
        }
    };

    let ctx = tauri::generate_context!();
    // Clear a legacy language override before AppKit resolves native controls.
    #[cfg(target_os = "macos")]
    let cleared_native_language_override =
        app_language::clear_legacy_override(&ctx.config().identifier);

    // tauri-plugin-single-instance 2.4.3 的 Windows mutex→监听窗之间有 TOCTOU：并发第二实例可在
    // `FindWindowW == null` 时直接穿过插件并完整启动。仅 Windows 在 build 前取一把短生命周期闸门，
    // 插件 setup 完成且官方监听窗已验证后才释放；Linux/macOS 的官方后端不走这条实现。
    #[cfg(target_os = "windows")]
    let single_instance_identifier = ctx.config().identifier.clone();
    #[cfg(target_os = "windows")]
    let single_instance_startup_gate =
        match windows_single_instance::StartupGate::acquire(&single_instance_identifier) {
            Ok(gate) => gate,
            Err(error) => {
                eprintln!("Polaris single-instance startup gate failed: {error}");
                return;
            }
        };

    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.manage(desktop_recall_startup::StartupRecall::default());
    // ── C2 单实例锁 ──
    // **必须第一个注册**：第二次启动的进程要在其它插件初始化前把 argv 交给首实例并自退，避免双开
    // 双核抢 TUN/端口。回调在**已存在的首实例**里触发（不在第二实例里）→ 召回并聚焦主窗，
    // 让「再点一次图标」表现为「把窗拉回前台」。
    //
    // **移动端不注册**（插件也没有 android 实现）。这道锁守的是「第二个**进程**抢 TUN / 本地端口 /
    // 配置文件写」，Android 上有两条**系统级**保证覆盖它：① 应用默认单进程（未声明
    // `android:process`），进程模型由系统持有；② tun fd 由 `VpnService.prepare()` 仲裁，同一时刻
    // 只授权一个应用。等价物是这两条，**不是** `launchMode="singleTask"` —— 后者只保证 Activity
    // 不重复，对「两个进程抢同一份资源」零覆盖（真声明了多进程，singleTask 一样拦不住）。
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
        show_main_window(app);
    }));
    // ── Android 起停核桥（Rust ↔ Kotlin/libbox）──
    // 核在 Android 上是**进程内 `.so`**，起停核不再是 spawn 一个子进程，而是请 `VpnService`
    // 起 libbox。这个插件是那条链在 Rust 侧的唯一入口（句柄进 `android_bridge` 的 `OnceLock`）。
    // **必须在 `run()` 的 builder 链上注册**：`register_android_plugin` 要 `PluginApi`，而它只在
    // Tauri setup 之后才有；ProxyRuntime 在 `AppRuntime::new` 里就造好了，够不着。
    #[cfg(target_os = "android")]
    let builder = builder.plugin(runtime::proxy::android_bridge::init());
    #[cfg(target_os = "android")]
    let builder = builder.plugin(commands::misc::android_backup_picker_plugin());
    #[cfg(target_os = "ios")]
    let builder = builder.plugin(tauri_plugin_polaris_ios::init());
    // 隐私锁系统认证（commands/privacy_auth）。只由 Rust 调用，capabilities 不授予 `biometric:*`。
    #[cfg(any(target_os = "android", target_os = "ios", target_os = "macos"))]
    let builder = builder.plugin(tauri_plugin_biometric::init());
    let builder = builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_os::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_fs::init());
    // 开机自启：autostart 插件无 android 实现，此处整条不注册。Android 上 `autoStart` 的对象换成
    // 「开机自动连接」：`auto_start_set` 的 Android 腿经起停核桥写 Kotlin 标记，开机时由
    // `vpn/BootReceiver.kt` 判准入后起核（`RECEIVE_BOOT_COMPLETED` 是 normal 权限）；系统的
    // always-on VPN 是与之并列的另一条路（配置同样读 `vpn/SystemStart.kt`）。厂商 ROM 的自启管控
    // 可能拦下开机广播 —— 那一条只能真机核。
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_autostart::init(
        MacosLauncher::LaunchAgent,
        Some(vec!["--autostart"]),
    ));
    let app = builder
        // ── 自定义应用图标 scheme（polaris-icon://）──
        //
        // 缓存路由 `c/<file>` 读 `<userData>/icons/` 本地副本（正常渲染零出站，隐私第一性）；
        // 远端路由 `i/<enc-url>` 经传输层单点拉取（URL 面板预览 / 未迁移旧 remote iconUrl，一次性）。
        // 见 `icon_cache` 模块文档。内置 / 解锁图标是随包 SVG，不经此 scheme。
        .register_asynchronous_uri_scheme_protocol(
            icon_cache::ICON_PROXY_SCHEME,
            |ctx, request, responder| {
                icon_cache::handle_scheme_request(
                    ctx.app_handle().clone(),
                    request.uri().clone(),
                    responder,
                );
            },
        )
        // ── mount 健康门的页面事件接线（C 类白屏侦测）──
        //
        // 只用 `Started`（= 新文档开始加载 → 重新武装），**刻意不用 `Finished`**：Windows 上 wry 丢弃了
        // NavigationCompleted 的 IsSuccess/WebErrorStatus（`wry/src/webview2/mod.rs:659-670`），加载失败
        // 照样上报 Finished → 用它判成功会误判。武装的**主**入口在 setup 内（窗口创建即武装），因为
        // macOS/Linux 上加载失败连 Started 都不触发（挂在 didCommitNavigation / LoadEvent::Committed）。
        .on_page_load(|webview, payload| {
            if webview.label() == "main"
                && payload.event() == tauri::webview::PageLoadEvent::Started
            {
                // `PageLoadPayload::url()` 是 Tauri 从启动 WebviewUrl/App 与当前
                // devUrl/资产协议解析出的绝对 URL；只填一次，后续外部导航不得覆盖。
                if let Some(health) = webview.app_handle().try_state::<WindowHealth>() {
                    health.capture_app_url(payload.url().clone());
                }
                window_health::dispatch(webview.app_handle(), MountGateEvent::PageStarted);
                // 导航开始 = 旧 JS 上下文连同它的 stats / logs 页面订阅一起作废，但它已经没机会再发
                // unsubscribe 了。而 registry 按 **webview label** 记账，reload 后 label 仍是
                // "main" → 旧 token 无人退订 → 订阅计数永远 ≥1 → `stop_*_poller` 的计数闸门恒拦 →
                // poller 永久 1s gRPC 轮询、日志 emitter 永续拉环。故在此主动清两类账；新上下文
                // mount 后会按当前页面自行重订。
                // 触发面：白屏自愈 reload / 用户手动刷新 / dev 热重载。
                let owner = webview.app_handle().try_state::<AppRuntime>();
                webview_read_retirement::retire_main_webview_reads(owner.as_deref());
            }
        })
        .setup(move |app| {
            #[cfg(target_os = "linux")]
            observe_linux_gtk_theme();
            // 配置目录：<app_config_dir>/polaris/（对齐 上游 `app.getPath('userData')`）。
            #[cfg(desktop)]
            let app_config_dir = || desktop_profile_transfer::installed_app_config_dir(app.handle());
            #[cfg(all(not(desktop), not(any(target_os = "android", target_os = "ios"))))]
            let app_config_dir = || app.path().app_config_dir();
            #[cfg(desktop)]
            let config_dir = desktop_profile_transfer::startup_config_root(app_config_dir(), |e| {
                log::warn!("app_config_dir 解析失败 {e}，回落 cwd/polaris");
            });
            #[cfg(all(not(desktop), not(any(target_os = "android", target_os = "ios"))))]
            let config_dir = app_config_dir()
                .map(|p| p.join("polaris"))
                .unwrap_or_else(|e| {
                    log::warn!("app_config_dir 解析失败 {e}，回落 cwd/polaris");
                    std::path::PathBuf::from("./polaris")
                });
            #[cfg(target_os = "android")]
            let android_profile = android_product_init::AndroidStartupProfile::from_app_config_dir(
                app.path().app_config_dir(),
                |e| log::warn!("app_config_dir 解析失败 {e}，回落 cwd/polaris"),
            );
            #[cfg(target_os = "android")]
            let config_dir = android_profile.root().to_path_buf();
            #[cfg(desktop)]
            let workspace = match desktop_profile_transfer::prepare_on_start(
                &app.config().identifier,
                config_dir,
                || desktop_profile_transfer::installed_config_dir(app.handle()),
                || app_config_dir().ok(),
            ) {
                Ok(workspace) => {
                    if let Some(notice) = workspace.notice() {
                        app.manage(PreviousProfile::Notice(notice));
                    }
                    workspace
                }
                Err(error) => {
                    // 在创建运行时和默认配置前退出，修复原因后仍可重试。
                    report_transfer_error(app.handle(), &error);
                    return Ok(());
                }
            };
            #[cfg(desktop)]
            let config_dir = workspace.root().to_path_buf();
            // Claim only the admitted desktop setup, never the version/help,
            // prior-profile recovery, or operating-system restart paths.
            #[cfg(desktop)]
            let desktop_runtime_permit = desktop_runtime_init::claim()?;
            #[cfg(target_os = "ios")]
            let config_dir = ios_startup_profile::resolve(
                || app.path().app_config_dir(),
                tauri_plugin_polaris_ios::shared_directory,
                |e| log::warn!("app_config_dir 解析失败 {e}，回落 cwd/polaris"),
                |error| eprintln!("iOS shared container unavailable: {error}"),
            );
            // An elevated launch can create administrator-owned data that the
            // Helper cannot register. Keep the standard path for existing profiles.
            #[cfg(windows)]
            if !config_dir.exists()
                && polaris_helper::platform::windows::native_caller::process_is_elevated()?
            {
                for dir in config_dir.parent().into_iter().chain([config_dir.as_path()]) {
                    if !dir.try_exists()? {
                        polaris_helper::platform::windows::create_profile_entry(dir, true)?;
                    }
                }
            }
            // 确保目录存在（首次启动）。
            let _ = std::fs::create_dir_all(&config_dir);
            // Helper 要求该目录组/他人不可写（helper core_objects::check_owner，同为 linux/macos），
            // 不能随 umask（Ubuntu 默认 0002 → 0775）；已存在的目录同样收紧。
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &config_dir,
                    std::fs::Permissions::from_mode(0o700),
                );
            }
            // 日志 sink 必须最先装：在此之前所有 log::* 都是静默 no-op（`log` 只是门面）。
            logging::init(&config_dir);
            #[cfg(target_os = "android")]
            log::debug!(
                "Android UI bootstrap config root: {:?}",
                android_ui_bootstrap::compare_legacy_config_root(&config_dir)
            );
            log::info!(
                "polaris 启动：config_dir={}, platform={:?}",
                config_dir.display(),
                Platform::current()
            );
            // Windows 旧版 QUIC 防火墙规则是一次性迁移残件，不是每次连接的成立条件。尽早在后台
            // 清理，让 System 模式 enable 只承担注册表事务；stop/restore 仍保留同一清理兜底。
            let quic_cleanup_prewarmed =
                polaris_system_integration::proxy_ops::start_windows_quic_cleanup_prewarm();
            if quic_cleanup_prewarmed {
                log::info!("Windows QUIC 旧规则清理已移入启动预热");
            }
            #[cfg(target_os = "macos")]
            if cleared_native_language_override {
                log::info!("Cleared the legacy Polaris native language override");
            }

            // ── 图形兼容逃生门（D 类合成层白屏自救）──
            // 必须在**首个 webview 创建之前**：各平台 runtime 只在创建 webview 那一刻读 GPU 开关
            // （Linux 环境变量 / Windows WebView2 启动参数）。
            // 读 config.json 原文本而非走 store：此刻 store 尚未装配，且逃生门必须在「配置损坏到 store
            // 都加载不了」时仍能工作。容错第一 —— 任何异常一律回落「默认全开 = 行为不变」。
            let raw_config = graphics_compat::read_config_raw(&config_dir);
            // 硬件加速开关**本进程只定格这一次**：Windows 四个建窗点都经
            // `graphics_compat::webview_additional_browser_args` 读这一份（WebView2 要求同一 data directory 的
            // webview 启动参数完全一致），下面的 U-7 基线与逃生门日志也用它，不再各自拿 raw 另算。
            let hardware_acceleration_disabled =
                graphics_compat::freeze_hardware_acceleration(raw_config.as_deref());
            // ── U-7 判据基线：本次进程**启动时真正读到的**三个值 ──
            // 必须在这里定格，而不是让渲染端拿「上一次保存值」当基线。反例：进程以 hardwareAcceleration=true
            // 起来 → 用户关掉（弹窗，点「稍后」）→ 又打开 ⇒ 若与上次保存值比就再弹一次，可此刻磁盘值已等于
            // 启动值、重启什么都不会变。用户要么白重启一次（**会断代理**），要么学会无视这个弹窗 —— 后者
            // 直接废掉 U-7 的全部价值。
            // 语义方向统一为 `UserConfig` 的「该功能是否开」（与渲染端 `effectiveValue` 同口径），
            // 而非各自判定函数的「是否禁用/是否上特效」，避免两侧各记一次反相。
            app.manage(StartupConfigFlags {
                hardware_acceleration: !hardware_acceleration_disabled,
                window_effects: graphics_compat::should_apply_window_effects(raw_config.as_deref()),
                remember_window_size: config_remember_window_size(raw_config.as_deref()),
            });
            // 图形逃生门：hardwareAcceleration=false → 软件渲染。必须在**首个 webview 创建之前**：Linux 设
            // WebKitGTK 环境变量（建 webview 那一刻才读）；Windows 这里只记日志，`--disable-gpu` 由各建窗点经
            // WebView2 API 下发（环境变量在以管理员身份运行时被 WebView2 忽略）。窗口 vibrancy/Mica 的同一判定在
            // `create_main_window` 内按同源 raw config 重算（特效关时**不** apply，避免与逃生门叠加合成负担）。
            graphics_compat::apply_hardware_acceleration_escape(hardware_acceleration_disabled);

            // ── 配置根目录注入（供无 AppHandle 的自由函数取用）+ 装配运行时 ──
            #[cfg(desktop)]
            let desktop_product = desktop_runtime_permit.start_product(workspace)?;
            #[cfg(desktop)]
            let app_runtime = desktop_product.runtime();
            #[cfg(target_os = "android")]
            let android_product = android_init_permit.start_product(android_profile)?;
            #[cfg(target_os = "android")]
            let app_runtime = android_product.runtime();
            #[cfg(all(not(desktop), not(target_os = "android")))]
            let app_runtime = {
                runtime::core_paths::init_base_dir(config_dir.clone());
                AppRuntime::new(config_dir)?
            };
            let read_saved_config = || {
                app_runtime.config().current().ok().and_then(|raw| {
                    serde_json::from_value::<polaris_config_engine::user_config::UserConfig>(raw).ok()
                })
            };
            let saved_config = raw_config.as_ref().and_then(|_| read_saved_config());
            let root = app_runtime.config().dir();
            // 首次启动播种随包资源。已有配置的当前依赖保留原件，交由重置提示与 Core 检查。
            runtime::geo_seed::seed_builtin_rule_sets_into(
                root,
                "启动",
                &runtime::geo_seed::SeedOptions {
                    network_updated_tags: runtime::geo_seed::network_updated_tags_from_raw(
                        raw_config.as_deref(),
                    ),
                    refresh_out_of_box: true,
                    required_tags: saved_config
                        .as_ref()
                        .map(runtime::geo_seed::required_builtin_rule_tags)
                        .unwrap_or_default(),
                },
            );

            // 把现役内核路径注入 UpdaterRuntime（版本读取的探测目标）。Android / iOS 的内核不是
            // 独立可执行文件，没有可探测的对象。这里只取路径，整文件哈希留给首次起核。
            #[cfg(desktop)]
            let builtin_rule_check_core = match app_runtime.prepare_desktop_startup_core_candidate() {
                Ok(core) => Some(core),
                Err(e) => {
                    log::warn!("未解析到随包内核，版本读取将报未知：{e}");
                    None
                }
            };
            // ── C1 启动期系统代理崩溃恢复 ──
            // 上次若带系统代理退出却未清（崩溃/强杀/panic → marker 残留），早期清掉「仍指向上个已死端口的
            // 系统代理」，防本次启动前用户全网断连。marker 门控：正常 fresh start 无 marker → 零系统调用、
            // 即时返回；只有崩溃恢复路径付 exec 代价。**阻塞**跑在 UI 加载前，确保用户不带残留断网态入场。
            tauri::async_runtime::block_on(app_runtime.proxy.recover_system_proxy_on_startup());
            // ── C4 WARP 待注销队列 drain ──
            // Preserve the current mobile startup order. Desktop starts
            // this background task only after both product owners are installed.
            #[cfg(not(desktop))]
            app_runtime
                .mesh
                .clone()
                .spawn_warp_drain(app_runtime.http.clone());
            // `event:proxyError` 接线：崩溃自愈跑在后台 task（无人 await），失败只能靠事件告知渲染端；
            // 而 `AppHandle` 要到此刻才有 → 运行时「先构造、后接线」（见 ProxyRuntime::error_emitter）。
            // **必须在 manage 之前**：manage 移走所有权后就只能经 State 再借，绕一圈无谓。
            app_runtime.proxy.set_error_emitter(Box::new(
                runtime::proxy::AppHandleProxyErrorEmitter {
                    app: app.handle().clone(),
                },
            ));
            let builtin_rule_check_config = saved_config.or_else(read_saved_config);
            if let Some(config) = builtin_rule_check_config.as_ref() {
                app_runtime.proxy.require_builtin_rule_repair(
                    runtime::geo_seed::missing_required_builtin_rule_tags(
                        config, &root.join("rules"),
                    ),
                );
            }
            #[cfg(mobile)]
            if let Some(config) = builtin_rule_check_config {
                let proxy = app_runtime.proxy.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = proxy.check_builtin_rule_streams_on_open(&config).await;
                });
            }
            let install_window_lifecycle = || {
                app.manage(WindowHealth::new());
                // 退出意图标记（关窗语义分流用），默认 false = 关窗按 hide/兜底走。
                app.manage(QuitState(AtomicBool::new(false)));
                // C16 轻量模式转场标记，默认 false = 非轻量销毁；进轻量前置真，供 ExitRequested 守卫保核。
                app.manage(LightweightState(AtomicBool::new(false)));
                // Desktop carries the restart intent in the committed ExitKind.
                #[cfg(mobile)]
                app.manage(RestartState(AtomicBool::new(false)));
            };
            #[cfg(desktop)]
            desktop_product.publish_to(
                |owner| app.manage(owner),
                |exit_cleanup| {
                    install_window_lifecycle();
                    app.manage(exit_cleanup)
                },
            )?;
            #[cfg(target_os = "android")]
            android_product.publish_to(|owner| app.manage(owner))?;
            #[cfg(all(not(desktop), not(target_os = "android")))]
            let _ = app.manage(app_runtime);
            #[cfg(not(desktop))]
            {
                install_window_lifecycle();
                app.manage(exit_lifecycle::ExitCleanupState::default());
            }
            // A rejected desktop Runtime/exit registration must not start
            // background work for that owner. Reborrow the managed instance.
            #[cfg(desktop)]
            {
                let owner = app.state::<AppRuntime>();
                owner.mesh.clone().spawn_warp_drain(owner.http.clone());
                if let Some(config) = builtin_rule_check_config {
                    let proxy = owner.proxy.clone();
                    tauri::async_runtime::spawn(async move {
                        if proxy.check_builtin_rule_streams_on_open(&config).await.is_some() {
                            return;
                        }
                        if let Some(core) = builtin_rule_check_core {
                            let _ = proxy.check_builtin_rules_on_open(&config, &core).await;
                        }
                    });
                }
            }
            #[cfg(windows)]
            windows_session_end::install(app.handle())?;
            #[cfg(target_os = "linux")]
            linux_session_end::install(app.handle());
            // 托盘运行期状态（自绘浮层去抖 + 轻量重建时的待导航目标；Linux 虽不建浮层仍要后者）。
            app.manage(tray::TrayOverlay::default());
            // 同步托盘 warm 偏好。必须在 TrayOverlay manage 后执行；缺省 true，待托盘创建成功后后台预建。
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            tray::reconcile_overlay_retention(app.handle());

            // ── 订阅自动更新调度器（启动补更 8s + 周期巡检 30min + 代理就绪补更）──
            // 装在 AppRuntime manage 之后（运行期经 State 取 config/proxy/http）。managed 保活；
            // 内部定时器/事件接线为薄壳，决策逻辑纯函数单测覆盖。UI autoUpdate 开关据此生效（否则死装饰）。
            let scheduler =
                std::sync::Arc::new(runtime::subscription_scheduler::SubscriptionScheduler::new());
            scheduler.start(app.handle().clone());
            app.manage(scheduler);

            // ── 规则资源自动更新调度器（启动补更 12s + 周期巡检 30min）──
            // 装法与订阅调度器同构；12s 刻意错开订阅的 8s 启动高峰。UI 的
            // ruleResourceAutoUpdate / ruleResourceUpdateIntervalHours 据此生效（此前零消费者 = 死开关）。
            app.state::<AppRuntime>()
                .rule_resource_scheduler
                .start_then_publish(|scheduler| scheduler.start(app.handle().clone()));

            // ── 周期测速调度器（按订阅的周期，在代理运行期间对其节点发周期来源的测速）──
            // 应用运行时已发布；先安装同一个进程调度器，再用现有宿主启动它。
            let runtime = app.state::<AppRuntime>();
            runtime
                .measurement_scheduler
                .install()
                .start(app.handle().clone());

            // ── 自动轻量模式窗口驻留巡检（隐藏 / 最小化 10 分钟，30s 一拍）──
            // 计时**必须在主进程**：原实现挂在主窗 renderer 里，等于让那个正要被回收的 webview
            // 自己判断自己该不该被回收 —— 隐藏窗的 visibilityState 依平台、定时器又被 WKWebView
            // 节流，mac 上因此两条腿全断（根因见 `idle_lightweight` 头注）。
            // 无需 manage：它不持外部可见状态，句柄只在自己的 task 里。
            idle_lightweight::start(app.handle().clone());

            // ── 记忆窗口大小（#11：config.rememberWindowSize）──
            // **按配置 gate 的运行期插件注册**（`AppHandle::plugin`，tauri 2.11 支持）：开启才注册，
            // 关闭时**完全不注册** → 窗口尺寸行为逐字节保持现状（而不是注册后再想办法让它别生效）。
            // 必须在 `create_main_window` 之前：插件靠 `on_window_ready` 钩子恢复尺寸，窗口建完才注册就赶不上。
            // denylist 排掉全部非主窗（托盘自绘浮层 / 更新 mini 弹窗 / sing-box 面板外链窗）——它们的
            // 尺寸位置由各自逻辑精确控制（浮层要贴托盘图标、弹窗按四态高度自适应），被插件恢复会错位。
            // 移动端无窗口几何可记（Activity 的尺寸/位置由系统、折叠态与分屏决定，应用无从
            // 「恢复」它），插件也无 android 实现 —— 整块不编译。对应的设置项在移动端 UI 上不出现。
            #[cfg(desktop)]
            if config_remember_window_size(raw_config.as_deref()) {
                use tauri_plugin_window_state::StateFlags;
                let plugin = tauri_plugin_window_state::Builder::new()
                    .with_state_flags(StateFlags::SIZE | StateFlags::POSITION)
                    .with_denylist(&[
                        tray::TRAY_LABEL,
                        runtime::update_popup::POPUP_LABEL,
                        // `commands::misc` 里的 DASHBOARD_WINDOW_LABEL 是私有常量，此处按字面同步；
                        // 改那边的 label 需一并改这里（两处都只此一份引用）。
                        "singbox-dashboard",
                    ])
                    .build();
                if let Err(e) = app.handle().plugin(plugin) {
                    log::warn!("window-state 插件注册失败，窗口尺寸不记忆（非致命）：{e}");
                }
            }

            // ── 建主窗（C15 start_hidden）──
            // 建窗全流程（per-platform 窗口铬 / vibrancy·Mica 特效 / 白屏自愈门 / 可见性·关窗事件接线）收在
            // `create_main_window` 一处——供 C16 轻量模式**销毁 webview 后重建**复用（重建与首建逐字节等价）。
            // start_hidden = `--hidden`（argv）或 `config.silentStart`（读原文本，与逃生门同源）：启动即隐藏、
            // 只驻托盘，靠托盘浮层明确入口/原生菜单/Dock 唤出；托盘缺失时 setup 末尾兜底显示（见下方分支）。
            let start_hidden = arg_hidden || config_silent_start(raw_config.as_deref());
            if start_hidden {
                log::info!(
                    "start_hidden 启动（--hidden 或 silentStart）：主窗建成隐藏，靠托盘浮层入口/Dock 唤出"
                );
            }
            create_main_window(app.handle(), start_hidden)?;

            // ── 启动期延迟任务（#9 自动连接 2s / 自动检查更新 5s + #17 内核基线提醒 6s）──
            // 挂在建窗**之后**（对齐 上游 whenReady 内的两个 setTimeout：窗口/服务先就位再连）。
            // 三条腿全 fire-and-forget，任何失败只记日志，绝不阻断启动。
            #[cfg(target_os = "android")]
            runtime::proxy::quick_controls_ready();
            #[cfg(target_os = "ios")]
            runtime::proxy::quick_controls_ready(app.handle());

            runtime::startup_tasks::spawn(app.handle().clone());

            // ── 主窗应用菜单：仅 macOS 交给系统顶栏 ──
            // macOS 系统菜单提供 ⌘Q，并补 Edit 子菜单保住文本框 ⌘Z/⌘X/⌘C/⌘V/⌘A
            //（set_menu 会替换 Tauri 默认 mac 菜单）。Win/Linux 若挂同一棵菜单，GTK/窗口系统会在
            // 自绘主窗内额外生成「Polaris」横栏；故这两个平台根本不创建 app menu，Ctrl+Q 由
            // `AppShell` 复用 `tray_quit` 处理。Linux 原生托盘菜单属于下方 tray 分支，不受此决策影响。
            // 移动端整段不适用：`tauri::menu` 在 mobile 上不存在，而它承载的 ⌘Q / 文件 / 编辑菜单
            // 是桌面键盘语义（Android 的文本编辑上下文菜单由系统 TextView 提供，不经应用装配）。
            #[cfg(desktop)]
            if main_window_menu_owner(Platform::current())
                == MainWindowMenuOwner::NativeApplicationMenu
            {
                use crate::i18n::{app_lang, key, t};
                use tauri::Listener;
                use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
                let h = app.handle();
                let language = app_lang(h);
                let quit = MenuItem::with_id(
                    h,
                    "app_quit",
                    t(language, key::TRAY_QUIT),
                    true,
                    Some("CmdOrCtrl+Q"),
                )?;
                let app_menu = Submenu::with_items(h, "Polaris", true, &[&quit])?;
                let close = PredefinedMenuItem::close_window(
                    h,
                    Some(&t(language, key::NATIVE_CLOSE_WINDOW)),
                )?;
                let file = Submenu::with_items(
                    h,
                    t(language, key::NATIVE_FILE_MENU_TITLE),
                    true,
                    &[&close],
                )?;
                // Muda supplies English labels by default even for its native edit commands.
                // Supply macOS-language titles once and keep their selectors and shortcuts.
                #[cfg(target_os = "macos")]
                let edit_language = i18n::mac_system_lang();
                #[cfg(not(target_os = "macos"))]
                let edit_language = language;
                let edit = Submenu::with_items(
                    h,
                    t(language, key::NATIVE_EDIT_MENU_TITLE),
                    true,
                    &[
                        &PredefinedMenuItem::undo(h, Some(&t(edit_language, key::NATIVE_EDIT_UNDO)))?,
                        &PredefinedMenuItem::redo(h, Some(&t(edit_language, key::NATIVE_EDIT_REDO)))?,
                        &PredefinedMenuItem::separator(h)?,
                        &PredefinedMenuItem::cut(h, Some(&t(edit_language, key::NATIVE_EDIT_CUT)))?,
                        &PredefinedMenuItem::copy(h, Some(&t(edit_language, key::NATIVE_EDIT_COPY)))?,
                        &PredefinedMenuItem::paste(
                            h,
                            Some(&t(edit_language, key::NATIVE_EDIT_PASTE)),
                        )?,
                        &PredefinedMenuItem::select_all(
                            h,
                            Some(&t(edit_language, key::NATIVE_EDIT_SELECT_ALL)),
                        )?,
                    ],
                )?;
                h.set_menu(Menu::with_items(h, &[&app_menu, &file, &edit])?)?;
                h.on_menu_event(|app, event| {
                    if event.id.as_ref() == "app_quit" {
                        exit_lifecycle::queue_quit(app);
                    }
                });
                // Update only Polaris-owned labels on the existing menu and keep its native
                // commands. Dispatch outside config publication, which invokes listeners inline.
                let menu_app = h.clone();
                let menu_language = std::sync::Mutex::new(language);
                let refresh_labels = std::sync::Arc::new(move || -> tauri::Result<()> {
                    let mut previous = menu_language
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let language = app_lang(&menu_app);
                    if *previous != language {
                        quit.set_text(t(language, key::TRAY_QUIT))?;
                        file.set_text(t(language, key::NATIVE_FILE_MENU_TITLE))?;
                        edit.set_text(t(language, key::NATIVE_EDIT_MENU_TITLE))?;
                        close.set_text(t(language, key::NATIVE_CLOSE_WINDOW))?;
                        *previous = language;
                    }
                    Ok(())
                });
                let menu_app = h.clone();
                h.listen_any(crate::events::channel::EVENT_CONFIG_CHANGED, move |_| {
                    let app = menu_app.clone();
                    let refresh_labels = refresh_labels.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Err(error) = app.run_on_main_thread(move || {
                            if let Err(error) = refresh_labels() {
                                log::warn!("Failed to refresh application menu labels: {error}");
                            }
                        }) {
                            log::warn!("Failed to dispatch application menu refresh: {error}");
                        }
                    });
                });
            }

            // ── 系统托盘（mac/win：左/右键统一切换自绘浮层；Linux：完整原生菜单）──
            // conf.trayIcon 已在 setup 前自动建好**单个**托盘（id "main" / 默认图标 tray-off-black.png=断开态空心星+单斜杠 /
            // iconAsTemplate:true=mac 断开态首帧即走系统自适应反色·Win/Linux 忽略 / tooltip）；
            // 此处取回它挂接点击行为与原生菜单，而非再 build 第二个——Tauri 每次 build 各向 OS 推一枚
            // 图标（tray/mod.rs push 非按 id 覆盖），双 build 会出现两枚。
            // `tray_present` 决定关窗语义：托盘在 → hide 收纳；托盘缺失 → 关窗即真退出（不留僵尸）。
            // 移动端无托盘对象（裁定与能力归宿见 `app_tray` 模块文档）：整段装配不编译，
            // `tray_present` 改由同一个谓词给出 —— 不写字面 `false`，是为了让「托盘在不在」
            // 始终只有一个真值源。
            #[cfg(desktop)]
            let handle = app.handle();
            #[cfg(desktop)]
            let tray_present = if let Some(tray) = handle.tray_by_id("main") {
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                use tauri::tray::TrayIconEvent;

                match tray_interaction_mode(Platform::current()) {
                    TrayInteractionMode::NativeMenu => {
                        // Linux AppIndicator 不派发可靠的左右键事件，完整原生菜单是唯一稳定功能面。
                        // 菜单树只由 reconcile_tray_menu 构建，状态/语言变化仍走统一汇流点，setup 不另造副本。
                        #[cfg(not(any(target_os = "macos", windows)))]
                        reconcile_tray_menu(handle);
                        tray.on_menu_event(|app, event| {
                            if let Some(action) = parse_menu_action(event.id.as_ref()) {
                                run_menu_action(app, action);
                            }
                        });
                    }
                    TrayInteractionMode::DirectClicks => {
                        // macOS/Windows 的左/右键必须只归自绘浮层所有。Tauri 没暴露「禁用右键菜单」开关，
                        // 但底层在 menu=None 时不会弹 NSMenu/HMENU，右键事件仍照常派发；同时关闭 mac 默认的
                        // 左键菜单行为。两步都做，避免未来配置误挂菜单后重新抢走事件。
                        if let Err(e) = tray.set_menu(None::<tauri::menu::Menu<tauri::Wry>>) {
                            log::warn!("移除非 Linux 托盘原生菜单失败（自绘浮层可能被抢占）：{e}");
                        }
                        if let Err(e) = tray.set_show_menu_on_left_click(false) {
                            log::warn!("关闭托盘左键原生菜单失败（自绘浮层点击可能被抢占）：{e}");
                        }
                    }
                }

                // macOS/Windows：左键、右键（mac 双指辅助点按同样归为 Right）抬起都
                // toggle 自绘浮层，不再把托盘图标点击解读为突然唤出主窗。主窗只由浮层里的明确入口唤出。
                // `rect` 是图标真实屏幕矩形，用于浮层定位。
                //
                // 「拖动托盘图标 → 浮层跟隐藏」为何不在此接：`TrayIconEvent` 只有 Click/DoubleClick/Enter/
                // Move/Leave，**无专门的拖动事件**；Move/Leave 在**普通 hover**（鼠标从图标移到浮层）时也照
                // 触发，且不带按钮状态无法区分「拖动」与「划过」→ 拿来 hide 会误关浮层。故不接（避免又一个
                // 不可靠通道）。点窗外的隐藏由浮层 `Focused(false)` 覆盖（见 tray::window::build_overlay）；「mac 上
                // Cmd 拖动菜单栏图标时浮层是否失焦」本机（Linux）验不了 → 列入真机待验（见 review-queue）。
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                tray.on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button,
                        button_state,
                        rect,
                        ..
                    } = event
                    {
                        if tray_click_toggles_overlay(
                            Platform::current(),
                            button,
                            button_state,
                        ) {
                            crate::tray::toggle_overlay(tray.app_handle(), Some(rect));
                        }
                    }
                });

                // ── 托盘图标 + Linux 原生菜单随状态刷新（图标四态见 set_tray_state）──
                // 全部驱动源收敛到 `reconcile_tray` 这一个叫醒入口（内部两个汇流点各自回读真值 + 幂等短路，
                // 不信事件携带的布尔）——见 `reconcile_tray_icon` / `wire_tray_icon_sync` 的文档：此前只订
                // STARTED/STOPPED 并传字面量，崩溃腿（只发 ERROR）与零 emit 腿（restart 失败 / updater 停核 /
                // 休眠唤醒）会把图标永久卡在实心，必须等用户下一次手动启停才回正。
                //
                // 三个入口：① setup 初始化一次；② 起核在飞边沿、代理终态及 CONFIG_CHANGED
                // （后者喂菜单的勾选与语言）；③ 30s 自愈轮询（兜未知缺口，
                // 对齐主窗 App.tsx:210-213 的同款网）。
                {
                    use tauri::Listener;

                    fn queue_tray_reconcile(app: &tauri::AppHandle, refresh_retention: bool) {
                        // Tauri invokes Rust listeners inline, while lifecycle publication
                        // may still hold its generation fence. Hop out before dispatching
                        // so even an event from the UI thread cannot refresh the tray inline.
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let callback_app = app.clone();
                            if let Err(error) = app.run_on_main_thread(move || {
                                #[cfg(any(target_os = "macos", target_os = "windows"))]
                                if refresh_retention {
                                    crate::tray::reconcile_overlay_retention(&callback_app);
                                }
                                #[cfg(not(any(target_os = "macos", target_os = "windows")))]
                                let _ = refresh_retention;
                                reconcile_tray(&callback_app);
                            }) {
                                log::warn!("托盘刷新投递主线程失败：{error}");
                            }
                        });
                    }

                    // macOS 菜单栏位置持久化（#313b）：给 NSStatusItem 钉 autosaveName。
                    // 必须在托盘已存在之后、且**只做一次** —— 放这里而不是 `reconcile_tray` 里面，
                    // 因为那两个汇流点挂着 30s 自愈轮询与状态事件，每次都重设是纯浪费；
                    // 而这个属性一旦设上就跟着 NSStatusItem 活到进程退出，没有被谁改回去的路径。
                    crate::tray::pin_tray_autosave_name(handle);
                    reconcile_tray(handle);
                    wire_tray_icon_sync(
                        // `listen_any` 捕获 `emit` 广播（不限 target），任何发射点都触发。
                        |ev| {
                            let h = handle.clone();
                            handle.listen_any(ev, move |_| {
                                // 只在配置变更事件同步 warm 偏好；不能放进下面 30s 自愈轮询，否则会不断
                                // 重排隐藏回收计时器。其它托盘视觉/菜单仍统一走 reconcile_tray。
                                queue_tray_reconcile(
                                    &h,
                                    ev == crate::events::channel::EVENT_CONFIG_CHANGED,
                                );
                            });
                        },
                        |every| {
                            let h = handle.clone();
                            // 常驻自愈任务：随 app 生命周期存活（无退出信号——进程退出即随之消亡）。
                            tauri::async_runtime::spawn(async move {
                                loop {
                                    tokio::time::sleep(every).await;
                                    queue_tray_reconcile(&h, false);
                                }
                            });
                        },
                    );
                }
                true
            } else {
                log::warn!(
                    "系统托盘未创建（conf.trayIcon 缺失 / StatusNotifier 或 appindicator 不可用）"
                );
                false
            };
            #[cfg(mobile)]
            let tray_present = crate::tray::tray_present(app.handle());

            // 默认 warm：托盘锚点存在后立即后台预建 hidden renderer，ready 后仍不展示/不抢焦点，首次点击
            // 直接热开；用户关掉 `keepTrayMenuWarm` 才恢复首次按需冷建 + 隐藏 2 分钟后回收。偏好与主窗口
            // 轻量模式完全独立。Linux 的点击归原生菜单所有，不创建这块 WebView。
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if tray_present {
                tray::prewarm_overlay_if_enabled(app.handle());
            }

            // C15：start_hidden 但托盘缺失（Linux 无 StatusNotifier）→ 无唤出锚点，**必须**显示主窗，否则
            // 窗口永远隐藏且无处唤起 = 死界面。托盘在则保持隐藏（靠主激活/原生菜单/dock 唤出）。窗口可见性 → stats
            // 门控 + 关窗语义的接线已在 `create_main_window::on_window_event`（首建/重建同一处）。
            if start_hidden && !tray_present {
                log::info!("start_hidden 但托盘缺失 → 显示主窗（无隐藏唤出锚点，否则死界面）");
                // 走 `show_main_window` 而非直接 show：与托盘/dock 唤出同一条上屏时机判定（内容没就绪
                // 就等 `renderer:ready`），别在这条兜底腿上把空窗漏出去。窗此刻必存在，不会触发重建腿。
                show_main_window(app.handle());
            } else if start_hidden {
                // 有托盘唤出锚点时才进入真正的「只驻托盘」形态；否则上方兜底必须保留 Dock。
                set_macos_dock_visible(app.handle(), false);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // ── 配置类（config:get/save/setValue/updateMode + privacy）──
            config_get,
            config_save,
            config_patch,
            config_set_takeover,
            config_mutate_entities,
            config_classify_staged,
            config_set_staged_pending,
            // Both tray surfaces use the same authoritatively planned mode edit.
            config_update_mode,
            config_set_value,
            config_get_privacy_mode,
            config_set_privacy_mode,
            privacy_has_password,
            privacy_set_password,
            privacy_unlock,
            privacy_auth_method,
            privacy_authenticate,
            privacy_touch,
            privacy_open_lock_settings,
            // ── 节点类（server:add/update/delete/deleteBatch/switch/generateUrl）──
            server_add,
            server_add_bulk,
            server_update,
            server_delete,
            server_delete_batch,
            server_switch,
            server_identity_conflicts,
            server_identity_repair,
            server_generate_url,
            tailcat_keypair,
            // ── mesh 节点（warp + tailscale）──
            warp_register,
            warp_deregister,
            warp_apply_license,
            tailscale_login,
            tailscale_login_prepare,
            tailscale_login_progress,
            tailscale_login_cancel,
            tailscale_logout,
            tailscale_state_exists,
            // 桌面「多 VPN 兼容」批（origin/main 69771f0/7c869ac）新增的四条只读报告命令。
            // 它们在 main 那侧是加进 `main.rs` 的注册表的，而移动端这条线已把整份装配下沉到
            // 本文件 —— 三方合并搬不动跨文件的搬迁，故在此手工补齐。漏补的形态是运行期
            // "command not found"，编译期一声不吭。
            tun_exclusion_preview,
            dns_takeover_report,
            tunnel_conflict_report,
            endpoint_force_route_report,
            mesh_route_report,
            tailscale_get_status,
            // ── OpenConnect / OpenVPN rc.2 原生状态与认证 ──
            vpn_get_status,
            // 系统 VPN 授权状态（移动端；桌面恒 `unknown`，那里没有这个对象）
            openconnect_submit_auth_form,
            openconnect_submit_auth_browser,
            openconnect_cancel_auth,
            openvpn_submit_challenge,
            openvpn_cancel_challenge,
            // ── Taildrop 收件箱（sing-box 1.14.0-beta.15）──────────────────────
            taildrop_list,
            taildrop_mark_read,
            taildrop_delete,
            taildrop_cancel,
            taildrop_send,
            taildrop_tasks,
            taildrop_task_cancel,
            taildrop_save,
            // ── 代理控制（proxy:start/stop/getStatus + pending + connections）──
            proxy_start,
            proxy_stop,
            proxy_remove_ios_vpn_profile,
            proxy_get_status,
            proxy_get_pending_changes,
            proxy_revert_saved_settings,
            proxy_apply_pending_changes,
            proxy_runtime_apply_status,
            kernel_probe_outbound,
            connections_close,
            connections_close_all,
            system_proxy_disable,
            system_proxy_get_status,
            // ── 订阅（原子 create/update/delete/updateServers/preview + localImport）──
            subscription_update,
            subscription_delete,
            subscription_update_servers,
            subscription_preview,
            subscription_user_agent_info,
            subscription_create_start,
            subscription_create_status,
            subscription_create_list,
            subscription_create_cancel,
            local_import_parse,
            local_import_pick_file,
            // ── 路由规则（rules:add/update/delete/reorder）──
            rules_add,
            rules_preview_regex,
            rules_validate_regex,
            rules_update,
            rules_delete,
            rules_reorder,
            // ── 网络场景：本机解析后的探测源（只读；场景写入走 config_patch）──
            network_profile_resolved_sources,
            network_profile_request_wifi_permission,
            network_profile_wifi_choices,
            network_profile_builtin_dhcp_status,
            // ── 应用分流预设（内置表 Rust SoT 下发）──
            app_presets_list,
            // ── 自定义应用图标缓存（设定即下载到 userData，渲染零出站）──
            cache_app_icon,
            // ── 规则资源（ruleResources:*）──
            rule_resources_list,
            rule_resources_download,
            rule_resources_redownload,
            rule_resources_cancel,
            rule_resources_delete,
            rule_resources_get_catalog,
            rule_resources_refresh_catalog,
            rule_resources_get_cached_catalog,
            rule_resources_update_all,
            rule_resources_reset_builtin,
            rule_resources_update_builtin,
            rule_resources_icon_galleries,
            rule_resources_refresh_icon_galleries,
            // ── stats 订阅（stats:subscribe/unsubscribe）──
            stats_subscribe,
            stats_unsubscribe,
            stats_project_topology,
            stats_closed_clear,
            // ── 系统能力（system:listProcesses）──
            system_list_processes,
            system_list_network_interfaces,
            coex_readonly_snapshot,
            coex_runtime_get_state,
            coex_runtime_refresh,
            // Android 专属：进程名选择器在 Android 上的对应物（applicationId）。
            system_list_installed_apps,
            // Android 专属：系统自动备份开关（PolarisBackupAgent 的运行期闸门，默认关）。
            system_backup_set,
            system_backup_get_status,
            // ── helper（helper:getStatus/install/uninstall）──
            helper_get_status,
            helper_install,
            helper_uninstall,
            // ── 解锁检测（unlock:run/get）──
            unlock_run,
            unlock_get,
            manual_network_check,
            manual_network_check_cancel,
            // ── 测速（server:speedTest）──
            server_speed_test,
            server_speed_test_stop,
            speed_test_schedule_status,
            speed_test_result_snapshot,
            // ── 自动选择（意图 / 立即切换 / 状态）──
            auto_select_enable,
            auto_select_set_enabled,
            auto_select_disable,
            auto_select_switch_now,
            auto_select_status,
            // ── 更新（version + app update）与内核信息 ──
            version_get_info,
            update_check,
            update_ios_source,
            update_clear_portable_handoff,
            update_download,
            // 更新卡重挂载后回读最后一帧进度（切页/窗口重建后不再退回 idle）。
            update_get_progress,
            update_install,
            update_request_install_permission,
            update_skip,
            // D14：IPC 通道 update:openReleases 已随 D12 从前端退役，但本命令仍被
            // updater/app_update.rs 的 PopupAction::ViewLog / ManualDownload 分支直接 Rust 内部
            // 调用 → 不删，保留注册。
            update_open_releases,
            update_popup_action,
            update_popup_show,
            core_get_version_info,
            app_uninstall_all,
            // ── 窗口控制（window:* + app + renderer/fatal）──
            window_minimize,
            window_maximize_toggle,
            window_close,
            window_is_maximized,
            mobile_screen_orientation,
            mobile_set_tab_navigation,
            mobile_set_privacy_shield,
            app_restart,
            app_startup_config_flags,
            app_take_clean_exit_flag,
            // ── 托盘自绘浮层（独立窗口生命周期 + 显示主窗 + 退出）──
            tray::tray_renderer_ready,
            tray::tray_resize,
            tray::tray_hide,
            tray::tray_show_main,
            tray::tray_take_pending_screen,
            tray::tray_quit,
            tray::tray_enter_lightweight,
            tray::tray_check_update,
            renderer_ready,
            fatal_retry,
            // ── 杂项（logs/shell/singbox-dashboard/backup/diagnostic/autostart/ipinfo）──
            logs_get,
            logs_search,
            logs_unsubscribe,
            logs_clear,
            logs_runtime_level,
            logs_diagnostic_state,
            logs_set_diagnostic,
            logs_export,
            logs_open_dir,
            logs_legacy_info,
            logs_archive_legacy,
            logs_delete_legacy,
            shell_open_external,
            open_singbox_dashboard,
            refresh_singbox_dashboard,
            get_singbox_dashboard_connection,
            backup_export,
            backup_import_pick,
            backup_import_apply,
            backup_get_info,
            diagnostic_export,
            auto_start_set,
            auto_start_get_status,
            ipinfo_get,
            // ── 主窗白屏自愈（mount 健康门 / 终局页重试 / renderer 日志转发）──
            // 注：renderer_ready / fatal_retry 已在上方「窗口控制」段注册，此处不重复列。
            renderer_log
        ])
        .build(ctx)
        .expect("error while building Polaris");

    #[cfg(target_os = "windows")]
    {
        if let Err(error) = windows_single_instance::verify_listener(&single_instance_identifier) {
            eprintln!("Polaris single-instance listener verification failed: {error}");
            drop(app);
            return;
        }
        drop(single_instance_startup_gate);
    }

    // RunEvent 循环：记录面板关闭意图、处理 macOS Dock 图标重开，并在进程退出时清理网络状态。
    #[cfg(target_os = "linux")]
    deb_removal::listen(app.handle());
    // 系统可以先开新界面、再关旧界面（覆盖安装后马上打开）。旧主窗收完之前先记着。
    #[cfg(target_os = "android")]
    let mut reopen = false;
    app.run(move |app_handle, event| match event {
        #[cfg(desktop)]
        tauri::RunEvent::Ready => {
            // Tauri sends Ready only after its setup hook has returned. An
            // acknowledged launch must not reveal a blocked profile or make
            // a new owner if the three setup states were not published.
            let installed_owner = !transfer_blocked(app_handle)
                && app_handle.try_state::<AppRuntime>().is_some()
                && app_handle.try_state::<WindowHealth>().is_some()
                && app_handle.try_state::<exit_lifecycle::ExitCleanupState>().is_some();
            if app_handle
                .state::<desktop_recall_startup::StartupRecall>()
                .finish(installed_owner)
            {
                show_main_window(app_handle);
            }
        }
        // 迁移未完成时仅有原生提示，尚未注册退出协调器，也没有运行中的内核。
        #[cfg(desktop)]
        tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            if transfer_blocked(app_handle) => {
                #[cfg(target_os = "linux")]
                if matches!(event, tauri::RunEvent::Exit) {
                    linux_gtk_theme::stop();
                }
            }
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { .. },
            ..
        } if label == commands::misc::DASHBOARD_WINDOW_LABEL => {
            commands::misc::observe_singbox_dashboard_close();
        }
        // Android onResume / iOS willEnterForeground；iOS 仅唤醒新鲜 UIKit active 查询，不能据此准入。
        #[cfg(mobile)]
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Resumed,
            ..
        } if label == "main" => {
            #[cfg(target_os = "ios")]
            if let Some(state) = app_handle.try_state::<AppRuntime>() {
                state.proxy.spawn_ios_api_recovery();
            }
            if let Some(scheduler) = app_handle
                .try_state::<AppRuntime>()
                .and_then(|runtime| runtime.inner().rule_resource_scheduler.get())
            {
                scheduler.on_resume(app_handle.clone());
            }
            #[cfg(target_os = "android")]
            android_product_init::measurement_lifecycle(
                android_product_init::MeasurementLifecycle::Resumed,
            );
            #[cfg(target_os = "ios")]
            if let Some(scheduler) = app_handle
                .try_state::<AppRuntime>()
                .and_then(|runtime| runtime.inner().measurement_scheduler.get())
            {
                scheduler.on_resumed();
            }
        }
        // Android onPause / iOS willResignActive：周期测速不在后台继续，在飞的一轮立即取消。
        #[cfg(mobile)]
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Suspended,
            ..
        } if label == "main" => {
            #[cfg(target_os = "ios")]
            if let Some(stats) = app_handle.try_state::<runtime::stats::StatsRelay>() {
                stats.set_ios_stats_foreground(false);
            }
            #[cfg(target_os = "ios")]
            {
                let state = app_handle.state::<AppRuntime>();
                let config = std::sync::Arc::clone(&state.config);
                let proxy = std::sync::Arc::clone(&state.proxy);
                let scheduler = state.measurement_scheduler.get().cloned();
                tauri::async_runtime::spawn_blocking(move || {
                    runtime::measurement_ledger::relaunch::save_from_owners(
                        &config,
                        &proxy,
                        scheduler.as_deref(),
                    );
                });
            }
            #[cfg(target_os = "android")]
            android_product_init::measurement_lifecycle(
                android_product_init::MeasurementLifecycle::Suspended,
            );
            #[cfg(target_os = "ios")]
            if let Some(scheduler) = app_handle
                .try_state::<AppRuntime>()
                .and_then(|runtime| runtime.inner().measurement_scheduler.get())
            {
                scheduler.on_suspended();
            }
        }
        // macOS：点 dock 图标（NSApplicationDelegate applicationShouldHandleReopen）→ RunEvent::Reopen。
        // 主窗关闭进入轻量驻留后，Dock 重开是 macOS 上召回/重建窗口的路径；Windows 靠任务栏
        // 或托盘浮层的明确入口，Linux 靠原生菜单「显示」。show_main_window 会按存在性选择呈现或重建。
        // Reopen 是 **macOS-only** 的 RunEvent 变体 → cfg 门控该 arm；Linux/Windows 上 cargo check 覆盖
        // 不到它（需 mac 编译验证）。
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => show_main_window(app_handle),
        // C16 转场先早退；真实退出请求先 veto 再异步准备，成功持 Ready 重新发出退出。
        // 已提交请求只放行，避免 app.exit → ExitRequested 再排队的循环。
        tauri::RunEvent::ExitRequested { api, .. } => {
            if matches!(
                exit_lifecycle::exit_requested_action(app_handle),
                exit_lifecycle::ExitRequestedAction::PreserveLightweight
            ) {
                api.prevent_exit();
                return;
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if !exit_lifecycle::exit_is_committed(app_handle) {
                api.prevent_exit();
                exit_lifecycle::queue_quit(app_handle);
            }
            // 从最近任务划掉只关界面：连接还在就留住进程，VPN 服务与内核都在本进程里。
            #[cfg(target_os = "android")]
            if std::mem::take(&mut reopen) {
                api.prevent_exit();
                reopen_main_window(app_handle);
            } else if exit_lifecycle::connection_active(app_handle) {
                api.prevent_exit();
            } else {
                exit_lifecycle::run_android_exit_once(app_handle);
            }
        }
        // 进程还在、界面已关，用户再次打开 App。
        #[cfg(target_os = "android")]
        tauri::RunEvent::ActivityRequested { .. } => {
            reopen = app_handle.get_webview_window("main").is_some();
            if !reopen {
                reopen_main_window(app_handle);
            }
        }
        // 平台直接终止无法 veto；只 best effort，未确认关闭绝不写 clean marker。
        tauri::RunEvent::Exit => {
            #[cfg(target_os = "linux")]
            linux_gtk_theme::stop();
            if let Some(runtime) = app_handle.try_state::<AppRuntime>() {
                runtime.unlock.shutdown_events();
            }
            exit_lifecycle::final_exit_best_effort(app_handle);
            #[cfg(windows)]
            windows_session_end::destroy(app_handle);
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests;

/// Explicit acceptance-only carrier; absent from default and release builds.
#[cfg(desktop)]
#[cfg(feature = "native-production-verification")]
#[cfg(debug_assertions)]
pub async fn run_native_production_verification(case: &str) -> Result<(), String> {
    runtime::proxy::native_verification::run_case(case).await
}

/// Closed ordinary preparation/retention holder; never installs or authorizes a provider.
#[cfg(desktop)]
#[cfg(feature = "native-production-verification")]
#[cfg(debug_assertions)]
pub fn hold_native_production_verification_session() -> Result<(), String> {
    runtime::proxy::native_verification::hold_session()
}
