//! 系统托盘的装配、图标四态、原生菜单与菜单动作执行器。
//!
//! # 桌面 / 移动端的分界：**呈现层桌面独有，动作层两端共用**
//!
//! `tauri::tray` 与 `tauri::menu` 这两个模块在 mobile target 上整个不存在，故凡是直接消费它们
//! 的项都挂 `#[cfg(desktop)]`（三个桌面平台上 `desktop` 恒真 ⇒ 桌面行为逐字节不变）。被隔离的
//! **只有呈现层**：托盘图标、原生菜单树、鼠标事件解析。
//!
//! 留在两端共用面上的是**动作模型与执行器** —— [`MenuAction`] / [`parse_menu_action`] /
//! [`run_menu_action`] / [`TrayMenuModel`] / [`crate::ui_read::desktop_core::tray_proxy_action`] /
//! [`tray_menu_config_projection`]。它们一个 Tauri 窗口/托盘 API 都不碰，只调 command，
//! 所以移动端真要长出触发面（通知的 action 按钮、QuickSettings Tile）时，**接的是同一份执行器**，
//! 不会出现「两个平台各写一份动作分发」这种必然漂移的形态。
//!
//! # 托盘承载的能力，逐项裁定（`TODO(mobile)` = 待做，本批只留锚点不实现）
//!
//! | 能力 | 移动端 | 依据 |
//! |---|---|---|
//! | 托盘图标本身（四态视觉） | 桌面独有 | Android 状态栏没有「常驻可点图标」这种对象 |
//! | 看当前连接态 / 当前节点 | **换形态** `TODO(mobile)` | 归宿是**前台服务通知**的标题与正文 —— Android 8+ 起持有 `VpnService` 必须有前台服务通知，那条通知是强制存在的，正好承载状态 |
//! | 切代理开关（[`MenuAction::ToggleProxy`]） | **换形态** `TODO(mobile)` | 归宿是前台服务通知的 action 按钮 + QuickSettings Tile；执行器已就位（[`run_menu_action`]） |
//! | 选出口节点（[`MenuAction::SelectExit`]） | **换形态** `TODO(mobile)` | 通知 action 位次有限（实践上 ≤3），只放常用；完整列表归应用内 |
//! | 切分流策略（[`MenuAction::Routing`]） | **换形态** `TODO(mobile)` | 规则/全局/直连在移动端仍成立，但归应用内，不进通知 |
//! | 隐私锁（[`MenuAction::Lock`]） | **换形态** `TODO(mobile)` | 归宿是 Activity 生命周期钩子（`onStop` 即锁）+ BiometricPrompt，与托盘无关 |
//! | 切接管方式（[`MenuAction::Takeover`]） | 桌面独有 | 移动端只有 `VpnService` 一种接管方式，「系统代理 vs TUN」这个维度在那里不存在 |
//! | 显示主窗（[`MenuAction::Show`]） | 桌面独有 | Activity 由 launcher / 通知 intent 唤起，不存在「把窗拉回前台」这个应用侧动作 |
//! | 退出应用（[`MenuAction::Quit`]） | 桌面独有 | 进程终止权在系统；用户要的「断开」已由 ToggleProxy 覆盖，两者在移动端不是一件事 |
//! | 进轻量模式（[`MenuAction::EnterLightweight`]） | 桌面独有 | 「销毁 webview 保后台」是桌面为省内存自己做的取舍；Android 由系统按内存压力回收 Activity，应用不该抢这个决定 |
//! | 检查更新（[`MenuAction::CheckUpdate`]） | 桌面独有 | 移动端走商店 / 自有分发通道 |
//! | 测速（[`MenuAction::SpeedTest`]） | 桌面独有（快捷入口） | 应用内已有入口，通知位次不该给它 |
//! | macOS 菜单栏位置持久化 | 桌面独有 | 已由 `#[cfg(target_os = "macos")]` 门控 |
//!
use std::sync::atomic::{AtomicU64, Ordering};

use polaris_system_integration::tray_overlay::main_window::{TrayMainRequest, TrayMainTarget};
use tauri::Manager;

#[cfg(any(test, not(any(target_os = "macos", windows))))]
use crate::ui_read::desktop_core::tray_proxy_action;
use crate::commands::server::ServerSwitchStatus;
use crate::ui_read::desktop_core::{DesktopCoreRead, TrayProxyAction};
use crate::{commands, i18n, show_main_window, tray, AppRuntime, Platform};
#[cfg(all(desktop, not(target_os = "macos")))]
use crate::{dark_bg_from_probe, system_dark_bg};

#[cfg(desktop)]
pub(crate) fn set_tray_state(app: &tauri::AppHandle, state: crate::tray::TrayState) {
    let Some(tray) = app.tray_by_id("main") else {
        return; // 托盘整体缺失（Linux 无 StatusNotifier / appindicator 不可用）→ 静默跳过
    };
    // macOS：template 由系统按菜单栏明暗**自动反色** ⇒ 明暗根本不是输入，恒 false 占位（不进视觉态）。
    #[cfg(target_os = "macos")]
    let dark_bg = false;
    // Win/Linux：无 template 自动反色 → 探测链（W13）：注册表真值（Win）→ 主窗（显式 uiTheme
    // 下被钉、读到应用外观）→ Windows 浮层窗（存在时兜底）。
    // 旧实现只探主窗，主窗一关取不到就回落白变体，浅色任务栏上图标直接隐身。
    #[cfg(not(target_os = "macos"))]
    let dark_bg = {
        let window_dark = |label: &str| {
            #[cfg(target_os = "linux")]
            {
                // Preserve the window appearance fallback without reading
                // GtkSettings off-thread or using Tao's cached portal theme.
                app.get_webview_window(label).map(|_| {
                    let theme = crate::linux_theme();
                    theme.explicit_dark.unwrap_or(theme.gtk_dark)
                })
            }
            #[cfg(not(target_os = "linux"))]
            {
                app.get_webview_window(label)
                    .and_then(|window| window.theme().ok())
                    .map(|theme| theme == tauri::Theme::Dark)
            }
        };
        dark_bg_from_probe(
            system_dark_bg().or_else(|| window_dark("main")),
            {
                #[cfg(target_os = "windows")]
                {
                    window_dark(crate::tray::TRAY_LABEL)
                }
                #[cfg(not(target_os = "windows"))]
                {
                    None
                }
            },
        )
    };

    // tooltip 语言：config.language（`ConfigManager` 缓存读），auto 回落系统 locale。
    let next = TrayVisual {
        state,
        dark_bg,
        lang: crate::i18n::app_lang(app),
    };

    // 幂等闸门：托盘上真正要落的字节完全由 `next` 决定 ⇒ 未变即不碰托盘（见 `reconcile_tray_visual`）。
    // 锁跨越 apply 是刻意的：多驱动源（事件监听 / 自愈轮询 / 主题变化）并发调本函数时，串行化避免两次
    // set_icon 交错落成陈旧终态。中毒锁不致命（托盘不是安全边界）→ `into_inner` 继续用，不 panic。
    let mut cache = TRAY_VISUAL.lock().unwrap_or_else(|e| e.into_inner());
    reconcile_tray_visual(&mut cache, next, |v| {
        // macOS：原子设「图标+template」免闪烁（先 set_icon 再设 template 会二次渲染，
        // 见 tauri `tray/mod.rs` set_icon_templated）；template 只取 alpha → 黑变体即可。
        #[cfg(target_os = "macos")]
        let icon_res = {
            let icon = match v.state {
                crate::tray::TrayState::Connected => {
                    tauri::include_image!("icons/tray-on-black.png")
                }
                crate::tray::TrayState::Connecting => {
                    tauri::include_image!("icons/tray-connecting-black.png")
                }
                crate::tray::TrayState::Error => {
                    tauri::include_image!("icons/tray-error-black.png")
                }
                crate::tray::TrayState::Idle => tauri::include_image!("icons/tray-off-black.png"),
            };
            tray.set_icon_templated(Some(icon))
        };
        #[cfg(not(target_os = "macos"))]
        let icon_res = {
            use crate::tray::TrayState;
            let icon = match (v.state, v.dark_bg) {
                (TrayState::Connected, true) => tauri::include_image!("icons/tray-on-white.png"),
                (TrayState::Connected, false) => tauri::include_image!("icons/tray-on-black.png"),
                (TrayState::Connecting, true) => {
                    tauri::include_image!("icons/tray-connecting-white.png")
                }
                (TrayState::Connecting, false) => {
                    tauri::include_image!("icons/tray-connecting-black.png")
                }
                (TrayState::Error, true) => tauri::include_image!("icons/tray-error-white.png"),
                (TrayState::Error, false) => tauri::include_image!("icons/tray-error-black.png"),
                (TrayState::Idle, true) => tauri::include_image!("icons/tray-off-white.png"),
                (TrayState::Idle, false) => tauri::include_image!("icons/tray-off-black.png"),
            };
            tray.set_icon(Some(icon))
        };
        if let Err(e) = &icon_res {
            log::warn!("托盘图标切换失败（{v:?}）：{e}");
        }

        // 托盘 tooltip 随连接态动态刷新（审查 MED）：tauri.conf 静态 "Polaris" → hover 恒固定文案；此处按
        // 连接态 + 语言设。与图标切换同源（本函数在 init/start/stop/主题变化都调），tooltip 与图标态天然
        // 同步。mac/win 显示；Linux appindicator 无 tooltip = 静默 Ok(()) no-op（`tray-icon` gtk 后端
        // `set_tooltip` 直接返 Ok）→ 不会把 Linux 的缓存永久打成 None（真机门：呈现只在 mac/win 验得到）。
        let tip_res = tray.set_tooltip(Some(crate::tray::tooltip_text(v.lang, v.state)));
        icon_res.is_ok() && tip_res.is_ok()
    });
}

