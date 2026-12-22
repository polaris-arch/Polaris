//! 托盘浮层几何：物理矩形 / 屏幕工作区 / 系统栏边缘推断 / 定位与尺寸落位（纯几何计算 + 少量
//! `tauri::WebviewWindow` 落位副作用）。从 `tray.rs` 整段搬出（Phase 4A 批 B6）。
//! `use super::window::{anchor, TRAY_EDGE_GAP_LOGICAL}` 回指兄弟模块 `window.rs`（批 B7 落地后
//! 两项已随浮层窗域迁走，此处不再经 façade 中转）。

#[cfg(any(target_os = "macos", target_os = "windows"))]
use tauri::{AppHandle, Manager, PhysicalPosition};
#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
use tauri::{LogicalSize, PhysicalSize, Position, Size};

#[cfg(any(target_os = "macos", target_os = "windows"))]
use super::window::{anchor, TRAY_EDGE_GAP_LOGICAL};

pub(super) use polaris_system_integration::tray_overlay::placement::PhysicalRect;
use polaris_system_integration::tray_overlay::placement::TrayEdge;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use polaris_system_integration::tray_overlay::placement::{overlay_xy, resolve_tray_edge, ScreenArea};

fn edge_attr(edge: TrayEdge) -> &'static str {
    match edge {
        TrayEdge::Top => "top",
        TrayEdge::Bottom => "bottom",
        TrayEdge::Left => "left",
        TrayEdge::Right => "right",
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OverlayPlacement {
    work_area: ScreenArea,
    pub(super) edge: TrayEdge,
    pub(super) scale_factor: f64,
}

#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
pub(super) fn physical_tray_rect(rect: tauri::Rect) -> Option<PhysicalRect> {
    let (Position::Physical(p), Size::Physical(s)) = (rect.position, rect.size) else {
        return None;
    };
    Some(PhysicalRect {
        x: f64::from(p.x),
        y: f64::from(p.y),
        w: f64::from(s.width),
        h: f64::from(s.height),
    })
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn default_tray_edge() -> TrayEdge {
    if cfg!(target_os = "macos") {
        TrayEdge::Top
    } else {
        TrayEdge::Bottom
    }
}

/// 托盘锚点中心点是选屏的唯一权威：不再看浮层窗上一次停留的 `current_monitor()`。Tauri 的
/// `monitor_from_point` 在 Windows 直达 `MonitorFromPoint`，`work_area()` 直达 `GetMonitorInfoW.rcWork`；
/// 因而多屏负坐标、异 DPI 与任务栏保留区都来自同一个 monitor 事实源。无有效锚点才回退主屏。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn overlay_placement(
    app: &AppHandle,
    anchor: Option<PhysicalRect>,
) -> Option<OverlayPlacement> {
    let anchor = anchor.filter(|anchor| anchor.is_valid());
    let monitor = anchor
        .and_then(|anchor| {
            app.monitor_from_point(anchor.x + anchor.w / 2.0, anchor.y + anchor.h / 2.0)
                .ok()
                .flatten()
        })
        .or_else(|| app.primary_monitor().ok().flatten())?;
    let position = monitor.position();
    let size = monitor.size();
    let screen = ScreenArea::from_origin_size((position.x, position.y), (size.width, size.height));
    let monitor_work = monitor.work_area();
    let work = ScreenArea::from_origin_size(
        (monitor_work.position.x, monitor_work.position.y),
        (monitor_work.size.width, monitor_work.size.height),
    );
    let work = if work.is_usable() { work } else { screen };
    Some(OverlayPlacement {
        work_area: work,
        edge: resolve_tray_edge(anchor, screen, work, default_tray_edge()),
        scale_factor: monitor.scale_factor(),
    })
}

/// 首帧前播种托盘边缘，供 CSS 把卡片的透明留白移到**远离**系统栏的一侧；四个方向的外边距总量不变，
/// 所以不会让 `tray_resize` 高度或固定窗宽发生二次抖动。运行期热开到另一块屏时由同一个 setter 更新。
#[cfg(any(target_os = "macos", target_os = "windows", all(desktop, test)))]
pub(super) fn tray_edge_boot_script(edge: TrayEdge) -> String {
    format!(
        r#"(function () {{
  window.__POLARIS_TRAY_EDGE__ = '{edge}';
  function apply() {{
    var el = document.documentElement;
    if (el) el.setAttribute('data-tray-edge', window.__POLARIS_TRAY_EDGE__);
  }}
  window.__POLARIS_SET_TRAY_EDGE__ = function (next) {{
    if (window.__POLARIS_TRAY_EDGE__ === next) return;
    window.__POLARIS_TRAY_EDGE__ = next;
    apply();
  }};
  apply();
  document.addEventListener('readystatechange', apply);
  document.addEventListener('DOMContentLoaded', apply);
}})();"#,
        edge = edge_attr(edge)
    )
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn apply_tray_edge(win: &tauri::WebviewWindow, edge: TrayEdge) {
    let _ = win.eval(format!(
        "window.__POLARIS_SET_TRAY_EDGE__ && window.__POLARIS_SET_TRAY_EDGE__('{}');",
        edge_attr(edge)
    ));
}

