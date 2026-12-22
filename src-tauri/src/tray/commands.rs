//! 托盘浮层的 IPC 命令壳：8 个 `#[tauri::command]`（尺寸回报 / renderer-ready 回执 / 收起 /
//! 显示主窗 / 取货待导航屏 / 检查更新 / 退出 / 进入轻量模式）+ 它们的纯函数与状态存取辅助。
//! 从 `tray.rs` 整段搬出（Phase 4A 批 B8）。
//!
//! **只做壳，不持有事务**：`tray_enter_lightweight` 只把转场排回主线程事件循环帧外，转场本体
//! 由兄弟模块 `transition.rs` 独家持有（设计 SoT §A.4 T5：「转场只由一个 owner 持有」）。
//!
//! `lib.rs` 的 `generate_handler![tray::tray_*]` 按**路径**取 `tray::__cmd__*` /
//! `tray::__tauri_command_name_*` 两个包装宏（`tauri-macros` 的 `Handler::parse` 只替换路径末段），
//! 故 façade 必须整体 `pub use commands::*;` 把它们一并再导出——invoke_handler 里的路径因此零改动。

use std::sync::Arc;

use polaris_system_integration::tray_overlay::main_window::{
    TrayMainRequest, TrayMainTarget, TrayMainWindowHost,
};
use polaris_updater::popup::UpdatePopupState;
use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::i18n::{app_lang, key, t};
use crate::response::{ok_void, ApiResponse};
use crate::runtime::{update_popup::show_update_popup, updater::UpdaterRuntime};

#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::placement::{overlay_placement, reposition, set_overlay_size};
use super::transition::enter_lightweight_transition;
use super::window::hide_overlay;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::window::{anchor, TRAY_MAX_HEIGHT_LOGICAL, TRAY_WIDTH};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::window::{cancel_overlay_reveal, fulfill_overlay_reveal, log_open_probe};
use super::TrayOverlay;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::TRAY_LABEL;

/// 浮层量出内容高度后回报 → 设窗高并重定位。没有浮层的宿主仍返回原来的成功信封。
#[tauri::command]
pub fn tray_resize(app: AppHandle, height: f64) -> ApiResponse<()> {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (app, height);

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if let Some(win) = app.get_webview_window(TRAY_LABEL) {
        let h = height.clamp(80.0, TRAY_MAX_HEIGHT_LOGICAL);
        let scale_factor = overlay_placement(&app, anchor(&app))
            .map(|placement| placement.scale_factor)
            .or_else(|| win.scale_factor().ok())
            .unwrap_or(1.0);
        if let Err(e) = set_overlay_size(&win, TRAY_WIDTH, h, scale_factor) {
            log::warn!("托盘浮层尺寸设置失败：{e}");
        }
        reposition(&win);
    }
    ok_void()
}

/// 托盘 renderer 完成 React commit 后的代次化 ready 回执。冷建窗口在此之前始终 hidden；命令声明为
/// async，使兑现腿不在 WebKit IPC 分发栈内直接 show，而是排回下一轮主线程事件循环。
#[tauri::command]
pub async fn tray_renderer_ready(app: AppHandle, generation: u64) -> ApiResponse<()> {
    // Preserve the shared IPC contract even where no tray renderer exists.
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (app, generation);

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let receipt = app.try_state::<TrayOverlay>().and_then(|state| {
            state
                .lifecycle
                .lock()
                .ok()
                .and_then(|mut lifecycle| lifecycle.mark_ready(generation))
        });
        let Some(receipt) = receipt else {
            return ok_void();
        };
        log_open_probe(&app, "renderer-ready", false);
        let callback_app = app.clone();
        if let Err(e) = app.run_on_main_thread(move || {
            fulfill_overlay_reveal(&callback_app, receipt);
        }) {
            log::debug!("托盘浮层上屏投递失败：{e}");
            cancel_overlay_reveal(&app, receipt);
        }
    }
    ok_void()
}

/// 收起浮层（连接/断开/切节点等动作后关闭菜单）。
#[tauri::command]
pub fn tray_hide(app: AppHandle, reason: Option<String>) -> ApiResponse<()> {
    if reason.as_deref() == Some("blur") {
        super::window::hide_overlay_on_blur(&app);
    } else {
        hide_overlay(&app);
    }
    ok_void()
}