/// 落到托盘上的**全部**视觉输入 —— 汇流点幂等短路的比较键。
///
/// - `state`：图标形态（四态，见 [`crate::tray::TrayState`]）+ tooltip 文案分支
/// - `dark_bg`：Win/Linux 的黑 / 白变体选择（macOS 走 template 由系统反色 ⇒ 恒 `false`，不参与）
/// - `lang`：tooltip 文案语言
///
/// 这三者之外没有任何输入能改变托盘上的字节 ⇒ 键相等 ⇒ 重设是纯浪费（见 [`reconcile_tray_visual`]）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TrayVisual {
    state: crate::tray::TrayState,
    dark_bg: bool,
    lang: crate::i18n::Lang,
}

/// 上次**成功落到托盘上**的视觉态。`None` = 未知（进程刚起 / 上次落盘失败）→ 下次无条件重设。
pub(crate) static TRAY_VISUAL: std::sync::Mutex<Option<TrayVisual>> = std::sync::Mutex::new(None);

/// 托盘视觉态的**幂等闸门**（纯函数，副作用经 `apply` 注入 → 可单测）：与上次成功落盘的态相同则
/// **不碰托盘**并返 `false`；否则 apply 并按结果更新缓存，返 `true`。
///
/// # 为什么必须短路
///
/// 汇流点被 30s 自愈轮询（[`TRAY_ICON_POLL`]）无条件叫醒，而绝大多数轮次状态根本没变（代理长期未
/// 运行 = 每一轮都没变）。Linux 侧代价最实：`tray-icon` 的 gtk 后端 `set_icon`
/// （`platform_impl/gtk/mod.rs:52-71`）每次都**删旧临时 PNG → counter+1 → 往
/// `$XDG_RUNTIME_DIR/tray-icon/` 写一张新 PNG → `set_icon_theme_path` + `set_icon_full`** ——
/// 磁盘写 + indicator 重载每 30s 一次、伴随整个进程生命周期，多数 StatusNotifier host 上表现为
/// 图标周期性闪一下。轮询本身不动（自愈网要留着），把「叫醒」与「重画」解耦即可。
///
/// # 为什么落盘失败要作废缓存，而不是照存
///
/// 存进去就等于宣称「托盘上现在长这样」。`set_icon` 失败时托盘上其实是**旧图**，若照存，之后每一
/// 轮自愈轮询都会短路、再也不重试 —— 自愈网被自己的缓存关掉，恰好在最需要它的时候。故失败置
/// `None`，下一轮无条件重设。
///
/// # 短路不会被绕过
///
/// 落盘动作（`set_icon` / `set_tooltip`）只存在于传进来的 `apply` 闭包里，本函数自身
/// 没有第二条通往托盘的路径 ⇒ 想跳过闸门必须重写该函数体，而不是漏调一行。
pub(crate) fn reconcile_tray_visual(
    cache: &mut Option<TrayVisual>,
    next: TrayVisual,
    apply: impl FnOnce(TrayVisual) -> bool,
) -> bool {
    if *cache == Some(next) {
        return false;
    }
    *cache = apply(next).then_some(next);
    true
}

/// 托盘图标 / tooltip 的**唯一汇流点**：回读 proxy 真值 → 刷新。所有驱动源（setup 初始化、代理生命
/// 周期事件、自愈轮询、系统明暗切换）一律经此，不再有第二处决定「图标该显示什么」。
///
/// # 为什么必须回读真值，而不是由事件携带布尔
///
/// 图标此前只订阅 `EVENT_PROXY_STARTED` / `EVENT_PROXY_STOPPED` 并各自传 `true`/`false` 字面量，于是
/// 「哪些腿会改变连接态」与「哪些腿会发这两个事件」被绑成了同一个问题 —— 而它们并不相等：
///
/// | 终态腿 | 发的事件 | 旧图标 |
/// |---|---|---|
/// | 用户主动断开 | `STOPPED` | ✅ |
/// | 核异常退出 / 自动重启失败 | 仅 `ERROR` | ❌ 停在实心 |
/// | `proxy_restart` 失败（核已停） | **零 emit** | ❌ 停在实心 |
/// | 休眠唤醒后失效 | **零 emit** | ❌ |
///
/// 回读真值把问题收敛回「当下核在不在跑」这一个可直接观测的事实（`ProxyRuntime::status().running`，
/// 与主窗 `refreshProxyStatus()` / 托盘浮层 `hydrate()` 同一真值源），于是**零 emit 的腿也能被兜住**
/// —— 只要有任何一个触发点把汇流点叫醒。触发点清单见 [`wire_tray_icon_sync`]。
///
/// # 四态从哪读（A2）
///
/// 三个位全部出自**同一个** `ProxyStatus` 快照，不新造任何 latch：
/// - `running` / `starting` —— 快照现成字段（`starting` 是读时投影，正是浮层用来判「起核中」的那个）。
/// - `errored` = `error_code.is_some()`（`set_error` 落值时与 `EVENT_PROXY_ERROR` **同点**写，见
///   `ProxyStatus::error_code` 文档「快照与事件同源，错过事件的 UI 仍能从状态读到码」）。
///
/// **刻意不用「收到 ERROR 事件就置个 flag」**：那等于给同一事实造第二个真值源，且必须自己想清楚何时清
/// 标记（start 成功？stop？超时？）——每一个都是新的漏清风险。读快照则天然自洽：`start()` 成功会整体
/// 覆写 status（error 归 None）、`stop()` 写 `ProxyStatus::default()`（同样归 None），清除路径**已经**
/// 由 runtime 层保证，托盘不必也不该复述一遍。这与本函数「回读真值而非信事件」的整体取向是同一条理由。
///
/// 便宜（一次 `RwLock` 读快照，无 IO / 无 syscall），故可放心让轮询按秒级频率调。
#[cfg(desktop)]
pub(crate) fn reconcile_tray_icon(app: &tauri::AppHandle) {
    let state = app
        .try_state::<AppRuntime>()
        .map(|rt| {
            let status = rt.proxy().status();
            DesktopCoreRead::from_status(&status).tray_icon_state()
        })
        .unwrap_or(crate::tray::TrayState::Idle);
    set_tray_state(app, state);
}

/// 触发托盘汇流点（[`reconcile_tray_icon`] + [`reconcile_tray_menu`]）的事件全集。
///
/// `ERROR` 是补上的那条边：`runtime/proxy.rs` 的 `set_error()` 会把 `running=false` 落盘、却只发
/// `EVENT_PROXY_ERROR`（`ProxyErrorEmitter` trait 结构上就没有 `emit_proxy_stopped`）→ 崩溃腿此前对
/// 托盘完全不可见。对齐 上游 `index.ts:1895-1902`（`ProxyManager` `emit('error')` → 汇流点）。
///
/// `CONFIG_CHANGED` 是随 A7 原生菜单补上的：菜单要显示当前的**接管方式 / 分流策略勾选**与**语言**，
/// 而这三样只随配置变，不随代理生命周期变。少了它，用户在主窗切完分流策略，右键托盘看到的还是旧勾选
/// —— 且最长要等 30s 轮询才回正（Linux 上原生菜单是主交互面，那 30s 是实打实的错误信息）。
pub(crate) const TRAY_SYNC_EVENTS: [&str; 5] = [
    crate::events::channel::EVENT_PROXY_START_STATUS_CHANGED,
    crate::events::channel::EVENT_PROXY_STARTED,
    crate::events::channel::EVENT_PROXY_STOPPED,
    crate::events::channel::EVENT_PROXY_ERROR,
    crate::events::channel::EVENT_CONFIG_CHANGED,
];