/// 把浮层对齐到**托盘图标**并夹回屏内。锚点来自 `TrayIconEvent::Click` 的 `rect`（OS 给的图标屏幕矩形，
/// 本来就是物理像素）。真正的几何在 [`overlay_xy`]（纯函数、可单测）；本函数只负责按锚点中心找
/// monitor/work area、同步 CSS 边缘并下发 `set_position`。取不到显示器信息 → 保持当前位置（不猜坐标）。
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn reposition(win: &tauri::WebviewWindow) {
    let app = win.app_handle();
    let anchor = anchor(app);
    let Some(placement) = overlay_placement(app, anchor) else {
        return;
    };
    let ws = win.outer_size().unwrap_or(PhysicalSize::new(280, 420));
    // gap 按**锚点所在屏**的缩放折成物理像素。Windows 对齐普通托盘弹窗的 12px；macOS 维持
    // 菜单栏面板的 1px。卡片近系统栏侧的 CSS margin 为 0，不再二次叠加透明高度。
    let gap = (TRAY_EDGE_GAP_LOGICAL * placement.scale_factor)
        .round()
        .max(1.0) as i32;
    apply_tray_edge(win, placement.edge);
    let (x, y) = overlay_xy(
        anchor,
        placement.work_area,
        (ws.width, ws.height),
        gap,
        placement.edge,
    );
    let _ = win.set_position(PhysicalPosition::new(x, y));
}

// ── 浮层 React 端 → 主进程的专用薄 command ─────────────────────────────────────

/// 逻辑尺寸按托盘锚点所在屏的缩放折成物理像素。纯函数单测钉住：这里不掺任何装饰边框补偿；
/// Windows 的浮层已经是无装饰窗，目标值就是最终 HWND/viewport 的尺寸。
#[cfg(any(target_os = "windows", all(desktop, test)))]
pub(super) fn overlay_physical_size(
    width: f64,
    height: f64,
    scale_factor: f64,
) -> PhysicalSize<u32> {
    LogicalSize::new(width, height).to_physical(scale_factor)
}

/// Windows 的 TAO 0.35 `set_inner_size` 在这类 transparent + undecorated HWND 上会把请求高度扩大
/// 20px；renderer 的 ResizeObserver 随即把扩大后的 viewport 再上报，形成 420→440→…→720 的正反馈。
/// Win32 `SetWindowPos` 直接设置已无非客户区的 HWND 外框，真机验证其 Window/Client/DWM 三个矩形相等，
/// 因而这里按目标物理尺寸一次落位；不写“减 20”这种只对当前系统样式成立的补丁常量。
#[cfg(target_os = "windows")]
pub(super) fn set_overlay_size(
    win: &tauri::WebviewWindow,
    width: f64,
    height: f64,
    scale_factor: f64,
) -> Result<(), String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    };

    let size = overlay_physical_size(width, height, scale_factor);
    let width = i32::try_from(size.width).map_err(|_| "托盘浮层宽度超出 Win32 范围".to_string())?;
    let height =
        i32::try_from(size.height).map_err(|_| "托盘浮层高度超出 Win32 范围".to_string())?;
    let hwnd = win.hwnd().map_err(|e| e.to_string())?;
    // SAFETY: hwnd 由仍存活的 `WebviewWindow` 持有；调用不保存句柄，只同步改当前无装饰窗的尺寸，
    // 且 SWP_NOMOVE/NOZORDER/NOACTIVATE 保持位置、层级与焦点不变。
    let ok = unsafe {
        SetWindowPos(
            hwnd.0,
            std::ptr::null_mut(),
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error().to_string())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(super) fn set_overlay_size(
    win: &tauri::WebviewWindow,
    width: f64,
    height: f64,
    _scale_factor: f64,
) -> Result<(), String> {
    win.set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())
}
