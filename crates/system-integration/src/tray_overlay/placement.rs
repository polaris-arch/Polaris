//! Pure desktop tray placement in physical pixels. The platform host selects
//! the monitor and applies positioning; neither is owned by this module.

/// Native tray icon bounds in physical pixels. Shell_NotifyIconGetRect already
/// uses the target screen's coordinates, so no second DPI conversion is needed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicalRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// 一块显示器上的物理像素区域，边界采用左闭右开/上闭下开。窗口定位只认它，不把「整屏」与
/// 「扣掉任务栏/Dock/菜单栏后的工作区」混在同一组 `(position, size)` 参数里。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenArea {
    pub fn from_origin_size(position: (i32, i32), size: (u32, u32)) -> Self {
        Self {
            left: position.0,
            top: position.1,
            right: position.0.saturating_add(size.0 as i32),
            bottom: position.1.saturating_add(size.1 as i32),
        }
    }

    pub fn is_usable(self) -> bool {
        self.right > self.left && self.bottom > self.top
    }

    /// Fit the menu itself before positioning it. Scrolling belongs to the
    /// rows, so the footer must remain inside the selected monitor's work area.
    pub fn fit_menu(self, preferred: (u32, u32), gap: i32) -> (u32, u32) {
        let available = |extent: i32| (extent - 2 * gap).max(1) as u32;
        (
            preferred.0.min(available(self.right - self.left)),
            preferred.1.min(available(self.bottom - self.top)),
        )
    }
}

/// 托盘所在的系统边缘；浮层朝相反方向（工作区内部）展开。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEdge {
    Top,
    Bottom,
    Left,
    Right,
}

impl PhysicalRect {
    pub fn is_valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && self.w > 0.0
            && self.h > 0.0
    }
}

fn edge_distance(anchor: PhysicalRect, screen: ScreenArea, edge: TrayEdge) -> f64 {
    match edge {
        TrayEdge::Top => (anchor.y - f64::from(screen.top)).abs(),
        TrayEdge::Bottom => (f64::from(screen.bottom) - (anchor.y + anchor.h)).abs(),
        TrayEdge::Left => (anchor.x - f64::from(screen.left)).abs(),
        TrayEdge::Right => (f64::from(screen.right) - (anchor.x + anchor.w)).abs(),
    }
}

fn work_inset(screen: ScreenArea, work: ScreenArea, edge: TrayEdge) -> i32 {
    match edge {
        TrayEdge::Top => work.top.saturating_sub(screen.top),
        TrayEdge::Bottom => screen.bottom.saturating_sub(work.bottom),
        TrayEdge::Left => work.left.saturating_sub(screen.left),
        TrayEdge::Right => screen.right.saturating_sub(work.right),
    }
    .max(0)
}

/// 从托盘锚点与同屏工作区推断系统栏所在边。工作区有保留边时只在这些边中选离锚点最近者：这能在
/// Windows 竖向任务栏的底角处打破“左/右与底边同距”的歧义，也能在 mac 同时存在顶部菜单栏与
/// 底部/侧边 Dock 时仍选中图标实际所在的顶部。自动隐藏使工作区等于整屏时，再退回四边最近距离；
/// 距离完全相同时保持平台默认（mac 顶、其余底）。
pub fn resolve_tray_edge(
    anchor: Option<PhysicalRect>,
    screen: ScreenArea,
    work: ScreenArea,
    preferred: TrayEdge,
) -> TrayEdge {
    let Some(anchor) = anchor.filter(|anchor| anchor.is_valid()) else {
        return preferred;
    };
    let edges = [
        preferred,
        TrayEdge::Top,
        TrayEdge::Bottom,
        TrayEdge::Left,
        TrayEdge::Right,
    ];
    let has_reserved_edge = edges
        .iter()
        .copied()
        .any(|edge| work_inset(screen, work, edge) > 0);
    let mut best: Option<(TrayEdge, f64)> = None;
    for edge in edges {
        if has_reserved_edge && work_inset(screen, work, edge) == 0 {
            continue;
        }
        let distance = edge_distance(anchor, screen, edge);
        if best.is_none_or(|(_, best_distance)| distance < best_distance) {
            best = Some((edge, distance));
        }
    }
    best.map(|(edge, _)| edge).unwrap_or(preferred)
}

/// 纯几何：由锚点（图标屏幕物理矩形）+ **同屏工作区** + 窗口尺寸 + 系统栏边缘算浮层左上角。
/// 有锚点时只沿系统栏方向按图标中心对齐；垂直于系统栏的坐标始终以工作区边界为准。后者不能取锚点
/// 边缘：Windows 隐藏图标面板里的图标位于工作区内部，拿它定位会把菜单额外抬高一整行。无/退化锚点
/// 时贴该边的右下惯用角。最终只在同一工作区内 clamp，绝不跨回浮层旧屏或主屏。
pub fn overlay_xy(
    anchor: Option<PhysicalRect>,
    work: ScreenArea,
    win_size: (u32, u32),
    gap: i32,
    edge: TrayEdge,
) -> (i32, i32) {
    let wsw = i32::try_from(win_size.0).unwrap_or(i32::MAX);
    let wsh = i32::try_from(win_size.1).unwrap_or(i32::MAX);

    let (x, y) = match anchor.filter(|anchor| anchor.is_valid()) {
        Some(a) => {
            let cx = (a.x + a.w / 2.0).round() as i32 - wsw / 2;
            let cy = (a.y + a.h / 2.0).round() as i32 - wsh / 2;
            match edge {
                TrayEdge::Top => (cx, work.top + gap),
                TrayEdge::Bottom => (cx, work.bottom - wsh - gap),
                TrayEdge::Left => (work.left + gap, cy),
                TrayEdge::Right => (work.right - wsw - gap, cy),
            }
        }
        None => match edge {
            TrayEdge::Top => (work.right - wsw - gap, work.top + gap),
            TrayEdge::Bottom => (work.right - wsw - gap, work.bottom - wsh - gap),
            TrayEdge::Left => (work.left + gap, work.bottom - wsh - gap),
            TrayEdge::Right => (work.right - wsw - gap, work.bottom - wsh - gap),
        },
    };
    let x = x.clamp(work.left, work.right.saturating_sub(wsw).max(work.left));
    let y = y.clamp(work.top, work.bottom.saturating_sub(wsh).max(work.top));
    (x, y)
}

#[cfg(test)]
mod tests;