/// 显示主窗（「打开主窗口」/「在主窗口管理」/「打开设置」）并收起浮层。复用 `crate::show_main_window`
/// （与托盘图标点击 / 菜单「显示」/ dock 重开同一路径）。
///
/// `screen` 经 [`TrayMainTarget`] 白名单归一。缺失或未知目标只显示主窗，不导航。
///
/// # 三条投递腿，**互补而非互斥**
///
/// 意图的目的地是「主窗的 nav-store」，而它可能处在三种状态，每种只有一条腿够得着：
///
/// 1. **窗在、订阅已挂**（常态）→ 事件腿：`emit_to_main(EVENT_TRAY_OPEN_SCREEN)`，即到即导航。
/// 2. **窗已销毁**（C16 轻量模式）→ 首帧种子腿：`create_main_window` 建窗时把
///    [`TrayOverlay::pending_screen`] 注入 `initialization_script`（`window.__POLARIS_TRAY_SCREEN__`），
///    前端 boot 时同步读一次。事件腿在这里必丢（emit 发生在 webview 装载之前）。
/// 3. **窗在、但 webview 还没挂上订阅**（冷启动/重载后的那一小段）→ **两条都够不着**：
///    种子腿只在建窗那一刻注入（窗已经建好了，不会再注入一次），事件腿 emit 出去没人听 ⇒
///    intent **静默丢失**（窗开了、屏没跳）。这正是 2026-07-28 复审标 NEEDS-REPRO 的那条竞态。
///
/// 修法：**pending 恒写**（不再只在 `!main_alive` 时写），并给前端一条主动取货的通道
/// [`tray_take_pending_screen`]：nav-store 装配时取一发。于是第 3 种状态由「前端就绪后自己来取」覆盖。
///
/// 陈旧意图怎么防：`pending` 是 **take 一次即清**，且事件腿命中的那一路，前端在 `applyTrayScreenIntent`
/// 之后**也会调一次取货**把它清掉（"消费后清"）——不清的话，下次因任何别的原因重建主窗都会被送去设置页。
#[tauri::command]
pub fn tray_show_main(app: AppHandle, screen: Option<String>) -> ApiResponse<()> {
    present_main_from_tray(&app, TrayMainRequest::from_legacy_screen(screen.as_deref()))
}

pub(crate) fn present_main_from_tray(app: &AppHandle, request: TrayMainRequest) -> ApiResponse<()> {
    request.dispatch(&mut TauriTrayMainHost(app));
    ok_void()
}

struct TauriTrayMainHost<'a>(&'a AppHandle);

impl TrayMainWindowHost for TauriTrayMainHost<'_> {
    fn main_window_exists(&mut self) -> bool {
        self.0.get_webview_window("main").is_some()
    }

    fn record_pending_destination(&mut self, target: TrayMainTarget) {
        if let Some(state) = self.0.try_state::<TrayOverlay>() {
            state.pending_screen.record(target);
        }
    }

    fn dismiss_tray_overlay(&mut self) {
        hide_overlay(self.0);
    }

    fn show_main_window(&mut self) {
        crate::show_main_window(self.0);
    }

    fn notify_existing_main_window(&mut self, target: TrayMainTarget) {
        crate::events::emit_to_main(
            self.0,
            crate::events::channel::EVENT_TRAY_OPEN_SCREEN,
            target.as_wire_name(),
        );
    }
}

/// **取走**待导航目标屏（一次性；`create_main_window` 建窗时调）。
///
/// take 语义是刚需：留着的话，用户下次因任何别的原因重建主窗（轻量模式再进再出）都会被送去设置页 ——
/// 一条陈旧意图变成反复发作的跳屏。
pub fn take_pending_screen(app: &AppHandle) -> Option<TrayMainTarget> {
    app.try_state::<TrayOverlay>()
        .and_then(|s| s.pending_screen.take())
}