/// 托盘图标自愈轮询周期。
///
/// 存在的理由是**已知有腿零 emit**（restart 失败 / updater 停核 / 休眠唤醒），事件订阅无论补多全都
/// 只覆盖「已知会发事件的腿」；轮询覆盖的是**未知缺口**。主窗 `App.tsx:210-213` 正是靠同款 30s 轮询
/// 兜住这些腿才没出现同类 bug，托盘图标此前一道网都没有 → 对齐取 30s。
///
/// 30s ≠ 用户可感延迟的上限：有事件的腿仍是即时的（事件腿先到），轮询只负责封顶「最坏多久回正」。
pub(crate) const TRAY_ICON_POLL: std::time::Duration = std::time::Duration::from_secs(30);

/// 装配托盘图标汇流点的**全部驱动源**——两道网，缺一道就会退回「图标卡在实心」。
///
/// 副作用经 `subscribe` / `spawn_poll` 两个闭包注入，装配逻辑本身成纯函数 → 可在无 `AppHandle` 的
/// 单测里断言「三条终态事件全订 + 轮询网确实挂上」（见本模块 tests）。这是本修复唯一可自动验的部分：
/// 图标像素只能真机看，但「哪些源被接上」是纯装配决策，必须自动断言，否则又是一条无测试的腿。
///
/// # 为什么选「回读真值 + 自愈网」，而不是在 runtime 层补 emit
///
/// 另一条路是照 上游 在核状态每次变化处补 `emit_proxy_stopped`（`runtime/proxy.rs` 的 `set_error`、
/// `commands/proxy.rs` 的 restart 失败腿、`commands/updater.rs` 的停核腿各补一处）。不选它，因为那是
/// **逐腿补 emit**：正确性取决于「有没有漏掉某条腿」，而本 bug 的成因恰恰就是漏了一条 —— 同一类错误
/// 会随新增终态腿反复发生（updater 那两处就是 started/stopped 搬全之后新长出来的）。回读真值把
/// 正确性条件从「所有腿都记得发事件」降级为「任一触发点叫醒汇流点」，是**结构上**更难写错的形态。
#[cfg(desktop)]
pub(crate) fn wire_tray_icon_sync(
    mut subscribe: impl FnMut(&'static str),
    mut spawn_poll: impl FnMut(std::time::Duration),
) {
    for ev in TRAY_SYNC_EVENTS {
        subscribe(ev);
    }
    spawn_poll(TRAY_ICON_POLL);
}

// ── 托盘交互策略：macOS/Windows 直派点击，Linux 由原生菜单承接 ─────────────────────
//
// 这不是视觉偏好分支，而是平台能力边界：Tauri 的 tray-icon 在 macOS/Windows 会派发左右键事件；
// Linux AppIndicator 明确不派发 `TrayIconEvent`，且菜单一旦挂上也不能移除。故把平台差异收敛成一个
// 策略判据，调用方只消费「主窗口 / 自绘浮层 / 原生菜单」三种既定所有权，不再靠散落的 cfg 和注释猜。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrayInteractionMode {
    /// 应用直接接收鼠标事件：左/右键都切换自绘浮层。
    DirectClicks,
    /// 桌面托盘宿主接管点击并展示原生菜单（Linux AppIndicator）。
    NativeMenu,
}

// ── 主窗应用菜单所有权：macOS 系统顶栏 / Win·Linux 自绘窗口 ───────────────────────────
//
// Tauri/GTK 的 app menu 会在 Linux **主窗内**生成一条独立菜单栏；`hide_menu()` 对这条
// widget 并不是可靠的跨桌面契约。而 Polaris 在 Win/Linux 已经自绘标题区，故不应先挂一棵
// 仅含「退出」的原生菜单、再寄希望于把它藏住。非 macOS 的 Ctrl+Q 由主 WebView 处理，并复用
// `tray_quit` 同一条退出命令；Linux AppIndicator 的原生**托盘**菜单仍由 `TrayInteractionMode`
// 独立管理，与本判据无关。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MainWindowMenuOwner {
    /// 系统顶部菜单栏（macOS），同时提供 ⌘Q 和标准 Edit 动作。
    NativeApplicationMenu,
    /// 无边框自绘主窗（Windows/Linux/未知平台），由渲染层提供 Ctrl+Q。
    RendererShortcut,
}

#[must_use]
pub(crate) const fn main_window_menu_owner(platform: Platform) -> MainWindowMenuOwner {
    match platform {
        Platform::Mac => MainWindowMenuOwner::NativeApplicationMenu,
        // Android 与 Win/Linux/Other 同臂，但**这两个函数在 Android 上整个不可达**：
        // 调用点（`lib.rs` 的 app menu 装配、`reconcile_tray`、`tray_click_toggles_overlay`）
        // 全带 `#[cfg(desktop)]`，`tauri::menu` / `tauri::tray` 在 mobile 上根本不存在。
        // 给 `RendererShortcut` 是类型完整性上的诚实值（Android 的文本编辑上下文菜单由系统
        // TextView 提供，应用侧既不装菜单栏也不装托盘），不是「Android 用桌面自绘快捷键」。
        // iOS 与 Android 同臂，理由的**前半段相同、后半段不同**：同样整个不可达
        // （调用点全带 `#[cfg(desktop)]`，`tauri::menu` / `tauri::tray` 在 mobile 上不存在）；
        // 但「诚实值」的依据不同 —— Android 是系统 TextView 提供编辑上下文菜单，iOS 是
        // UIKit 的 `UIMenuController` / edit menu 由 WKWebView 自带，两者都不经应用侧装配。
        // 给 `RendererShortcut` 同样只是类型完整性上的诚实值，不是「iOS 用桌面自绘快捷键」。
        Platform::Win | Platform::Linux | Platform::Other | Platform::Android | Platform::Ios => {
            MainWindowMenuOwner::RendererShortcut
        }
    }
}

#[must_use]
pub(crate) const fn tray_interaction_mode(platform: Platform) -> TrayInteractionMode {
    match platform {
        Platform::Mac | Platform::Win => TrayInteractionMode::DirectClicks,
        // Android/iOS 同上不可达（两者都没有「托盘」这个 OS 概念）。见 `main_window_menu_owner`
        // 的臂上注释。iOS 这一格比 Android 更彻底：Android 至少有通知栏常驻这个近亲形态，
        // iOS 连那个都没有（NE 的状态只经系统「设置 → VPN」与 VPN 图标呈现）。
        Platform::Linux | Platform::Other | Platform::Android | Platform::Ios => {
            TrayInteractionMode::NativeMenu
        }
    }
}

/// macOS/Windows 的左/右键是否应切换托盘浮层。只在按键抬起时执行，
/// 避免一次点击的 down/up 两帧各触发一次；macOS 双指辅助点按由系统归为 Right，与左键同语义。
/// Linux/未知平台由原生菜单持有事件，任何偶发派发都忽略，防止两个菜单叠开。
#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
#[must_use]
pub(crate) fn tray_click_toggles_overlay(
    platform: Platform,
    button: tauri::tray::MouseButton,
    state: tauri::tray::MouseButtonState,
) -> bool {
    if tray_interaction_mode(platform) != TrayInteractionMode::DirectClicks
        || state != tauri::tray::MouseButtonState::Up
    {
        return false;
    }
    matches!(
        button,
        tauri::tray::MouseButton::Left | tauri::tray::MouseButton::Right
    )
}

// ── A7：Linux 原生兜底菜单（AppIndicator 不递送点击时唯一够得着功能面的入口）───────────
//
// AppIndicator 下 `set_show_menu_on_left_click(false)` 是 **no-op**，Tauri 也明确不派发 Linux
// `TrayIconEvent`；因此 Linux 的稳定入口只有桌面宿主展示的原生菜单。它此前只有「显示 / 退出」两项：
// 连接开关、接管方式、分流策略、设置、检查更新**全部够不着**。
//
// macOS/Windows 不再装这棵菜单：右键的唯一所有者是自绘浮层，若同时挂原生菜单，系统会先消费右键并
// 弹 NSMenu/HMENU，应用即使收到事件也只能得到两个重叠表面。菜单代码仍跨平台可编译和单测，但运行期
// 仅 [`TrayInteractionMode::NativeMenu`] 会装载。

