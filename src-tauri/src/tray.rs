//! 托盘上下文自定义 HTML 浮层（`.tray-menu` 原型的独立 WebviewWindow 宿主）。
//!
//! macOS/Windows 以它替代原生上下文菜单：托盘左键或右键（macOS 双指辅助点按归为右键）都弹出/收起这个
//! 独立窗口渲染的自绘浮层（连接状态卡 + 断开/连接 + 节点切换 + 模式 + 打开主窗 + 退出）。
//! 主窗只由浮层内的明确入口唤出。Linux AppIndicator 不派发可靠点击事件，仍由 `lib.rs` 保留完整原生菜单兜底。
//!
//! # 窗口形态（对齐 `runtime::update_popup` 的独立 mini 窗模式）
//!
//! - 独立 `label`（[`TRAY_LABEL`]）+ 独立页面入口（`tray.html`），**不复用主窗 `index.html`**——
//!   否则整个 React 主应用（i18n/路由/全部 provider）会挂进这个小浮层，且主窗白屏自愈门
//!   （`window_health.rs` 只认 `label=="main"`）会对着浮层误判。
//! - frameless（`decorations:false`）+ `always_on_top` + `skip_taskbar` + 不可 resize + 初始 hidden。
//! - macOS/Windows 透明浮层（圆角 + 1px 边框，贴菜单栏空隙；无箭头、无系统阴影）。Linux 不构建浮层 WebView。
//!
//! # 生命周期
//!
//! `keepTrayMenuWarm` 开启时，托盘创建完成后即在后台排队 `window::build_overlay`，renderer-ready 前始终
//! hidden；因此首次点击也只需定位+显示+聚焦。关闭 warm 时仍由首次点击登记展示意图并跳出事件帧，
//! 随后按需冷建（再点=隐藏）→
//! 点窗外/切他 app 收起：Rust `Focused(false)` + DOM `window.blur`→`tray_hide` **双路** dismiss（后者
//! 经 `initialization_script` 注入，兜 mac 上次级窗 Focused 递送不可靠，见 `window::TRAY_BLUR_DISMISS_JS`）。
//! `keepTrayMenuWarm` 默认开启：日常隐藏只收起、不自动回收，换取后续点击热开；用户关闭后，隐藏超过
//! `window::TRAY_IDLE_RECLAIM_SECS` 才销毁 WebView。此偏好与主窗口 `autoLightweightMode` 完全独立：主窗进入
//! 轻量态只释放主 WebView，不替用户改变托盘 renderer 的驻留选择。
//!
//! # 与主进程的契约（专用 command 均薄封装，供浮层 React 端 invoke）
//!
//! - [`tray_renderer_ready`]：React 首次 commit 后携冷建代次回执，只有当前代 renderer 可触发展示。
//! - [`tray_resize`]：浮层量出内容高度后回报 → 主进程设窗高（宽固定）并重定位（自适应高）。
//! - [`tray_hide`]：连接/断开/切节点后收起浮层（原生菜单选项即关的等价）。
//! - [`tray_show_main`]：显示主窗（打开主窗口/在主窗口管理）——复用 `crate::show_main_window`。
//! - [`tray_quit`]：置 `QuitState` + `app.exit(0)`——与 `lib.rs` 托盘/菜单「退出」路径逐字节相同。

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Mutex;
use std::time::Instant;

use polaris_system_integration::tray_overlay::main_window::PendingTrayMainDestination;

mod commands;
mod lifecycle;
mod model;
#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
mod placement;
mod platform;
mod transition;
mod window;