/// 前端主动取货口 —— [`tray_show_main`] 第 3 条腿（窗在、订阅还没挂）的收货端，兼「消费后清」。
///
/// 主窗 nav-store 装配时调一次：
///  - 有值（事件腿丢了 / 冷启动期间点的托盘）→ 前端据此导航，竞态被补上；
///  - 无值（常态）→ 返回 `None`，零成本。
/// 事件腿命中之后前端**也调一次**，把 `tray_show_main` 恒写下的那份余量清掉，避免它以陈旧意图的
/// 形式活到下一次建窗。
///
/// 返回 [`TrayMainTarget`] 的线名，与首帧脚本和事件腿逐字相同。
#[tauri::command]
pub fn tray_take_pending_screen(app: AppHandle) -> ApiResponse<Option<&'static str>> {
    ApiResponse::ok(take_pending_screen(&app).map(TrayMainTarget::as_wire_name))
}

/// 主窗首帧「托盘目标屏」种子脚本（与 [`theme_boot_script`](super::model::theme_boot_script) 同款注入手法）。
///
/// 只接收 [`TrayMainTarget`]，不将前端输入拼进首帧脚本。
#[must_use]
pub fn tray_screen_boot_script(target: TrayMainTarget) -> String {
    let screen = target.as_wire_name();
    format!("window.__POLARIS_TRAY_SCREEN__ = '{screen}';\n")
}

/// Renderer-neutral receipt for the existing tray check. A successful popup
/// receipt certifies the update window presenter returned success, not that a
/// new update is merely available or that anything has been installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayUpdateCheckReceipt {
    NoUpdate,
    PopupPresented,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayUpdateCheckFailure {
    CheckFailed,
    IncompleteUpdateInfo,
    PopupFailed,
}

impl TrayUpdateCheckFailure {
    pub(crate) const fn message_key(self) -> &'static str {
        match self {
            Self::CheckFailed => key::TRAY_UPDATE_CHECK_FAILED,
            Self::IncompleteUpdateInfo => key::NATIVE_UPDATE_INFO_INCOMPLETE,
            Self::PopupFailed => key::NATIVE_UPDATE_POPUP_FAILED,
        }
    }
}

pub(super) fn tray_update_wire_response(
    receipt: Result<TrayUpdateCheckReceipt, TrayUpdateCheckFailure>,
    localize: impl FnOnce(&'static str) -> String,
) -> ApiResponse<bool> {
    match receipt {
        Ok(TrayUpdateCheckReceipt::NoUpdate) => ApiResponse::ok(false),
        Ok(TrayUpdateCheckReceipt::PopupPresented) => ApiResponse::ok(true),
        Err(error) => {
            let key = error.message_key();
            ApiResponse::err_with_code(localize(key), key)
        }
    }
}

/// Preserve the original WebView invoke envelope. The floating tray uses
/// true to make way for the popup, false for the no-update badge, and an
/// error for its inline failure badge.
#[tauri::command]
pub async fn tray_check_update(app: AppHandle) -> ApiResponse<bool> {
    let state = app.state::<crate::runtime::AppRuntime>();
    let current = app.package_info().version.to_string();
    let popup_app = &app;
    let receipt = check_for_tray_update(&state, current, |updater, popup| async move {
        show_update_popup(popup_app, &updater, popup)
    })
    .await;
    tray_update_wire_response(receipt, |key| t(app_lang(&app), key))
}

/// Renderer callers must use the same live updater, package version, configured
/// release channel and real popup presenter. Call from the existing async
/// lane, not synchronously inside the tray event callback.
pub(crate) async fn check_for_tray_update<F>(
    state: &crate::runtime::AppRuntime,
    current: String,
    present_popup: impl FnOnce(Arc<UpdaterRuntime>, UpdatePopupState) -> F,
) -> Result<TrayUpdateCheckReceipt, TrayUpdateCheckFailure>
where
    F: std::future::Future<Output = Result<(), String>>,
{
    let include_prerelease = state
        .config()
        .load_full()
        .map(|config| crate::commands::updater::app_update_channel_is_prerelease(&config))
        .unwrap_or(false);
    let request = crate::commands::updater::AppUpdateCheckRequest::newer(
        current.clone(),
        Some(include_prerelease),
    );
    let resp = crate::commands::updater::run_app_update_check(state, request).await;
    if !resp.success {
        log::warn!(
            "托盘检查更新失败: {}",
            resp.error.as_deref().unwrap_or("no error detail")
        );
        return Err(TrayUpdateCheckFailure::CheckFailed);
    }
    let data = resp.data.unwrap_or(Value::Null);
    if data.get("hasUpdate").and_then(Value::as_bool) != Some(true) {
        return Ok(TrayUpdateCheckReceipt::NoUpdate);
    }
    let Some(version) = data
        .pointer("/updateInfo/version")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        log::warn!("托盘检查更新：hasUpdate 为真但缺 updateInfo.version，跳过弹窗");
        return Err(TrayUpdateCheckFailure::IncompleteUpdateInfo);
    };
    let popup = UpdatePopupState::remind_with_channel(version, current, include_prerelease);
    match present_popup(Arc::clone(&state.updater), popup).await {
        Ok(()) => Ok(TrayUpdateCheckReceipt::PopupPresented),
        Err(error) => {
            log::warn!("托盘打开更新提醒失败: {error}");
            Err(TrayUpdateCheckFailure::PopupFailed)
        }
    }
}