/// 落到**原生托盘菜单**上的全部输入 —— 菜单幂等重建的比较键（与 [`TrayVisual`] 同款闸门思路）。
///
/// 菜单项文案随 `lang` 变；连接项随启动态变；出口、分流和接管子菜单分别随配置投影变。
/// 节点只保留原生级联菜单真正要显示的稳定字段，避免把整份含协议密钥的配置带进长生命周期缓存。
#[derive(Clone, PartialEq, Eq, Debug)]
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) struct TrayMenuModel {
    pub(crate) running: bool,
    pub(crate) starting: bool,
    pub(crate) speed_testing: bool,
    pub(crate) mode: String,
    pub(crate) mode_type: String,
    pub(crate) selected_server_id: Option<String>,
    pub(crate) has_real_nodes: bool,
    pub(crate) has_more_nodes: bool,
    pub(crate) node_groups: Vec<TrayMenuGroup>,
    pub(crate) lang: crate::i18n::Lang,
}

#[derive(Clone, PartialEq, Eq, Debug)]
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) struct TrayMenuNode {
    id: String,
    name: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) enum TrayMenuGroupLabel {
    Manual,
    Mesh,
    Subscription(String),
}

#[derive(Clone, PartialEq, Eq, Debug)]
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) struct TrayMenuGroup {
    label: TrayMenuGroupLabel,
    nodes: Vec<TrayMenuNode>,
}

#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) struct TrayMenuNodeProjection {
    node: TrayMenuNode,
    subscription_id: Option<String>,
    lands_in_endpoints: bool,
}

/// `with_current` 内的最小 owned 投影。菜单要显示节点名，故这些字符串不可借用到读锁之外；但协议设置、
/// 凭据、订阅 URL 等一律不复制。
#[derive(Default)]
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) struct TrayMenuConfigProjection {
    mode: Option<String>,
    mode_type: Option<String>,
    selected_server_id: Option<String>,
    has_real_nodes: bool,
    has_more_nodes: bool,
    node_groups: Vec<TrayMenuGroup>,
}

// AppIndicator inserts each child by position in a linked list on the GTK main thread.
// Bound the whole native menu and offer the full Nodes screen for larger catalogs.
#[cfg(any(test, not(any(target_os = "macos", windows))))]
const NATIVE_TRAY_NODE_LIMIT: usize = 1_000;

/// Linux AppIndicator 不派发托盘点击事件、也不给图标矩形，无法把自绘 WebView 稳定锚到托盘旁；
/// 因而出口选择直接投影成 GTK 原生级联菜单：节点 → 自建/组网/各订阅 → 节点。分组口径与
/// `ui/src/domain/server-grouping.ts` 一致，协议凭据、订阅 URL 等字段不进入长生命周期菜单缓存。
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) fn tray_menu_config_projection(config: &serde_json::Value) -> TrayMenuConfigProjection {
    let selected_server_id = config
        .get("selectedServerId")
        .and_then(serde_json::Value::as_str);
    let servers = config
        .get("servers")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|server| {
            let id = server.get("id")?.as_str()?.trim();
            (!id.is_empty()).then_some((id, server))
        });
    let has_more_nodes = servers.clone().nth(NATIVE_TRAY_NODE_LIMIT).is_some();
    let subscriptions = config
        .get("subscriptions")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|subscription| {
            let id = subscription.get("id")?.as_str()?.trim();
            if id.is_empty() {
                return None;
            }
            let name = subscription
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            Some((id.to_string(), name.to_string()))
        })
        .collect::<Vec<_>>();
    let known_subscription_ids = subscriptions
        .iter()
        .map(|(id, _)| id.as_str())
        .collect::<std::collections::HashSet<_>>();

    let mut nodes = servers
        .filter(|(id, _)| !has_more_nodes || selected_server_id == Some(*id))
        .take(if has_more_nodes {
            1
        } else {
            NATIVE_TRAY_NODE_LIMIT
        })
        .map(|(id, server)| {
            let name = server
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id);
            let subscription_id = server
                .get("subscriptionId")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string);
            let lands_in_endpoints = server
                .get("protocol")
                .and_then(serde_json::Value::as_str)
                .and_then(|protocol| {
                    serde_json::from_value::<
                        polaris_config_engine::user_config::server_config::Protocol,
                    >(serde_json::Value::String(protocol.to_string()))
                    .ok()
                })
                .is_some_and(polaris_config_engine::user_config::server_config::lands_in_endpoints);
            TrayMenuNodeProjection {
                node: TrayMenuNode {
                    id: id.to_string(),
                    name: name.to_string(),
                },
                subscription_id,
                lands_in_endpoints,
            }
        })
        .collect::<Vec<_>>();

    // 与 WebView 节点选择器同样按名称排序：忽略大小写，数字段按数值比较。
    // 保留稳定排序，让同名节点仍沿用原次序；不改订阅组的配置顺序。
    nodes.sort_by(|a, b| {
        let mut a = a.node.name.chars().flat_map(char::to_lowercase).peekable();
        let mut b = b.node.name.chars().flat_map(char::to_lowercase).peekable();
        loop {
            let order = match (a.peek(), b.peek()) {
                (Some(left), Some(right)) if left.is_ascii_digit() && right.is_ascii_digit() => {
                    let left = a
                        .clone()
                        .take_while(char::is_ascii_digit)
                        .skip_while(|digit| *digit == '0');
                    let right = b
                        .clone()
                        .take_while(char::is_ascii_digit)
                        .skip_while(|digit| *digit == '0');
                    while a.next_if(char::is_ascii_digit).is_some() {}
                    while b.next_if(char::is_ascii_digit).is_some() {}
                    left.clone()
                        .count()
                        .cmp(&right.clone().count())
                        .then_with(|| left.cmp(right))
                }
                (Some(_), Some(_)) => a.next().cmp(&b.next()),
                _ => return a.next().cmp(&b.next()),
            };
            if !order.is_eq() {
                return order;
            }
        }
    });

    let mut manual = Vec::new();
    let mut mesh = Vec::new();
    for projected in &nodes {
        let belongs_to_known_subscription = projected
            .subscription_id
            .as_deref()
            .is_some_and(|id| known_subscription_ids.contains(id));
        if belongs_to_known_subscription {
            continue;
        }
        if projected.lands_in_endpoints {
            mesh.push(projected.node.clone());
        } else {
            manual.push(projected.node.clone());
        }
    }
    let mut node_groups = Vec::new();
    if !manual.is_empty() {
        node_groups.push(TrayMenuGroup {
            label: TrayMenuGroupLabel::Manual,
            nodes: manual,
        });
    }
    if !mesh.is_empty() {
        node_groups.push(TrayMenuGroup {
            label: TrayMenuGroupLabel::Mesh,
            nodes: mesh,
        });
    }
    for (subscription_id, subscription_name) in subscriptions {
        let group_nodes = nodes
            .iter()
            .filter(|node| node.subscription_id.as_deref() == Some(subscription_id.as_str()))
            .map(|node| node.node.clone())
            .collect::<Vec<_>>();
        if !group_nodes.is_empty() {
            node_groups.push(TrayMenuGroup {
                label: TrayMenuGroupLabel::Subscription(subscription_name),
                nodes: group_nodes,
            });
            if has_more_nodes {
                break;
            }
        }
    }

    let selected_server_id = selected_server_id.map(str::to_string);
    TrayMenuConfigProjection {
        mode: config
            .get("proxyMode")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        mode_type: config
            .get("proxyModeType")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        selected_server_id,
        has_real_nodes: has_more_nodes || !nodes.is_empty(),
        has_more_nodes,
        node_groups,
    }
}

/// 上次**成功装到托盘上**的菜单模型。`None` = 未知 → 下次无条件重建。
#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) static TRAY_MENU: std::sync::Mutex<Option<TrayMenuModel>> = std::sync::Mutex::new(None);

