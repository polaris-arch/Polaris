//! 托盘浮层窗的生命周期与运行期状态存取：锚点/去抖/开窗探针、冷建与预热排队、renderer-ready
//! 展示、统一收起、隐藏后延迟回收与末窗退出守卫。从 `tray.rs` 整段搬出（Phase 4A 批 B7）。
//!
//! 回指 façade 的只有 [`super::TrayOverlay`]（app-managed 状态 owner）与 [`super::TRAY_LABEL`]；
//! 平台相关腿（mac non-activating 宿主、原生聚焦、全局鼠标 monitor）在兄弟模块 `platform.rs`。

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", target_os = "windows"))]
use polaris_system_integration::tray_overlay::{
    ClaimedOverlayReveal, OverlayClick, OverlayLayoutUpdate, OverlayPresenter,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use serde_json::Value;
use tauri::{AppHandle, Manager};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use tauri::{WebviewUrl, WebviewWindowBuilder, WindowEvent};

use super::lifecycle::{
    rollback_owned_exit_guard, should_arm_last_webview_exit_guard,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::lifecycle::{
    overlay_retention_action, OverlayOpenAction, OverlayOpenProbe, OverlayRetentionAction,
    OverlayReveal,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::placement::{
    default_tray_edge, overlay_placement, physical_tray_rect, reposition, tray_edge_boot_script,
};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::placement::PhysicalRect;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::platform::focus_overlay;
#[cfg(target_os = "macos")]
use super::platform::{
    configure_nonactivating_overlay, install_screen_change_observer, remove_mouse_monitor,
};
use super::{TrayOverlay, TRAY_LABEL};

/// 浮层页面入口（vite 多入口产物；dev 态由 devUrl 提供 `/tray.html`）。
#[cfg(any(target_os = "macos", target_os = "windows"))]
const TRAY_PAGE: &str = "tray.html";

/// 浮层「点击窗外即收起」的**替代 dismiss**（defect#3a）。
///
/// 根因：mac 上这个 frameless/辅助窗的 Rust 侧 `WindowEvent::Focused(false)` 递送不可靠（Tauri 已知
/// 类：次级窗口 Focused 事件在 macOS 偶发不触发）→ 只靠它则点窗外不收。DOM 层的 `window.blur` 由
/// WKWebView 在宿主 NSWindow resignKey 时可靠派发（与 `TrayMenu` 已依赖的 `focus` 事件对称）→ 作独立
/// 兜底：失焦即 invoke `tray_hide`（内含 `mark_hidden`，与图标点击去抖一致，不会闪关又弹回）。
///
/// 走 `initialization_script`（主进程注入，先于页面脚本、不受页面 CSP `script-src` 限制；与
/// `update_popup` 同款注入手法）——故**无需**改前端 TS。防御式取 `__TAURI_INTERNALS__.invoke`
/// （Tauri v2 注入的 IPC 桥；缺失即静默不动，非 Tauri 预览态不报错）。
#[cfg(any(target_os = "macos", target_os = "windows"))]
const TRAY_BLUR_DISMISS_JS: &str = r#"
(function () {
  window.addEventListener('blur', function () {
    try {
      var i = window.__TAURI_INTERNALS__;
      if (i && typeof i.invoke === 'function') { i.invoke('tray_hide', { reason: 'blur' }); }
    } catch (e) {}
  });
})();
"#;

/// 浮层窗逻辑宽度（固定；高度由前端量内容后经 [`tray_resize`](super::commands::tray_resize) 自适应）。
/// 卡片 `.tray-menu` 宽 246 + 浮层 CSS 左右各 ~11 外边距（让圆角/1px 边框不贴窗沿被裁）≈ 268。
#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
pub(super) const TRAY_WIDTH: f64 = 268.0;

/// Windows 11 普通托盘弹窗的**可见窗体**与任务栏工作区边界保留 12 逻辑像素。
/// 真机物理点击对照 OneDrive：其 UIA 窗体底边为 `rcWork.bottom - 12`。Polaris 透明宿主还有一段
/// 由高度上限留下的窗内透明尾部，不能把宿主外框的 4px 误当成可见卡片间距。
#[cfg(target_os = "windows")]
pub(super) const TRAY_EDGE_GAP_LOGICAL: f64 = 12.0;
#[cfg(any(target_os = "macos", all(desktop, test, not(target_os = "windows"))))]
pub(super) const TRAY_EDGE_GAP_LOGICAL: f64 = 1.0;

/// Windows 的主视图卡片实测为约 688 逻辑像素高，底部任务栏形态还要加 12px 远侧 margin。
/// 700 上限让超长视图在卡片内滚；宿主的精确尺寸由 [`set_overlay_size`] 保证，不能再走 TAO
/// `set_inner_size`（透明无装饰窗会多出 20px，并被 ResizeObserver 正反馈放大到上限）。
#[cfg(target_os = "windows")]
pub(super) const TRAY_MAX_HEIGHT_LOGICAL: f64 = 700.0;
#[cfg(target_os = "macos")]
pub(super) const TRAY_MAX_HEIGHT_LOGICAL: f64 = 720.0;

/// 用户关闭 `keepTrayMenuWarm` 后，托盘浮层隐藏至此时限才自动回收。
const TRAY_IDLE_RECLAIM_SECS: u64 = 120;

/// 应用级偏好键：true/缺失 = 日常隐藏后保持 WebView warm（默认）；false = 120s 后冷态回收。
#[cfg(any(target_os = "macos", target_os = "windows"))]
const KEEP_TRAY_MENU_WARM_KEY: &str = "keepTrayMenuWarm";

/// 冷建后 renderer 最晚应回报 ready 的时间。超时不把空壳漏给用户，而是回收这次坏实例；下一次点击
/// 可重新创建。正常真机冷建约 237ms，这里留出数量级余量只兜白屏/IPC 断路，不参与日常体验时序。
#[cfg(any(target_os = "macos", target_os = "windows"))]
const TRAY_READY_TIMEOUT_SECS: u64 = 5;

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn store_anchor(app: &AppHandle, rect: tauri::Rect) {
    let Some(rect) = physical_tray_rect(rect) else {
        return;
    };
    if let Some(state) = app.try_state::<TrayOverlay>() {
        if let Ok(mut guard) = state.anchor.lock() {
            *guard = Some(rect);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn anchor(app: &AppHandle) -> Option<PhysicalRect> {
    app.try_state::<TrayOverlay>()
        .and_then(|state| state.anchor.lock().ok().and_then(|g| *g))
}

fn mark_hidden(app: &AppHandle) {
    if let Some(state) = app.try_state::<TrayOverlay>() {
        if let Ok(mut guard) = state.last_hidden.lock() {
            *guard = Some(Instant::now());
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn time_since_overlay_hidden(app: &AppHandle) -> Option<Duration> {
    app.try_state::<TrayOverlay>()
        .and_then(|state| state.last_hidden.lock().ok().and_then(|g| *g))
        .map(|hidden_at| hidden_at.elapsed())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn begin_open_probe(app: &AppHandle, cold: bool) {
    if let Some(state) = app.try_state::<TrayOverlay>() {
        if let Ok(mut probe) = state.open_probe.lock() {
            probe.get_or_insert(OverlayOpenProbe {
                started: Instant::now(),
                cold,
            });
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn clear_open_probe(app: &AppHandle) {
    if let Some(state) = app.try_state::<TrayOverlay>() {
        if let Ok(mut probe) = state.open_probe.lock() {
            *probe = None;
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn log_open_probe(app: &AppHandle, stage: &str, take: bool) {
    let probe = app.try_state::<TrayOverlay>().and_then(|state| {
        state
            .open_probe
            .lock()
            .ok()
            .and_then(|mut probe| if take { probe.take() } else { *probe })
    });
    if let Some(probe) = probe {
        log::info!(
            "托盘浮层时延: stage={stage}, cold={}, elapsed_ms={}",
            probe.cold,
            probe.started.elapsed().as_millis()
        );
    }
}

/// 统一收起浮层：隐藏窗口 + 记隐藏时刻（去抖）+（mac）拆掉全局鼠标监听器。所有「收起」入口
/// （Focused(false) / 点图标 toggle / tray_hide / tray_show_main / tray_enter_lightweight / 全局 monitor
/// handler）都走此函数，保证 monitor 与浮层可见性同生命周期（show 装、任一 hide 拆），不泄漏。
pub(super) fn hide_overlay(app: &AppHandle) {
    hide_overlay_with_reason(app, true);
}

pub(super) fn hide_overlay_on_blur(app: &AppHandle) {
    hide_overlay_with_reason(app, false);
}

fn hide_overlay_with_reason(app: &AppHandle, explicit: bool) {
    let should_reclaim = app.get_webview_window(TRAY_LABEL).is_some_and(|w| {
        let was_visible = w.is_visible().unwrap_or(false);
        if was_visible {
            #[cfg(target_os = "macos")]
            let _ = w.eval("window.__POLARIS_NATIVE_HOVER__?.(-1, -1);");
            let _ = w.hide();
        }
        was_visible
    });
    if let Some(state) = app.try_state::<TrayOverlay>() {
        if let Ok(mut lifecycle) = state.lifecycle.lock() {
            lifecycle.dismiss(should_reclaim, explicit);
        }
    }
    // Only a real visible→hidden transition owns debounce/monitor/reclaim work.
    // Explicit cancellation above still applies when no window exists yet.
    if !should_reclaim {
        if explicit {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            clear_open_probe(app);
        }
        return;
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    clear_open_probe(app);
    mark_hidden(app);
    #[cfg(target_os = "macos")]
    remove_mouse_monitor(app);
    if should_reclaim && !overlay_keeps_warm(app) {
        schedule_overlay_reclaim(app);
    }
}

/// 创建一代浮层窗。调用方保证它已跳出托盘点击分发帧；`generation` 同时注入 renderer，ready 回执
/// 必须携带同一代次才有资格上屏。**非致命**：失败返回 `None`，不自作主张唤出主窗。
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn build_overlay(app: &AppHandle, generation: u64) -> Option<tauri::WebviewWindow> {
    if let Some(win) = app.get_webview_window(TRAY_LABEL) {
        return Some(win); // 已建（幂等）
    }

    let initial_edge = overlay_placement(app, anchor(app))
        .map(|placement| placement.edge)
        .unwrap_or_else(default_tray_edge);
    let edge_script = tray_edge_boot_script(initial_edge);
    // The CSS platform token is a build-target fact, not a renderer query.
    #[cfg(target_os = "macos")]
    const TRAY_OS: &str = "mac";
    #[cfg(target_os = "windows")]
    const TRAY_OS: &str = "win";
    let initialization_script = format!(
        "window.__POLARIS_TRAY_GENERATION__ = {generation};\nwindow.__POLARIS_TRAY_OS__ = '{TRAY_OS}';\n{edge_script}\n{TRAY_BLUR_DISMISS_JS}"
    );
    let mut builder = WebviewWindowBuilder::new(app, TRAY_LABEL, WebviewUrl::App(TRAY_PAGE.into()))
        .title("Polaris")
        // DOM `blur` → tray_hide 的替代 dismiss（defect#3a，mac Rust 侧 Focused 递送不可靠时兜底）。
        .initialization_script(initialization_script)
        .inner_size(TRAY_WIDTH, 420.0)
        .resizable(false)
        .visible(false);
    // Keep the first paint in sync with the main window until config_get returns.
    if let Some(theme) = super::native_theme_override(super::ui_theme(app).as_deref()) {
        builder =
            builder.initialization_script(super::theme_boot_script(theme == tauri::Theme::Dark));
    }
    #[cfg(target_os = "macos")]
    if let Some(script) = crate::i18n::webview_system_languages_script() {
        builder = builder.initialization_script(script);
    }
    // WebView2 启动参数（图形逃生门 `--disable-gpu`）：四个建窗点同值，唯一真值在 graphics_compat。
    if let Some(args) = crate::graphics_compat::webview_additional_browser_args() {
        builder = builder.additional_browser_args(args);
    }

    // ── 桌面独有的窗口装饰/层级属性，整组收进一个 `cfg(desktop)` ──
    //
    // 这五个方法**全部**来自 Tauri 的 `#[cfg(desktop)] impl WebviewWindowBuilder`
    // （tauri 2.11.5 `src/webview/webview_window.rs:445`，同块还有 menu / fullscreen / icon /
    // shadow / parent 等）—— 移动端没有窗口装饰、任务栏与 z-order 这些概念，整组在 mobile 上不存在。
    // 逐个撞着修会一个一个来（rustc 对同一条链只报第一个未知方法：本批就先只看见 `minimizable`，
    // 修完才露出 `maximizable`），故按**那个 impl 块**一次性划线。
    //
    // 挪到链尾而不是逐个 `#[cfg]`：属性宏加不进方法链中段；这几个方法各设一个独立字段，
    // 调用先后不影响结果，桌面行为逐字节不变。
    //
    // TODO(mobile) 运行期语义仍待做：Tauri 2 在 mobile 上**不支持多窗口**，这两个次级窗
    // （托盘浮层 / 更新弹窗）在移动端根本不该被创建。本批只做编译隔离；建窗调用点的门控随
    // 移动端触发面（前台服务通知 / 商店更新通道）一起定，见 `app_tray` 模块文档的裁定表。
    #[cfg(desktop)]
    {
        builder = builder
            .minimizable(false)
            .maximizable(false)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true);
    }

    // non-activating 浮层会在 Polaris 不是前台 app 时接收用户的第一次点击。Wry 的 WKWebView 默认
    // `acceptsFirstMouse:` 为 false，因此这里复用 Tauri 开关把首击交给 WebView。注意：它只管“首击是否
    // click-through”，不负责 AppKit first responder；后者在 `configure_nonactivating_overlay` 改 style mask
    // 后按 Tao 自身的同一不变式恢复。仍不调用 `set_focus()`，因此不会顺带激活 Polaris 主窗。
    #[cfg(target_os = "macos")]
    {
        builder = builder.accept_first_mouse(true);
    }

    // mac/win：透明窗 + **关系统窗口阴影**。阴影沿的是**窗口矩形**（不是卡片圆角），透明窗上就成了卡片外
    // 那圈灰边/「波纹」——真机实拍确认，故恒关。无箭头「面板风」质感改由前端承担：卡片 1px 边框定边 +
    // 贴菜单栏 native 间隙（`tray-overlay.css`），**不再画 CSS box-shadow**（defect#2「不该有的阴影」——
    // 透明窗上的 CSS 阴影会被 body overflow:hidden 裁成硬边=「截断」观感，一并去掉）。
    // 且此处**不设 background_color**：它会给 webview 铺一层实底，压掉 transparent。
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        builder = builder.transparent(true).shadow(false);
    }

    let win = match builder.build() {
        Ok(w) => w,
        Err(e) => {
            log::warn!("托盘浮层窗创建失败（主窗仍可从 Dock/任务栏唤出）：{e}");
            return None;
        }
    };

    // A selection made during construction could not reach this window yet.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let _ = win.set_theme(super::native_theme_override(
        super::ui_theme(app).as_deref(),
    ));
    #[cfg(target_os = "macos")]
    if let Err(e) = configure_nonactivating_overlay(&win) {
        log::warn!("托盘浮层 non-activating 宿主配置失败，本代窗口不展示：{e}");
        if let Err(destroy_err) = destroy_overlay_preserving_tray_residency(app, &win) {
            log::warn!("托盘浮层宿主配置失败后的回收也失败：{destroy_err}");
        }
        return None;
    }

    // 失焦即收起（点窗外 / 切到别的 app）：菜单语义。走 hide_overlay 统一拆 mac 全局监听器（defect#3）。
    // （W13 的明暗信号源不挂这里：本窗限时存活——轻量转场与 120s 空闲回收都会销毁它；
    // Win 直读注册表真值、Linux 留窗口探测链，均见 lib.rs 的 system_dark_bg。）
    let app_handle = app.clone();
    win.on_window_event(move |event| match event {
        WindowEvent::Focused(false) => hide_overlay_on_blur(&app_handle),
        // 腿 B 的**跨平台**半边。tao 0.35.3 把 Windows 的 `WM_DPICHANGED` 与 macOS 的
        // `windowDidChangeBackingProperties` 都归一到这一个事件 —— 也就是「混合 DPI 多显示器把窗
        // 拖过去」那一档，而那正是 Windows 上最常见的形态（主屏 150% + 副屏 100%）。
        //
        // Windows 上它是**唯一**够得着的原生信号：`WM_DISPLAYCHANGE`（同 DPI 改分辨率、插拔显示器）
        // 要自己 subclass 窗口过程才拿得到，那是给一条腿换一整套 UI 线程风险；那一半交给前端的
        // media query 腿 —— WebView2 就是 Blink，本仓已在 Blink 上实测过（见
        // `ui/src/tray/tray-menu-height.ts::screenMetricQueries`）。macOS 那一半由
        // [`install_screen_change_observer`](super::platform::install_screen_change_observer) 兜。
        //
        // **不是正反馈环**：我们经 [`tray_resize`](super::commands::tray_resize) 改的是窗**尺寸**，
        // 尺寸变化不产生 DPI 变化；本分支的触发源全在窗外（系统改缩放 / 窗被拖过 DPI 边界），
        // 与 `Resized` / `Moved` 那两个「我们自己改出来的」事件在结构上不是一类。
        WindowEvent::ScaleFactorChanged { .. } => notify_screen_change_remeasure(&app_handle),
        _ => {}
    });
    // macOS 的权威屏幕信号：`NSApplicationDidChangeScreenParametersNotification` 覆盖显示器增删、
    // 分辨率、缩放与排布变化 —— 正是 `ScaleFactorChanged`（只跟 backing scale 走）够不着的那一半。
    // mac 上这一半没有别人守：前端 media query 腿在 WKWebView 上未核实。
    #[cfg(target_os = "macos")]
    install_screen_change_observer(app);
    Some(win)
}

/// 屏幕参数变化时叫 renderer 重量一次窗高（腿 B 的**宿主**半边，三条触发源共用的出口）。
///
/// # 为什么由宿主推
///
/// 「屏幕参数变了」这件事只有系统知道。前端那条 `matchMedia` 腿在 Windows（WebView2 = Blink）上
/// 已实测可用，在 macOS 的 WKWebView 上**未核实** —— 而它一旦沉默，用户看到的就是被裁掉底部
/// 「退出」的菜单。故权威信号取平台原生的那一个，media query 降为廉价的次级触发。
///
/// # 为什么不是监听自己这个窗的 `Resized` / `Moved`
///
/// 窗尺寸正是我们经 [`tray_resize`](super::commands::tray_resize) 改的，监听它会形成
/// 「改尺寸 → 收事件 → 重量 → 改尺寸」的正反馈环——[`TRAY_MAX_HEIGHT_LOGICAL`] 的注释里就记着
/// 一次被 ResizeObserver 推到上限的实例。屏幕参数不是我们改的，结构上没有这个环。
///
/// # 窗不存在即 no-op
///
/// 屏幕换代与「用户想看菜单」无关，为一条状态通知去冷建 WebView 是净亏（`keepTrayMenuWarm=false`
/// 时窗本来就该躺在回收态）；下一次展开的腿 A 本来就会量。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn notify_screen_change_remeasure(app: &AppHandle) {
    let Some(win) = app.get_webview_window(TRAY_LABEL) else {
        return;
    };
    // 走腿 A 那条**既有** eval 桥（[`show_ready_overlay`] 里的同一个全局），不新开 IPC 通道、
    // 不新增第二个全局：geometry 只重量，不表示窗口已展开或恢复交互。
    WebOverlayPresenter { window: &win }
        .refresh_overlay_layout(OverlayLayoutUpdate::GeometryChanged);
}

/// 把冷建排到托盘点击回调返回之后：W18 已证实 WebView 建/销不能跑在 OS 消息分发栈内；同一纪律
/// 适用于托盘 `Click` 回调。renderer 未 ready 前窗口保持 hidden，避免空壳和加载期 blur 竞态。
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn queue_overlay_build(app: &AppHandle, generation: u64) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let callback_app = app.clone();
        let _ = app.run_on_main_thread(move || {
            let still_current = callback_app
                .try_state::<TrayOverlay>()
                .is_some_and(|state| {
                    state
                        .lifecycle
                        .lock()
                        .ok()
                        .is_some_and(|lifecycle| lifecycle.build_is_current(generation))
                });
            if !still_current {
                return;
            }

            let win = build_overlay(&callback_app, generation);
            if let Some(state) = callback_app.try_state::<TrayOverlay>() {
                if let Ok(mut lifecycle) = state.lifecycle.lock() {
                    lifecycle.build_finished(generation, win.is_some());
                }
            }
            if win.is_none() {
                clear_open_probe(&callback_app);
                return;
            }
            schedule_overlay_ready_timeout(&callback_app, generation);
        });
    });
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn schedule_overlay_ready_timeout(app: &AppHandle, generation: u64) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(TRAY_READY_TIMEOUT_SECS)).await;
        let callback_app = app.clone();
        let _ = app.run_on_main_thread(move || {
            let timed_out = callback_app
                .try_state::<TrayOverlay>()
                .is_some_and(|state| {
                    state
                        .lifecycle
                        .lock()
                        .ok()
                        .is_some_and(|lifecycle| lifecycle.waiting_for_renderer(generation))
                });
            if timed_out {
                log::warn!(
                    "托盘浮层 renderer 在 {TRAY_READY_TIMEOUT_SECS}s 内未就绪，回收本代 WebView"
                );
                destroy_overlay(&callback_app);
            }
        });
    });
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn cancel_overlay_reveal(app: &AppHandle, receipt: OverlayReveal) {
    if let Some(state) = app.try_state::<TrayOverlay>() {
        if let Ok(mut lifecycle) = state.lifecycle.lock() {
            lifecycle.cancel_reveal(receipt);
        }
    }
}

/// Both a warm click and a queued cold-ready callback must claim the same
/// one-shot owner receipt. This must run on the UI lane; don't hold the
/// lifecycle lock through the platform show/reposition/focus operations.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn fulfill_overlay_reveal(app: &AppHandle, receipt: OverlayReveal) {
    let Some(win) = app.get_webview_window(TRAY_LABEL) else {
        cancel_overlay_reveal(app, receipt);
        return;
    };
    let claimed = app.try_state::<TrayOverlay>().and_then(|state| {
        state
            .lifecycle
            .lock()
            .ok()
            .and_then(|mut lifecycle| lifecycle.claim_reveal(receipt))
    });
    if let Some(claimed) = claimed {
        show_ready_overlay(app, &win, claimed);
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn show_ready_overlay(
    app: &AppHandle,
    win: &tauri::WebviewWindow,
    claimed: ClaimedOverlayReveal,
) {
    invalidate_overlay_reclaim(app);
    if let Err(e) = claimed.present(&mut WebOverlayPresenter { window: win }) {
        log::warn!("托盘浮层显示失败：{e}");
        return;
    }
    log_open_probe(app, "shown", true);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
struct WebOverlayPresenter<'a> {
    window: &'a tauri::WebviewWindow,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
impl OverlayPresenter for WebOverlayPresenter<'_> {
    type ShowError = tauri::Error;

    fn place_against_anchor(&mut self) {
        reposition(self.window);
    }

    fn show_overlay(&mut self) -> tauri::Result<()> {
        self.window.show()
    }

    fn refresh_overlay_layout(&mut self, update: OverlayLayoutUpdate) {
        // Only the claimed success path emits Shown: a warm nonactivating
        // panel can become visible without a DOM focus event.
        let script = match update {
            OverlayLayoutUpdate::Shown => "window.__POLARIS_TRAY_REMEASURE__?.('show');",
            OverlayLayoutUpdate::GeometryChanged => "window.__POLARIS_TRAY_REMEASURE__?.('geometry');",
        };
        let _ = self.window.eval(script);
    }

    fn take_overlay_input(&mut self) {
        focus_overlay(self.window);
    }
}

/// macOS/Windows 托盘左/右键入口（由 `lib.rs` 的 `on_tray_icon_event` 调）。
///
/// 可见 → 隐藏（toggle off）；不可见 → 定位到托盘所在屏角 + 显示 + 聚焦。
/// 浮层创建失败 → 本次点击 no-op；不把「托盘菜单」意图突然放大成主窗。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn toggle_overlay(app: &AppHandle, rect: Option<tauri::Rect>) {
    // 事件 rect 自身就是物理像素，不依赖浮层窗是否已建、当前落在哪块屏。先存锚点，冷建与热开共用；
    // 即便本次点击是关闭，下次打开也从最新托盘位置起步。
    if let Some(rect) = rect {
        store_anchor(app, rect);
    }
    let existing = app.get_webview_window(TRAY_LABEL);
    let visible = existing
        .as_ref()
        .is_some_and(|win| win.is_visible().unwrap_or(false));
    match OverlayClick::classify(visible, || time_since_overlay_hidden(app)) {
        OverlayClick::DismissVisible => {
            hide_overlay(app);
            return;
        }
        OverlayClick::SuppressReopen => return,
        OverlayClick::RequestOpen => {}
    }
    let action = app.try_state::<TrayOverlay>().and_then(|state| {
        state
            .lifecycle
            .lock()
            .ok()
            .map(|mut lifecycle| lifecycle.request_open(existing.is_some()))
    });
    let Some(action) = action else {
        return;
    };
    begin_open_probe(app, !matches!(action, OverlayOpenAction::ShowNow { .. }));
    invalidate_overlay_reclaim(app);
    match action {
        OverlayOpenAction::ShowNow { receipt } => fulfill_overlay_reveal(app, receipt),
        OverlayOpenAction::AwaitReady => {}
        OverlayOpenAction::QueueBuild { generation } => {
            queue_overlay_build(app, generation);
        }
    }
}

/// 使所有已排队的隐藏回收任务失效。Relaxed 足够：代次只承担去重，不承载其他内存可见性。
fn invalidate_overlay_reclaim(app: &AppHandle) -> u64 {
    app.try_state::<TrayOverlay>()
        .map(|state| state.reclaim_generation.fetch_add(1, Ordering::Relaxed) + 1)
        .unwrap_or(0)
}

/// 当前托盘浮层是否按用户偏好保持 warm。状态尚未 manage 时回落出厂默认 true。
fn overlay_keeps_warm(app: &AppHandle) -> bool {
    app.try_state::<TrayOverlay>()
        .is_none_or(|state| state.keep_warm.load(Ordering::Relaxed))
}

/// warm 开启时在托盘就绪后后台预建隐藏 renderer。复用冷开同一套代次、主线程建窗和 ready 超时机制；
/// 唯一差异是不登记打开请求，所以预热完成不会抢焦点或露出窗口。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn prewarm_overlay_if_enabled(app: &AppHandle) {
    if !overlay_keeps_warm(app) || !crate::tray::tray_present(app) {
        return;
    }
    let window_exists = app.get_webview_window(TRAY_LABEL).is_some();
    let generation = app.try_state::<TrayOverlay>().and_then(|state| {
        state
            .lifecycle
            .lock()
            .ok()
            .and_then(|mut lifecycle| lifecycle.request_prewarm(window_exists))
    });
    if let Some(generation) = generation {
        log::debug!("托盘浮层 warm 开启：后台预建隐藏 renderer（generation={generation}）");
        queue_overlay_build(app, generation);
    }
}

/// 从 ConfigManager 的原始配置缓存同步 `keepTrayMenuWarm`，并即时兑现开关变化。
///
/// 复用 `event:configChanged` 的 Rust 监听，不新增 IPC/第二份持久化状态。调用点只有启动初始化与配置变更
/// 事件；不能挂进 30s 托盘自愈轮询，否则 warm=false 时会不断重排计时器、WebView 永不回收。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn reconcile_overlay_retention(app: &AppHandle) {
    let next = app
        .try_state::<crate::runtime::AppRuntime>()
        .and_then(|rt| {
            rt.config()
                .with_current(|cfg| {
                    cfg.get(KEEP_TRAY_MENU_WARM_KEY)
                        .and_then(Value::as_bool)
                        .unwrap_or(true)
                })
                .ok()
        })
        .unwrap_or(true);
    let Some(state) = app.try_state::<TrayOverlay>() else {
        return;
    };
    let previous = state.keep_warm.swap(next, Ordering::Relaxed);
    let overlay_hidden = app
        .get_webview_window(TRAY_LABEL)
        .is_some_and(|win| !win.is_visible().unwrap_or(false));
    // 用户可能恰在启动预热的建窗窗口内关掉 warm：此刻 WebView 尚不存在，但 120s 回收任务仍须挂上，
    // 否则 build 随后完成后会成为永不回收的隐藏 renderer。
    let overlay_building = state
        .lifecycle
        .lock()
        .ok()
        .is_some_and(|lifecycle| lifecycle.building());
    match overlay_retention_action(previous, next, overlay_hidden || overlay_building) {
        OverlayRetentionAction::None => {}
        OverlayRetentionAction::CancelReclaim => {
            invalidate_overlay_reclaim(app);
            log::debug!("托盘浮层保持 warm：已取消隐藏回收任务");
        }
        OverlayRetentionAction::ScheduleReclaim => {
            schedule_overlay_reclaim(app);
            log::debug!("托盘浮层关闭 warm：已恢复隐藏回收任务");
        }
    }
    if next {
        prewarm_overlay_if_enabled(app);
    }
}

/// 隐藏后延迟回收托盘 WebView。任务到点后回主线程复核「代次未变化 + 仍隐藏」才销毁；期间任何
/// reopen/hide/destroy 都会换代，因此不会出现旧计时器把刚打开的菜单关掉。
fn schedule_overlay_reclaim(app: &AppHandle) {
    let generation = invalidate_overlay_reclaim(app);
    if generation == 0 {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(TRAY_IDLE_RECLAIM_SECS)).await;
        let callback_app = app.clone();
        let _ = app.run_on_main_thread(move || {
            let is_current = callback_app
                .try_state::<TrayOverlay>()
                .is_some_and(|state| {
                    state.reclaim_generation.load(Ordering::Relaxed) == generation
                });
            if !is_current {
                return;
            }
            // 配置事件正常会使 generation 失效；这里再读一次运行期镜像，兜事件递送失败/竞态，
            // 绝不在用户已开启 warm 后销毁浮层。
            if overlay_keeps_warm(&callback_app) {
                return;
            }
            let Some(win) = callback_app.get_webview_window(TRAY_LABEL) else {
                return;
            };
            if win.is_visible().unwrap_or(false) {
                return;
            }
            if destroy_overlay(&callback_app) {
                log::debug!("托盘浮层隐藏超时，已回收 WebView");
            }
        });
    });
}

/// 销毁托盘浮层前，若它已是**最后一个原生窗口**且托盘仍在，则武装一次 C16 退出守卫。
///
/// Tauri 会把末窗 `destroy()` 折成一次 `RunEvent::ExitRequested`。主窗已进入轻量态后，托盘浮层的
/// 2 分钟空闲回收正好会成为「销毁末窗」：若只在主窗销毁前武装 [`crate::LightweightState`]，那次守卫
/// 早已被消费，浮层回收便会把整个应用（连同托盘/代理）一起退出。这里把**每一次有意的末窗回收**都接到
/// 同一条一次性守卫上；显式退出仍先置 `QuitState`，不会被它拦住。
///
/// Polaris 的窗口宿主全部由 `WebviewWindowBuilder` 创建，故按 `webview_windows()` 计数；若还有主窗、更新
/// 提示或仪表盘，本次销毁不会触发退出，提前置位会留下陈旧守卫，可能误拦后续 OS 退出。
fn destroy_overlay_preserving_tray_residency(
    app: &AppHandle,
    win: &tauri::WebviewWindow,
) -> tauri::Result<()> {
    let armed = should_arm_last_webview_exit_guard(
        app.webview_windows().len(),
        crate::tray::tray_present(app),
    ) && app
        .state::<crate::LightweightState>()
        .0
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok();

    let result = win.destroy();
    // destroy 失败不会产生 ExitRequested；只撤销本函数亲自置的那一位，不能误清别的轻量转场。
    rollback_owned_exit_guard(
        &app.state::<crate::LightweightState>().0,
        result.is_err(),
        armed,
    );
    result
}

/// 立即销毁浮层。仅 renderer-ready 超时与关闭 warm 后的隐藏超时调用；主窗口轻量转场不得调用，
/// 否则 `keepTrayMenuWarm=true` 会被另一个无关开关静默覆盖。
fn destroy_overlay(app: &AppHandle) -> bool {
    invalidate_overlay_reclaim(app);
    #[cfg(target_os = "macos")]
    remove_mouse_monitor(app);
    let destroyed = if let Some(win) = app.get_webview_window(TRAY_LABEL) {
        match destroy_overlay_preserving_tray_residency(app, &win) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("托盘浮层 WebView 提前回收失败：{e}");
                false
            }
        }
    } else {
        true
    };
    if destroyed {
        if let Some(state) = app.try_state::<TrayOverlay>() {
            if let Ok(mut lifecycle) = state.lifecycle.lock() {
                lifecycle.reset();
            }
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        clear_open_probe(app);
    }
    destroyed
}
