use super::*;

fn rect(x: f64, y: f64, w: f64, h: f64) -> PhysicalRect {
    PhysicalRect { x, y, w, h }
}
// 单显示器 2000×1200@原点，浮层 536×700，gap=4。
const SCREEN: ScreenArea = ScreenArea {
    left: 0,
    top: 0,
    right: 2000,
    bottom: 1200,
};
const WIN: (u32, u32) = (536, 700);
const GAP: i32 = 4;

#[test]
fn top_edge_centers_on_icon_and_hugs_menu_bar() {
    // 图标在菜单栏中右：x=1000 w=44，y=0 h=48。
    let work = ScreenArea { top: 48, ..SCREEN };
    let (x, y) = overlay_xy(
        Some(rect(1000.0, 0.0, 44.0, 48.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Top,
    );
    assert_eq!(x, 1022 - 268); // icon_cx(1022) - win_w/2(268) = 754，水平居中图标
    assert_eq!(y, 48 + GAP); // 图标下沿 + gap，紧贴菜单栏（不是屏顶+28）
}

#[test]
fn bottom_edge_places_above_icon() {
    let work = ScreenArea {
        bottom: 1160,
        ..SCREEN
    };
    let (_, y) = overlay_xy(
        Some(rect(1000.0, 1160.0, 40.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Bottom,
    );
    assert_eq!(y, 1160 - 700 - GAP);
}

#[test]
fn bottom_overflow_anchor_still_uses_taskbar_work_edge() {
    let work = ScreenArea {
        bottom: 1160,
        ..SCREEN
    };
    // Windows 隐藏图标面板位于工作区内部；锚点上沿比任务栏边界高 72px。
    // 浮层只沿 x 轴跟随图标，底边仍须与普通系统托盘浮层处于同一高度。
    let (_, y) = overlay_xy(
        Some(rect(1500.0, 1088.0, 40.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Bottom,
    );
    assert_eq!(y, work.bottom - 700 - GAP);
}

#[test]
fn left_edge_places_right_of_icon() {
    let work = ScreenArea { left: 48, ..SCREEN };
    let (x, y) = overlay_xy(
        Some(rect(0.0, 500.0, 48.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Left,
    );
    assert_eq!(x, 48 + GAP);
    assert_eq!(y, 520 - 350);
}

#[test]
fn right_edge_places_left_of_icon() {
    let work = ScreenArea {
        right: 1952,
        ..SCREEN
    };
    let (x, y) = overlay_xy(
        Some(rect(1952.0, 500.0, 48.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Right,
    );
    assert_eq!(x, 1952 - 536 - GAP);
    assert_eq!(y, 520 - 350);
}

#[test]
fn degenerate_anchor_falls_back_to_edge_corner() {
    let (x, y) = overlay_xy(
        Some(rect(0.0, 0.0, 0.0, 0.0)),
        SCREEN,
        WIN,
        GAP,
        TrayEdge::Top,
    );
    assert_eq!(x, 2000 - 536 - GAP);
    assert_eq!(y, GAP);
}

#[test]
fn clamps_to_same_negative_coordinate_work_area() {
    let work = ScreenArea {
        left: -2520,
        top: 40,
        right: -48,
        bottom: 1400,
    };
    let (x, y) = overlay_xy(
        Some(rect(-60.0, 1360.0, 40.0, 40.0)),
        work,
        WIN,
        GAP,
        TrayEdge::Bottom,
    );
    assert_eq!(x, -48 - 536);
    assert_eq!(y, work.bottom - 700 - GAP);
    assert_eq!(work.fit_menu(WIN, GAP), WIN);

    let short = ScreenArea::from_origin_size((-1366, 0), (1366, 728));
    let size = short.fit_menu((335, 850), 15);
    assert_eq!(size, (335, 698));
    let (_, y) = overlay_xy(None, short, size, 15, TrayEdge::Bottom);
    assert_eq!(y + size.1 as i32, short.bottom - 15);
}

#[test]
fn reserved_work_edge_breaks_vertical_taskbar_corner_tie() {
    let work = ScreenArea { left: 48, ..SCREEN };
    assert_eq!(
        resolve_tray_edge(
            Some(rect(0.0, 1160.0, 48.0, 40.0)),
            SCREEN,
            work,
            TrayEdge::Bottom,
        ),
        TrayEdge::Left
    );
}

#[test]
fn auto_hidden_taskbar_uses_anchor_with_platform_tie_break() {
    assert_eq!(
        resolve_tray_edge(
            Some(rect(1960.0, 1160.0, 40.0, 40.0)),
            SCREEN,
            SCREEN,
            TrayEdge::Bottom,
        ),
        TrayEdge::Bottom
    );
    assert_eq!(
        resolve_tray_edge(
            Some(rect(1960.0, 0.0, 40.0, 40.0)),
            SCREEN,
            SCREEN,
            TrayEdge::Bottom,
        ),
        TrayEdge::Top
    );
}

#[test]
fn monitor_area_preserves_negative_origin_and_rejects_empty_extent() {
    let area = ScreenArea::from_origin_size((-2520, 40), (2472, 1360));
    assert_eq!(
        area,
        ScreenArea {
            left: -2520,
            top: 40,
            right: -48,
            bottom: 1400,
        },
    );
    assert!(area.is_usable());
    assert!(!ScreenArea::from_origin_size((-2520, 40), (0, 1360)).is_usable());
}