/// 菜单幂等闸门（纯函数，副作用经 `apply` 注入 → 可单测）。与 [`reconcile_tray_visual`] 逐字同构，
/// 理由也同构：汇流点被 30s 轮询无条件叫醒，而 GTK 侧每次 `set_menu` 都要重建整棵 widget 树 ——
/// 用户正把菜单**打开着**时重建，多数 StatusNotifier host 上表现为菜单闪一下甚至收起。
///
/// 失败置 `None`（不照存）的理由同 [`reconcile_tray_visual`]：存了就等于宣称托盘上现在长这样，
/// 之后每一轮都短路、再也不重试 = 自愈网被自己的缓存关掉。
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) fn reconcile_tray_menu_model(
    cache: &mut Option<TrayMenuModel>,
    next: TrayMenuModel,
    apply: impl FnOnce(&TrayMenuModel) -> bool,
) -> bool {
    if cache.as_ref() == Some(&next) {
        return false;
    }
    *cache = apply(&next).then_some(next);
    true
}

/// 菜单项 id → 前缀常量。子菜单项 id 形如 `tray_takeover:tun` / `tray_routing:global`，
/// 由 [`parse_menu_action`] 解析回动作（纯函数，可单测）。
pub(crate) const MENU_ID_TAKEOVER: &str = "tray_takeover:";
pub(crate) const MENU_ID_ROUTING: &str = "tray_routing:";
pub(crate) const MENU_ID_SELECT: &str = "tray_select:";
static TAKEOVER_MENU_INTENT: AtomicU64 = AtomicU64::new(0);

/// 原生菜单项点击 → 动作（纯函数：id 字符串是菜单与 handler 之间唯一的契约面，解析必须可单测，
/// 否则「子菜单 id 拼错 → 点了没反应」这类错只能真机撞）。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MenuAction {
    Show,
    Quit,
    ToggleProxy,
    ManageNodes,
    OpenSettings,
    CheckUpdate,
    SpeedTest,
    Lock,
    EnterLightweight,
    /// 选择真实节点或两个受支持的出口哨兵；真实节点 id 最终仍由 `server_switch` 校验。
    SelectExit(String),
    /// 切接管方式（`config.proxyModeType`）。载荷已由 [`crate::tray::TAKEOVER_KINDS`] 白名单归一。
    Takeover(&'static str),
    /// 切分流策略（`config.proxyMode`）。载荷已由 [`crate::tray::ROUTING_MODES`] 白名单归一。
    Routing(&'static str),
}

/// 菜单 id → [`MenuAction`]。未登记 id 返 `None`（handler 静默忽略，不猜）。
///
/// 子菜单载荷**回查白名单常量**再返 `'static` 串，而不是把 id 里的尾巴直接透传去写配置：
/// 写进 `config.proxyMode` 的值域必须由本文件钉死，不能取决于「谁拼的这个菜单 id」。
pub(crate) fn parse_menu_action(id: &str) -> Option<MenuAction> {
    match id {
        "tray_show" => return Some(MenuAction::Show),
        "tray_quit" => return Some(MenuAction::Quit),
        "tray_toggle" => return Some(MenuAction::ToggleProxy),
        "tray_manage_nodes" => return Some(MenuAction::ManageNodes),
        "tray_settings" => return Some(MenuAction::OpenSettings),
        "tray_check_update" => return Some(MenuAction::CheckUpdate),
        "tray_speed_test" => return Some(MenuAction::SpeedTest),
        "tray_lock" => return Some(MenuAction::Lock),
        "tray_lightweight" => return Some(MenuAction::EnterLightweight),
        _ => {}
    }
    if let Some(server_id) = id.strip_prefix(MENU_ID_SELECT) {
        return (!server_id.trim().is_empty())
            .then(|| MenuAction::SelectExit(server_id.to_string()));
    }
    if let Some(kind) = id.strip_prefix(MENU_ID_TAKEOVER) {
        return crate::tray::TAKEOVER_KINDS
            .into_iter()
            .find(|k| *k == kind)
            .map(MenuAction::Takeover);
    }
    if let Some(mode) = id.strip_prefix(MENU_ID_ROUTING) {
        return crate::tray::ROUTING_MODES
            .into_iter()
            .find(|m| *m == mode)
            .map(MenuAction::Routing);
    }
    None
}

/// 用户内容放进原生菜单前转义 `&`。GTK/Windows 菜单把单个 `&` 当快捷键标记；不转义会吞掉
/// 订阅名/节点名里的字符，且同一名称在自绘与原生菜单显示不同。
#[cfg(any(test, not(any(target_os = "macos", windows))))]
pub(crate) fn native_menu_user_text(text: &str) -> String {
    text.replace('&', "&&")
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn native_menu_group_text(
    lang: crate::i18n::Lang,
    label: &TrayMenuGroupLabel,
) -> String {
    let text = match label {
        TrayMenuGroupLabel::Manual => crate::i18n::t(lang, crate::i18n::key::TRAY_GROUP_MANUAL),
        TrayMenuGroupLabel::Mesh => crate::i18n::t(lang, crate::i18n::key::TRAY_GROUP_MESH),
        TrayMenuGroupLabel::Subscription(name) => name.clone(),
    };
    native_menu_user_text(&text)
}

/// 按模型建整棵 Linux 原生托盘菜单（动作集合对齐自绘 `TrayMenu.tsx`）。
///
/// 项序：连接 → 出口 → 分流/接管 → 测速 → 主窗/设置/更新 → 锁定/轻量 → 退出。
/// 原生菜单只承载动作与勾选态；状态卡、国旗、延迟等视觉信息仍归自绘浮层。
#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn build_tray_menu(m: &TrayMenuModel) -> muda::Result<muda::Menu> {
    use muda::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};

    let lang = m.lang;
    let proxy_action = tray_proxy_action(m.running, m.starting);
    let has_real_nodes = m.has_real_nodes;
    let has_startable_exit = has_real_nodes
        || matches!(
            m.selected_server_id.as_deref(),
            Some(
                polaris_config_engine::user_config::dns_constants::DIRECT_SERVER_ID
                    | polaris_config_engine::user_config::dns_constants::BLOCK_SERVER_ID
            )
        );
    let toggle = MenuItem::with_id(
        "tray_toggle",
        crate::i18n::t(
            lang,
            match proxy_action {
                TrayProxyAction::Start => crate::i18n::key::TRAY_CONNECT,
                TrayProxyAction::Stop => crate::i18n::key::TRAY_DISCONNECT,
                TrayProxyAction::Cancel => crate::i18n::key::TRAY_CANCEL_STARTUP,
            },
        ),
        proxy_action != TrayProxyAction::Start || has_startable_exit,
        None,
    );

    use polaris_config_engine::user_config::dns_constants::{BLOCK_SERVER_ID, DIRECT_SERVER_ID};
    let nodes = Submenu::new(crate::i18n::t(lang, crate::i18n::key::TRAY_NODES), true);
    nodes.append(&CheckMenuItem::with_id(
        format!("{MENU_ID_SELECT}{DIRECT_SERVER_ID}"),
        crate::i18n::t(lang, crate::i18n::key::TRAY_MODE_DIRECT),
        true,
        m.selected_server_id.as_deref() == Some(DIRECT_SERVER_ID),
        None,
    ))?;
    nodes.append(&CheckMenuItem::with_id(
        format!("{MENU_ID_SELECT}{BLOCK_SERVER_ID}"),
        crate::i18n::t(lang, crate::i18n::key::TRAY_BLOCKED),
        m.mode != "direct",
        m.selected_server_id.as_deref() == Some(BLOCK_SERVER_ID),
        None,
    ))?;
    if !m.node_groups.is_empty() {
        nodes.append(&PredefinedMenuItem::separator())?;
    }
    for group in &m.node_groups {
        let group_menu = Submenu::new(native_menu_group_text(lang, &group.label), true);
        for node in &group.nodes {
            group_menu.append(&CheckMenuItem::with_id(
                format!("{MENU_ID_SELECT}{}", node.id),
                native_menu_user_text(&node.name),
                true,
                m.selected_server_id.as_deref() == Some(node.id.as_str()),
                None,
            ))?;
        }
        nodes.append(&group_menu)?;
    }
    if m.has_more_nodes {
        nodes.append(&PredefinedMenuItem::separator())?;
        nodes.append(&MenuItem::with_id(
            "tray_manage_nodes",
            crate::i18n::t(lang, crate::i18n::key::TRAY_MANAGE_IN_MAIN),
            true,
            None,
        ))?;
    }

    let takeover_items = crate::tray::TAKEOVER_KINDS
        .iter()
        .map(|k| {
            CheckMenuItem::with_id(
                format!("{MENU_ID_TAKEOVER}{k}"),
                crate::i18n::t(lang, crate::tray::takeover_key(k)),
                true,
                *k == m.mode_type,
                None,
            )
        })
        .collect::<Vec<_>>();
    let takeover = Submenu::with_items(
        crate::i18n::t(lang, crate::i18n::key::TRAY_GROUP_TAKEOVER),
        true,
        &takeover_items
            .iter()
            .map(|i| i as &dyn muda::IsMenuItem)
            .collect::<Vec<_>>(),
    )?;

    let routing_items = crate::tray::ROUTING_MODES
        .iter()
        .map(|v| {
            CheckMenuItem::with_id(
                format!("{MENU_ID_ROUTING}{v}"),
                crate::i18n::t(lang, crate::tray::routing_key(v)),
                true,
                *v == m.mode,
                None,
            )
        })
        .collect::<Vec<_>>();
    let routing = Submenu::with_items(
        crate::i18n::t(lang, crate::i18n::key::TRAY_GROUP_MODE),
        true,
        &routing_items
            .iter()
            .map(|i| i as &dyn muda::IsMenuItem)
            .collect::<Vec<_>>(),
    )?;

    let speed_test = MenuItem::with_id(
        "tray_speed_test",
        crate::i18n::t(
            lang,
            if m.speed_testing {
                crate::i18n::key::TRAY_STOP_SPEEDTEST
            } else {
                crate::i18n::key::TRAY_SPEEDTEST
            },
        ),
        m.speed_testing || (has_real_nodes && !m.starting),
        None,
    );

    let settings = MenuItem::with_id(
        "tray_settings",
        crate::i18n::t(lang, crate::i18n::key::TRAY_OPEN_SETTINGS),
        true,
        None,
    );
    let check_update = MenuItem::with_id(
        "tray_check_update",
        crate::i18n::t(lang, crate::i18n::key::TRAY_CHECK_UPDATE),
        true,
        None,
    );
    let show = MenuItem::with_id(
        "tray_show",
        crate::i18n::t(lang, crate::i18n::key::TRAY_OPEN_MAIN),
        true,
        None,
    );
    let lock = MenuItem::with_id(
        "tray_lock",
        crate::i18n::t(lang, crate::i18n::key::TRAY_LOCK_NOW),
        true,
        None,
    );
    let lightweight = MenuItem::with_id(
        "tray_lightweight",
        crate::i18n::t(lang, crate::i18n::key::TRAY_LIGHTWEIGHT),
        true,
        None,
    );
    let quit = MenuItem::with_id(
        "tray_quit",
        crate::i18n::t(lang, crate::i18n::key::TRAY_QUIT),
        true,
        None,
    );

    Menu::with_items(&[
        &toggle,
        &PredefinedMenuItem::separator(),
        &nodes,
        &routing,
        &takeover,
        &speed_test,
        &PredefinedMenuItem::separator(),
        &show,
        &settings,
        &check_update,
        &PredefinedMenuItem::separator(),
        &lock,
        &lightweight,
        &PredefinedMenuItem::separator(),
        &quit,
    ])
}