// 整体 glob 再导出：8 个 `#[tauri::command]` 各自还带 `__cmd__*` / `__tauri_command_name_*` 两个
// 包装宏，而 `lib.rs` 的 `generate_handler![tray::tray_*]` 是**按路径**取包装宏的（`tauri-macros`
// 的 `Handler::parse` 只替换路径末段）⇒ 逐项具名再导出会漏掉 16 个宏名。glob 与 `commands.rs`
// 顶层项一一对应。
pub use commands::*;
use lifecycle::OverlayLifecycle;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use lifecycle::OverlayOpenProbe;
pub(crate) use model::native_window_appearance;
// `tray` 是私有 mod，无消费者的 `pub use` 在 `-D warnings` 下是死导入红——同 `TRAY_AUTOSAVE_NAME`。
pub use model::{
    apply_fake_ip_tun_entry, native_dark, native_theme_override, surface_color, theme_boot_script,
    ui_theme, window_bg_color,
};
#[cfg(desktop)]
pub use model::{
    resolve_tray_state, tooltip_text, TrayState, ROUTING_MODES, TAKEOVER_KINDS,
};
#[cfg(all(desktop, any(test, not(any(target_os = "macos", windows)))))]
pub use model::{routing_key, takeover_key};
#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
use placement::PhysicalRect;
// `TRAY_AUTOSAVE_NAME`（macOS 专属 `pub const`）**不在**门面再导出：全仓零消费点（唯一真实用法
// 在 `platform::pin_tray_autosave_name` 自己体内，守卫 `tray_autosave_name_is_frozen` 走的是
// `module_code("tray")` 源码取材而非符号路径）。加一行无消费者的 `pub use` 会在 **macOS 上**触发
// `-D warnings` 的 unused_imports——本机 Linux 与 win-gnu 两条腿都看不见（R6 盲区）。
#[cfg(desktop)]
pub use platform::pin_tray_autosave_name;
pub(crate) use transition::enter_lightweight_transition;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub use window::toggle_overlay;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) use window::{prewarm_overlay_if_enabled, reconcile_overlay_retention};

// ── 托盘原生文案（Linux 原生菜单 + 三平台 tooltip）────────────────────────────────
//
// 浮层（webview）文案走前端 `labels.ts`（`i18n/auxiliary.ts` 的键查找，`locales/auxiliary/*.json` 的 `tray.*`）；
// **原生**托盘图标 tooltip 与 Linux 兜底菜单在 Rust 侧构建，前端 i18n 够不着 —— 故本模块经
// [`crate::i18n`] 读**同一批 `tray.*` 键**：同一个字符串，两个入口想分叉都分叉不了
// （此前靠一句「文案与浮层逐字一致」的散文约束守着）。语言真值源同为 `config.language`，
// 见 [`crate::i18n::app_lang`]。
//
// 2026-07-31 之前这里是一张 zh/en **二态**表（旧 `TrayLang` + `native_menu_*` 一族）：产品出
// 5 语种，俄语 / 波斯语 / 繁中用户的原生菜单与 tooltip 一律落英文（繁中还落简体的对立面——英文）。
// 现已随 [`crate::i18n::Lang`] 五语齐备，那一族常量包装函数随之删除：它们每个只是
// `match lang { Zh => "…", En => "…" }`，改成键查找后再留一层转发没有信息量，
// 调用点直接写 `i18n::t(lang, key::TRAY_X)` 反而让「这条文案是哪个键」在现场可见。

// ── 托盘四态（图标 / tooltip / 浮层状态点共用的单一状态轴）──────────────────────
//
// 此前托盘只有 `connected: bool` 二态（`main.rs::set_tray_connected`），对齐 上游
// `TrayManager.ts:54` 的 `TrayIconState = 'idle' | 'connected' | 'connecting'` 缺一态；且 上游的
// `TrayMenuData.hasError`（`TrayManager.ts:58/265`）在 Polaris 侧完全没有对应物 —— `main.rs` 收到
// `EVENT_PROXY_ERROR` 只是叫醒汇流点，汇流点回读 `running=false` ⇒ **崩溃与用户主动断开在托盘上完全同形**。
// 本枚举把两个缺口一次补齐：起核中可见反馈、异常终态可辨。

/// 浮层窗 label（Tauri 内唯一；主窗为 `"main"`，更新弹窗为 `"update-popup"`）。
pub const TRAY_LABEL: &str = "tray";

