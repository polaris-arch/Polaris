//! 托盘宿主的观测、驻留与退出守卫；窗口代次和用户打开回执在共享 Rust 所有者。
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::time::Instant;

use tauri::{AppHandle, Manager, WebviewWindow};

pub(super) use polaris_system_integration::tray_overlay::OverlayLifecycle;
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) use polaris_system_integration::tray_overlay::OverlayReveal;
#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
pub(super) use polaris_system_integration::tray_overlay::OverlayOpenAction;

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[derive(Clone, Copy)]
pub(super) struct OverlayOpenProbe {
    pub(super) started: Instant,
    pub(super) cold: bool,
}

#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OverlayRetentionAction {
    None,
    CancelReclaim,
    ScheduleReclaim,
}

/// 配置切换时该怎样处理已存在的浮层计时器。
///
/// case 矩阵：
/// - 值没变：不动（否则任意配置保存都会把 120s 计时器无限续期）；
/// - 关→开：使已有回收任务失效；
/// - 开→关：若浮层已隐藏则立即重新挂 120s 回收，若仍可见则等本次 hide 再挂。
#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
#[must_use]
pub(super) fn overlay_retention_action(
    previous: bool,
    next: bool,
    overlay_hidden: bool,
) -> OverlayRetentionAction {
    if previous == next {
        OverlayRetentionAction::None
    } else if next {
        OverlayRetentionAction::CancelReclaim
    } else if overlay_hidden {
        OverlayRetentionAction::ScheduleReclaim
    } else {
        OverlayRetentionAction::None
    }
}

/// 销毁任意最后一个 WebView 前的纯判据：只为末窗且托盘仍可作为唤出锚点时武装退出守卫。
#[must_use]
pub(super) fn should_arm_last_webview_exit_guard(
    webview_window_count: usize,
    tray_present: bool,
) -> bool {
    webview_window_count == 1 && tray_present
}

/// 只回滚本调用者在失败 destroy 前亲自武装的退出守卫。
///
/// 已经武装不等于归当前销毁腿所有：另一个仍在途的轻量转场可能持有它。因此成功或非 owner
/// 都不得清位，避免重新放开实际要拦截的 `ExitRequested`。
pub(super) fn rollback_owned_exit_guard(
    exit_guard: &AtomicBool,
    destroy_failed: bool,
    armed_by_this_caller: bool,
) {
    if destroy_failed && armed_by_this_caller {
        exit_guard.store(false, Ordering::SeqCst);
    }
}

/// Withdraw a legacy WebView without treating the last-window destroy as Quit.
/// This is the same one-shot Tauri residency guard for main-window memory
/// release, overlay reclaim, and failed overlay setup. Call on the UI lane;
/// after this returns, each caller still owns its separate lifecycle effects.
/// A successful destroy submission is not a physical native-close receipt.
pub(super) fn destroy_webview_preserving_tray_residency(
    app: &AppHandle,
    win: &WebviewWindow,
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