/// Read the original GTK menu inputs from the admitted runtime, not a window.
#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn read_native_tray_menu_model(
    runtime: Option<&AppRuntime>,
    read_language: impl FnOnce() -> i18n::Lang,
) -> TrayMenuModel {
    observe_native_tray_menu_model(
        || {
            runtime
                .and_then(|r| r.config().with_current(tray_menu_config_projection).ok())
                .unwrap_or_default()
        },
        || {
            let status = runtime.map(|r| r.proxy().status()).unwrap_or_default();
            (status.running, status.starting)
        },
        || commands::speedtest::stoppable_speed_test().is_some(),
        read_language,
    )
}

#[cfg(any(test, not(any(target_os = "macos", windows))))]
fn observe_native_tray_menu_model(
    read_config: impl FnOnce() -> TrayMenuConfigProjection,
    read_status: impl FnOnce() -> (bool, bool),
    read_speed_test: impl FnOnce() -> bool,
    read_language: impl FnOnce() -> i18n::Lang,
) -> TrayMenuModel {
    // Return the owned projection before any other input reads. In particular,
    // the language reader can acquire the same ConfigManager's read lock.
    let projection = read_config();
    let (running, starting) = read_status();
    TrayMenuModel {
        running,
        starting,
        speed_testing: read_speed_test(),
        // Match the Web tray defaults without reading the whole configuration.
        mode: projection.mode.unwrap_or_else(|| "smart".to_string()),
        mode_type: projection.mode_type.unwrap_or_else(|| "tun".to_string()),
        selected_server_id: projection.selected_server_id,
        has_real_nodes: projection.has_real_nodes,
        has_more_nodes: projection.has_more_nodes,
        node_groups: projection.node_groups,
        lang: read_language(),
    }
}

/// Linux 原生托盘菜单的**唯一汇流点**（与 [`reconcile_tray_icon`] 并列，同一批驱动源叫醒）：
/// 回读 proxy / config 真值 → 模型变了才重建菜单。macOS/Windows 不调用本函数，右键由自绘浮层独占。
#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn reconcile_tray_menu(app: &tauri::AppHandle) {
    let Some(tray) = app.tray_by_id("main") else {
        return; // 托盘整体缺失 → 无菜单可装
    };
    let rt = app.try_state::<AppRuntime>();
    let next = read_native_tray_menu_model(rt.as_deref(), || i18n::app_lang(app));
    let mut cache = TRAY_MENU.lock().unwrap_or_else(|e| e.into_inner());
    reconcile_tray_menu_model(&mut cache, next, |model| {
        // AppIndicator still owns the popup. Borrow its existing tray icon on the
        // UI lane; swap only its menu. Muda events stay on Tauri's existing global
        // dispatcher, so the same operation ID reaches the same action owner.
        let model = model.clone();
        match tray.with_inner_tray_icon(move |icon| {
            let menu = build_tray_menu(&model)?;
            icon.set_menu(Some(Box::new(menu)));
            Ok::<(), muda::Error>(())
        }) {
            Ok(Ok(())) => true,
            Ok(Err(error)) => {
                log::warn!("托盘原生菜单构建失败：{error}");
                false
            }
            Err(error) => {
                log::warn!("托盘原生菜单装载失败：{error}");
                false
            }
        }
    });
}

/// 托盘汇流点的统一叫醒入口：三平台都刷新图标；仅 Linux 刷新原生菜单。两者各自幂等短路，多叫无害。
#[cfg(desktop)]
pub(crate) fn reconcile_tray(app: &tauri::AppHandle) {
    reconcile_tray_icon(app);
    #[cfg(not(any(target_os = "macos", windows)))]
    if tray_interaction_mode(Platform::current()) == TrayInteractionMode::NativeMenu {
        reconcile_tray_menu(app);
    }
}

/// 主进程侧系统通知（`tauri-plugin-notification`）。
///
/// **只给「没有任何 UI 表面可回显」的腿用** —— Linux 原生菜单动作完成或失败后，菜单本身没有
/// notice/toast 层；浮层和主窗仍走各自的应用内反馈，不调用这里。
/// 别把它当通用提示出口：应用内能看见的地方一律走 toast，系统通知会进通知中心/锁屏，成本高得多。
///
/// 失败静默（只记日志）：用户没给通知权限 / 平台不支持时，**通知发不出去不该反过来影响业务动作**
/// ——检查更新本身已经跑完了。
pub(crate) fn notify_user(app: &tauri::AppHandle, title: &str, body: &str) {
    use tauri_plugin_notification::NotificationExt;
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        log::warn!("系统通知发送失败（已忽略）: {e}");
    }
}

/// 原生菜单动作失败的统一反馈。`detail` 必须已经是当前语言的用户文案；原始后端/OS 诊断只写日志，
/// 不得混进本地化通知。
pub(crate) fn notify_menu_action_error(
    app: &tauri::AppHandle,
    lang: crate::i18n::Lang,
    action_key: &str,
    detail: &str,
) {
    let action = crate::i18n::t(lang, action_key);
    let body = crate::i18n::t(lang, crate::i18n::key::TRAY_ACTION_FAILED)
        .replace("{{action}}", &action)
        .replace("{{detail}}", detail);
    notify_user(app, &action, &body);
}

/// `ApiResponse` 失败信封 → 系统通知；成功返回 false，供动作腿继续处理成功结果。
pub(crate) fn notify_menu_response_failure<T>(
    app: &tauri::AppHandle,
    lang: crate::i18n::Lang,
    action_key: &str,
    response: &crate::response::ApiResponse<T>,
) -> bool {
    if response.success {
        return false;
    }
    let diagnostic = response
        .error
        .clone()
        .unwrap_or_else(|| "no diagnostic detail".to_string());
    log::warn!("托盘原生菜单动作失败（{action_key}）: {diagnostic}");
    let user_detail = crate::i18n::t(lang, crate::i18n::key::NATIVE_UNKNOWN_ERROR);
    notify_menu_action_error(app, lang, action_key, &user_detail);
    true
}