/// **系统托盘是否在场** —— 「有没有一个能唤出主窗的常驻锚点」这个谓词的唯一出口。
///
/// 桌面：向 Tauri 查 conf 声明的那枚托盘（id `"main"`）。它可能整体缺席（Linux 无
/// StatusNotifier / appindicator 不可用），关窗语义（`CloseRequested` → 收纳还是真退出）、
/// C16 轻量守卫、浮层预热三处都据此分流。
///
/// 移动端：**恒 false**。Android/iOS 的状态栏里没有「常驻可点图标」这种对象 —— 最接近的
/// 前台服务通知是通知栏里的一条记录，不是可挂点击与菜单的宿主（能力上的对应物见
/// `app_tray` 模块文档的裁定表）。恒 false 让全部调用点各自落进它们**既有**的「没有托盘
/// 锚点」分支：关窗即真退出、不进轻量驻留、不预热浮层 —— 语义正确且零新增分支。
///
/// [不选「每个调用点各写一处 `#[cfg(desktop)]`」：那是把同一个谓词散成五份，桌面侧的行为
///  等价性此后要靠人逐处比对；收成一个函数后 `cfg(desktop)` 分支体逐字节还是原来那一句]
#[cfg(desktop)]
pub(crate) fn tray_present(app: &tauri::AppHandle) -> bool {
    // `tray_by_id` 是 `AppHandle` 的固有方法，不经 `Manager` trait —— 不需要额外 use。
    app.tray_by_id("main").is_some()
}

/// 见 [`tray_present`] 的 `cfg(desktop)` 孪生体：移动端无托盘对象，恒 false。
#[cfg(mobile)]
pub(crate) fn tray_present(_app: &tauri::AppHandle) -> bool {
    false
}

/// 浮层运行期状态（app-managed）：记录最近一次隐藏时刻（供 [`toggle_overlay`] 去抖）+ 最近一次
/// 托盘图标屏幕矩形（供 [`reposition`](placement::reposition) 对齐图标；[`tray_resize`] 改高后重定位也复用它）。
pub struct TrayOverlay {
    last_hidden: Mutex<Option<Instant>>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    anchor: Mutex<Option<PhysicalRect>>,
    lifecycle: Mutex<OverlayLifecycle>,
    /// 点击到 renderer-ready / show 的真机时延探针。只记录运行期指标，不参与状态机判定。
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    open_probe: Mutex<Option<OverlayOpenProbe>>,
    /// A1「打开设置」的**首帧种子腿**：主窗已被 C16 轻量模式销毁时，目标屏存在这里，等
    /// `create_main_window` 重建时注入首帧脚本（事件腿此刻必丢，见 [`tray_show_main`]）。
    /// 保留已登记的类型化目标，只有事件/首帧/IPC 出口才转为线名。
    pending_screen: PendingTrayMainDestination,
    /// 隐藏回收任务代次：每次 show/hide/destroy 都递增，过期任务只在代次仍匹配时销毁窗口。
    reclaim_generation: AtomicU64,
    /// `config.keepTrayMenuWarm` 的运行期镜像。只由启动同步与 CONFIG_CHANGED 事件更新；hide 热路径
    /// 直接读原子值，不为一次菜单收起克隆整份配置。
    keep_warm: AtomicBool,
    /// mac 全局鼠标监听器（NSEvent global monitor）句柄的**原始指针地址**（defect#3/W32）。存 `usize`
    /// 而非 `Retained<AnyObject>`：后者 `!Send`，进不了 Tauri app-managed state（要求 `Send + Sync`）；
    /// monitor 仅在主线程 add/remove，跨线程只传指针地址是安全的。`None` = 未装。
    /// 见 `platform::install_mouse_monitor` / [`remove_mouse_monitor`](platform::remove_mouse_monitor)。
    #[cfg(target_os = "macos")]
    mouse_monitor: Mutex<Option<usize>>,
}

impl Default for TrayOverlay {
    fn default() -> Self {
        Self {
            last_hidden: Mutex::default(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            anchor: Mutex::default(),
            lifecycle: Mutex::default(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            open_probe: Mutex::default(),
            pending_screen: PendingTrayMainDestination::default(),
            reclaim_generation: AtomicU64::default(),
            // 与 store 的缺省值同口径；启动同步尚未执行时也不能短暂排下一条冷态回收任务。
            keep_warm: AtomicBool::new(true),
            #[cfg(target_os = "macos")]
            mouse_monitor: Mutex::default(),
        }
    }
}

#[cfg(all(desktop, test))]
mod tests;