/// 退出 Polaris：与原生菜单共用可重试准备门，失败通过 IPC 回包且保留运行时。
#[tauri::command]
pub async fn tray_quit(app: AppHandle) -> ApiResponse<()> {
    match crate::exit_lifecycle::request_quit(&app).await {
        Ok(()) => ok_void(),
        Err(error) => {
            log::error!("托盘退出准备失败: {error}");
            ApiResponse::err("后台连接尚未确认关闭，应用保持运行，请重试退出")
        }
    }
}

/// C16 进入轻量模式（command 壳）：**只做排队，不做转场**。
///
/// W18/F1（评审，2026-08-20）：本命令经托盘浮层按钮 invoke。**同步** command 由 tauri-macros 的
/// Blocking 路生成，在 WebView2 `WebResourceRequested` 分发栈（主线程）内直跑——若帧内执行转场，
/// 销毁的恰是**正在处理这条 IPC 的浮层自身**（deferral 未 Complete）+ 主窗，与 W18 真机证实的
/// CloseRequested 帧内销毁死锁同构。`async fn` command 被 tauri spawn 到 tokio worker（帧外，
/// tokio worker 恒非主线程），再经 `run_on_main_thread` 排回主线程**事件循环帧外**执行转场本体
/// （注意：`run_on_main_thread` 从主线程调用是内联直执——async command 保证了调用点不在主线程）。
#[tauri::command]
pub async fn tray_enter_lightweight(app: AppHandle) -> ApiResponse<()> {
    let intent = capture_manual_lightweight_intent(&app);
    queue_manual_lightweight(app, intent)
}

pub(crate) struct ManualLightweightIntent {
    #[cfg(target_os = "linux")]
    owner: Option<crate::window_health::LinuxCloseWindowEpoch>,
}

pub(crate) fn capture_manual_lightweight_intent(app: &AppHandle) -> ManualLightweightIntent {
    #[cfg(not(target_os = "linux"))]
    let _ = app;
    ManualLightweightIntent {
        #[cfg(target_os = "linux")]
        owner: app
            .try_state::<crate::WindowHealth>()
            .map(|health| health.snapshot_linux_close_window()),
    }
}

/// The caller must already be outside the window/IPC dispatch frame.
/// The existing IPC acknowledgment does not certify window destruction.
pub(crate) fn queue_manual_lightweight(
    app: AppHandle,
    intent: ManualLightweightIntent,
) -> ApiResponse<()> {
    let h2 = app.clone();
    if let Err(e) = app.run_on_main_thread(move || {
        #[cfg(target_os = "linux")]
        if !intent.owner.is_some_and(|owner| {
            h2.try_state::<crate::WindowHealth>()
                .is_some_and(|health| health.owns_linux_close_window(owner))
        }) {
            return;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = intent;
        enter_lightweight_transition(h2);
    }) {
        log::warn!("轻量转场排队失败（事件循环已关闭？主窗/浮层保持原状，托盘唤出可用）：{e}");
    }
    ok_void()
}