fn native_speed_test_notice(lang: i18n::Lang, data: &serde_json::Value) -> Option<String> {
    use i18n::{key, t};

    match data.get("outcome")?.as_str()? {
        "interrupted" => Some(t(lang, key::NATIVE_SPEED_TEST_INTERRUPTED)),
        "completed" => {
            let mut ok = 0;
            let mut failed = 0;
            for result in data.get("results")?.as_object()?.values() {
                match result.as_i64() {
                    Some(-1) => failed += 1,
                    Some(latency) if latency >= 0 => ok += 1,
                    _ => {}
                }
            }
            Some(if failed > 0 {
                t(lang, key::NATIVE_SPEED_TEST_FAILURE_COUNTS)
                    .replace("{{ok}}", &ok.to_string())
                    .replace("{{failed}}", &failed.to_string())
            } else if ok > 0 {
                t(lang, key::NATIVE_SPEED_TEST_COMPLETE)
            } else {
                t(lang, key::NATIVE_SPEED_TEST_NO_MEASUREMENTS)
            })
        }
        _ => None,
    }
}

/// Native tray has no persistent notice area; only receipts that still need user attention
/// produce a localized system notification. A superseded request is owned by its successor.
pub(crate) fn native_exit_selection_notice(
    status: ServerSwitchStatus,
    tracks_rejection: bool,
) -> Option<&'static str> {
    use ServerSwitchStatus::{
        Applied, Deferred, NotRunning, Pending, Rejected, Superseded, Unconfirmed,
    };
    match status {
        Applied | Superseded | NotRunning => None,
        Pending if tracks_rejection => None,
        Pending => Some(crate::i18n::key::TRAY_SWITCH_PENDING),
        Unconfirmed => Some(crate::i18n::key::TRAY_SWITCH_UNCONFIRMED),
        Deferred => Some(crate::i18n::key::TRAY_SWITCH_REQUIRES_APPLY),
        Rejected => Some(crate::i18n::key::NATIVE_SWITCH_REJECTED),
    }
}

/// Update failures carry a text key so the waiting menu action can use its current
/// language. A successful check that already opened the reminder needs no notification.
fn native_update_notice(
    lang: i18n::Lang,
    response: &crate::response::ApiResponse<bool>,
) -> Option<String> {
    use i18n::{key, t};

    let body_key = if response.success {
        if response.data == Some(true) {
            return None;
        }
        key::TRAY_NO_UPDATE_AVAILABLE
    } else {
        response
            .code
            .as_deref()
            .unwrap_or(key::TRAY_UPDATE_CHECK_FAILED)
    };
    Some(t(lang, body_key))
}

/// Renderer-neutral follow-up for the real config_update_mode receipt.
pub(crate) enum NativeRoutingMenuEffect<'a> {
    Silent,
    RevealForReview,
    ReportResponseFailure(&'a crate::response::ApiResponse<crate::commands::config::SaveOutcome>),
    ReportUnknownFailure,
}

pub(crate) fn native_routing_menu_effect(
    result: &Result<crate::response::ApiResponse<crate::commands::config::SaveOutcome>, ()>,
) -> NativeRoutingMenuEffect<'_> {
    use crate::commands::config::SaveOutcome;
    use NativeRoutingMenuEffect::*;

    let Ok(response) = result else {
        return ReportUnknownFailure;
    };
    if !response.success {
        return ReportResponseFailure(response);
    }
    match response.data.as_ref() {
        Some(SaveOutcome::NeedsManual { .. } | SaveOutcome::BlockedByPending) => RevealForReview,
        Some(
            SaveOutcome::Conflict { .. }
            | SaveOutcome::Retryable { .. }
            | SaveOutcome::Rejected { .. },
        ) => ReportUnknownFailure,
        Some(SaveOutcome::Saved { .. }) | None => Silent,
    }
}

/// Interpret the existing takeover receipt without opening a window or applying
/// any changes. The caller must still reject a superseded edit before feedback.
pub(crate) fn native_takeover_requires_review(
    response: &crate::response::ApiResponse<serde_json::Value>,
) -> bool {
    response.code.as_deref() == Some(crate::commands::config::CONFIG_TAKEOVER_BLOCKED_BY_PENDING)
        || response.data.as_ref().is_some_and(|data| {
            data.get("pendingApply").and_then(serde_json::Value::as_bool) == Some(true)
        })
}

/// Linux 原生菜单动作执行（副作用腿）。
///
/// 业务动作**复用 `commands::*` 里那几个 `#[tauri::command]` 函数本体**，不另写一份：它们同时也是浮层
/// 与主窗走的那条路径（`proxy_start` 的「只在核真起来了才广播 proxyStarted」、`config_save` 的
/// 隐私 hash 回填 + 后端权威字段兜底都在里面）。绕过它们直接调 runtime 就会得到一条**语义不同**的
/// 第二实现 —— 那正是本仓反复出现的分叉源。
pub(crate) fn run_menu_action(app: &tauri::AppHandle, action: MenuAction) {
    match action {
        MenuAction::Show => {
            tray::present_main_from_tray(app, TrayMainRequest::RevealFromNativeMenu);
        }
        MenuAction::Quit => crate::exit_lifecycle::queue_quit(app),
        MenuAction::ManageNodes => {
            let lang = i18n::app_lang(app);
            let response =
                tray::present_main_from_tray(app, TrayMainRequest::Navigate(TrayMainTarget::Nodes));
            notify_menu_response_failure(app, lang, i18n::key::TRAY_MANAGE_IN_MAIN, &response);
        }
        MenuAction::OpenSettings => {
            // 与浮层「打开设置」逐字节同一条路径（含轻量模式重建时的首帧种子腿）。
            let lang = i18n::app_lang(app);
            let response = tray::present_main_from_tray(
                app,
                TrayMainRequest::Navigate(TrayMainTarget::Settings),
            );
            notify_menu_response_failure(app, lang, i18n::key::TRAY_OPEN_SETTINGS, &response);
        }
        MenuAction::ToggleProxy => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AppRuntime>();
                let status = state.proxy().status();
                let action = DesktopCoreRead::from_status(&status).tray_proxy_action();
                let (response, action_key) = match action {
                    TrayProxyAction::Start => (
                        // 起核载荷由 `proxy_start` 自己读盘（见其头注），不消费菜单构建时快照。
                        commands::proxy::proxy_start(app.clone(), state, None).await,
                        i18n::key::TRAY_CONNECT,
                    ),
                    TrayProxyAction::Stop => (
                        commands::proxy::proxy_stop_unconditional(app.clone(), state).await,
                        i18n::key::TRAY_DISCONNECT,
                    ),
                    // 起核期 `running=false`，仍必须走 stop；这是自绘托盘已经建立的取消契约。
                    TrayProxyAction::Cancel => (
                        commands::proxy::proxy_stop_unconditional(app.clone(), state).await,
                        i18n::key::TRAY_CANCEL_STARTUP,
                    ),
                };
                let lang = i18n::app_lang(&app);
                match response {
                    Ok(response) => {
                        notify_menu_response_failure(&app, lang, action_key, &response);
                    }
                    Err(()) => notify_menu_action_error(
                        &app,
                        lang,
                        action_key,
                        &i18n::t(lang, i18n::key::NATIVE_UNKNOWN_ERROR),
                    ),
                }
            });
        }
        // Routing uses the same native hot admission as the custom tray.
        MenuAction::Routing(mode) => {
            let Ok(mode) = serde_json::from_value(serde_json::json!(mode)) else {
                return;
            };
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AppRuntime>();
                let response = commands::config::config_update_mode(app.clone(), state, mode).await;
                let lang = i18n::app_lang(&app);
                match native_routing_menu_effect(&response) {
                    NativeRoutingMenuEffect::Silent => {}
                    NativeRoutingMenuEffect::RevealForReview => show_main_window(&app),
                    NativeRoutingMenuEffect::ReportResponseFailure(response) => {
                        notify_menu_response_failure(
                            &app, lang, i18n::key::TRAY_GROUP_MODE, response,
                        );
                    }
                    NativeRoutingMenuEffect::ReportUnknownFailure => notify_menu_action_error(
                        &app,
                        lang,
                        i18n::key::TRAY_GROUP_MODE,
                        &i18n::t(lang, i18n::key::NATIVE_UNKNOWN_ERROR),
                    ),
                }
            });
        }
        MenuAction::Takeover(kind) => {
            let Ok(mode) = serde_json::from_value(serde_json::json!(kind)) else {
                return;
            };
            let intent = TAKEOVER_MENU_INTENT.fetch_add(1, Ordering::SeqCst) + 1;
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AppRuntime>();
                let is_current = || TAKEOVER_MENU_INTENT.load(Ordering::SeqCst) == intent;
                let response = {
                    let _serial = commands::config::TAKEOVER_EDIT_SERIAL.lock().await;
                    if !is_current() {
                        return;
                    }
                    Box::pin(commands::config::apply_takeover_edit(
                        &app, &state, mode, false,
                    ))
                    .await
                };
                if !is_current() {
                    return;
                }
                if native_takeover_requires_review(&response) {
                    show_main_window(&app);
                } else {
                    notify_menu_response_failure(
                        &app,
                        i18n::app_lang(&app),
                        i18n::key::TRAY_GROUP_TAKEOVER,
                        &response,
                    );
                }
            });
        }
        MenuAction::SelectExit(server_id) => {
            use polaris_config_engine::user_config::dns_constants::{
                BLOCK_SERVER_ID, DIRECT_SERVER_ID,
            };

            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AppRuntime>();
                let action_key = if server_id == DIRECT_SERVER_ID {
                    i18n::key::TRAY_MODE_DIRECT
                } else if server_id == BLOCK_SERVER_ID {
                    // 菜单打开后配置仍可能被别的窗口改成 direct；执行腿二次守门，不能只信旧菜单的 disabled。
                    let direct = state
                        .config()
                        .with_current(|config| {
                            config.get("proxyMode").and_then(serde_json::Value::as_str)
                                == Some("direct")
                        })
                        .unwrap_or(false);
                    if direct {
                        let lang = i18n::app_lang(&app);
                        notify_menu_action_error(
                            &app,
                            lang,
                            i18n::key::TRAY_BLOCKED,
                            &i18n::t(lang, i18n::key::TRAY_NO_EFFECT_IN_DIRECT),
                        );
                        return;
                    }
                    i18n::key::TRAY_BLOCKED
                } else {
                    i18n::key::TRAY_NODES
                };
                let node_name = if server_id == DIRECT_SERVER_ID || server_id == BLOCK_SERVER_ID {
                    None
                } else {
                    state
                        .config()
                        .with_current(|config| {
                            config
                                .get("servers")
                                .and_then(serde_json::Value::as_array)
                                .and_then(|servers| {
                                    servers.iter().find(|server| {
                                        server.get("id").and_then(serde_json::Value::as_str)
                                            == Some(server_id.as_str())
                                    })
                                })
                                .and_then(|server| server.get("name"))
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned)
                        })
                        .ok()
                        .flatten()
                };
                let source = crate::runtime::proxy::ExitSelectionSource::NativeMenu { action_key };
                let response =
                    commands::server::server_switch_with_source(&app, &state, &server_id, source)
                        .await;
                let lang = i18n::app_lang(&app);
                match response {
                    Ok(response) => {
                        if notify_menu_response_failure(&app, lang, action_key, &response) {
                            return;
                        }
                        if let Some(receipt) = response.data.as_ref() {
                            if let Some(key) = native_exit_selection_notice(
                                receipt.status(),
                                receipt.tracks_rejection(),
                            ) {
                                let title = i18n::t(lang, action_key);
                                let body = i18n::t(lang, key)
                                    .replace("{{node}}", node_name.as_deref().unwrap_or(&title));
                                notify_user(&app, &title, &body);
                            }
                        } else {
                            notify_menu_action_error(
                                &app,
                                lang,
                                action_key,
                                &i18n::t(lang, i18n::key::NATIVE_UNKNOWN_ERROR),
                            );
                        }
                    }
                    Err(()) => notify_menu_action_error(
                        &app,
                        lang,
                        action_key,
                        &i18n::t(lang, i18n::key::NATIVE_UNKNOWN_ERROR),
                    ),
                }
            });
        }
        MenuAction::SpeedTest => {
            if commands::speedtest::handle_native_speed_test_click()
                == commands::speedtest::NativeSpeedTestClick::StopHandled
            {
                return;
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AppRuntime>();
                let response =
                    commands::speedtest::server_speed_test(app.clone(), state, None, None, None)
                        .await;
                let lang = i18n::app_lang(&app);
                match response {
                    // 用户自己停的，不发通知。
                    Ok(response)
                        if response
                            .data
                            .as_ref()
                            .is_some_and(|data| data["reason"] == "cancelled") => {}
                    Ok(response) if response.success => {
                        let notice = response
                            .data
                            .as_ref()
                            .and_then(|data| native_speed_test_notice(lang, data));
                        match notice {
                            Some(body) => {
                                notify_user(&app, &i18n::t(lang, i18n::key::TRAY_SPEEDTEST), &body)
                            }
                            None => notify_menu_action_error(
                                &app,
                                lang,
                                i18n::key::TRAY_SPEEDTEST,
                                &i18n::t(lang, i18n::key::NATIVE_UNKNOWN_ERROR),
                            ),
                        }
                    }
                    Ok(response)
                        if response.code.as_deref()
                            == Some(commands::speedtest::CODE_CORE_STARTING) =>
                    {
                        notify_user(
                            &app,
                            &i18n::t(lang, i18n::key::TRAY_SPEEDTEST),
                            &i18n::t(lang, i18n::key::NATIVE_SPEED_TEST_CORE_STARTING),
                        );
                    }
                    Ok(response) => {
                        notify_menu_response_failure(
                            &app,
                            lang,
                            i18n::key::TRAY_SPEEDTEST,
                            &response,
                        );
                    }
                    Err(()) => notify_menu_action_error(
                        &app,
                        lang,
                        i18n::key::TRAY_SPEEDTEST,
                        &i18n::t(lang, i18n::key::NATIVE_UNKNOWN_ERROR),
                    ),
                }
            });
        }
        MenuAction::Lock => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AppRuntime>();
                let response =
                    commands::config::config_set_privacy_mode(app.clone(), state, true).await;
                let lang = i18n::app_lang(&app);
                match response {
                    Ok(response) => {
                        notify_menu_response_failure(
                            &app,
                            lang,
                            i18n::key::TRAY_LOCK_NOW,
                            &response,
                        );
                    }
                    Err(()) => notify_menu_action_error(
                        &app,
                        lang,
                        i18n::key::TRAY_LOCK_NOW,
                        &i18n::t(lang, i18n::key::NATIVE_UNKNOWN_ERROR),
                    ),
                }
            });
        }
        MenuAction::EnterLightweight => {
            let intent = tray::capture_manual_lightweight_intent(app);
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let response = tray::queue_manual_lightweight(app.clone(), intent);
                notify_menu_response_failure(
                    &app,
                    i18n::app_lang(&app),
                    i18n::key::TRAY_LIGHTWEIGHT,
                    &response,
                );
            });
        }
        MenuAction::CheckUpdate => {
            let app = app.clone();
            // 与浮层「检查更新」**同一个** command 本体（tray::tray_check_update）：两个入口共用一条链，
            // 不会出现「菜单查到的和浮层查到的不一样」。
            //
            // 结果经系统通知回显（2026-07-28 复审 MED）：此前「已是最新」与「失败」都只入日志 ⇒
            // 用户零反馈。而 **Linux 上原生菜单就是主交互面**（左键递送不可靠，`set_show_menu_on_left_click`
            // 在 appindicator 下是 no-op），点了没动静与按钮坏了完全不可分辨。浮层有 notice 行、
            // 主窗有 toast，原生菜单**没有任何 UI 表面** → `tauri-plugin-notification`（已在 builder
            // 注册 + capability `notification:default` 已授权）是唯一送达路径。
            //
            // `hasUpdate == true` 那一支**刻意不发通知**：提醒窗已经弹在屏幕上了，再叠一条系统通知
            // 就是同一件事说两遍。
            tauri::async_runtime::spawn(async move {
                let response = tray::tray_check_update(app.clone()).await;
                let lang = i18n::app_lang(&app);
                if let Some(body) = native_update_notice(lang, &response) {
                    notify_user(
                        &app,
                        &i18n::t(lang, i18n::key::NATIVE_UPDATE_NOTIFY_TITLE),
                        &body,
                    );
                }
            });
        }
    }
}

#[cfg(test)]
mod tests;
