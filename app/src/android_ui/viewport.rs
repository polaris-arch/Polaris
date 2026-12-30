//! Coordinates received from the current Android surface, in physical pixels.

use std::cell::Cell;

use polaris_application_ui::home_adaptive::MobileHomeGeometry;
use polaris_application_ui::mobile_chrome::{
    DockEdge, NAVIGATION_MARGIN, NAVIGATION_TABS, NAVIGATION_TAP,
};

pub(super) const SIDE_RAIL_STRIP: f32 = 64.0;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct HomeLayoutInput {
    pub geometry: MobileHomeGeometry,
    pub text_scale: f32,
    pub rtl: bool,
    pub running: bool,
}

impl HomeLayoutInput {
    pub fn should_publish(self, last: &Cell<Option<Self>>) -> bool {
        // Replacing the Slint lane model dismisses its drill-ins and rule picker.
        // A service wake can change the data while using the same layout.
        last.replace(Some(self)) != Some(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn read(values: &[i32]) -> Self {
        Self {
            left: values[0],
            top: values[1],
            right: values[2],
            bottom: values[3],
        }
    }

    fn fits(self, width: i32, height: i32) -> bool {
        (0..=width).contains(&self.left)
            && (self.left..=width).contains(&self.right)
            && (0..=height).contains(&self.top)
            && (self.top..=height).contains(&self.bottom)
    }

    fn area(self) -> i64 {
        i64::from(self.right - self.left) * i64::from(self.bottom - self.top)
    }

    fn intersect(self, other: Self) -> Self {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        Self {
            left,
            top,
            right: self.right.min(other.right).max(left),
            bottom: self.bottom.min(other.bottom).max(top),
        }
    }

    fn without(self, region: Region) -> Vec<Self> {
        let mut blocked = region.bounds;
        if region.separates && region.vertical {
            blocked.top = self.top;
            blocked.bottom = self.bottom;
        } else if region.separates {
            blocked.left = self.left;
            blocked.right = self.right;
        }
        let blocked = self.intersect(blocked);
        if !region.separates && blocked.area() == 0 {
            return vec![self];
        }
        [
            Self {
                right: blocked.left.min(self.right),
                ..self
            },
            Self {
                left: blocked.right.min(self.right),
                ..self
            },
            Self {
                left: blocked.left,
                right: blocked.right,
                bottom: blocked.top.min(self.bottom),
                ..self
            },
            Self {
                left: blocked.left,
                right: blocked.right,
                top: blocked.bottom.min(self.bottom),
                ..self
            },
        ]
        .into_iter()
        .filter(|rect| rect.area() > 0)
        .collect()
    }
}

#[derive(Clone, Copy)]
struct Region {
    bounds: Rect,
    vertical: bool,
    separates: bool,
}

const HEADER: usize = 12;
pub(super) const MAX_WORDS: usize = HEADER + 8 * 5;

fn rail_geometry(height: f32) -> Option<(f32, f32, f32)> {
    const REGULAR_WIDTH: f32 = 54.0;
    const REGULAR_HEIGHT: f32 = 264.0;
    let buttons_height = NAVIGATION_TABS as f32 * NAVIGATION_TAP;
    if height < buttons_height {
        return None;
    }
    // Production's 64 dp rail reserves a capsule inset by 5 dp on each side.
    // Its shorter layout uses 44 dp targets and a 1 dp border on each side.
    let with_launcher = REGULAR_HEIGHT + REGULAR_WIDTH + 2.0 * NAVIGATION_MARGIN;
    let (width, max_height) = if height >= with_launcher {
        (REGULAR_WIDTH, REGULAR_HEIGHT)
    } else {
        (NAVIGATION_TAP + 2.0, buttons_height + NAVIGATION_MARGIN)
    };
    let rail_height = (height - NAVIGATION_MARGIN).clamp(buttons_height, max_height);
    let spare = height - rail_height;
    let offset = if spare >= NAVIGATION_MARGIN {
        spare - NAVIGATION_MARGIN
    } else {
        spare / 2.0
    };
    Some((width, offset, rail_height))
}

pub(super) struct Viewport {
    pub revision: i32,
    pub surface: (u32, u32),
    pub text_scale: f32,
    pub dark: bool,
    pub allow_blur: bool,
    pub portrait_side: i32,
    pub tabletop: bool,
    tabletop_hinge: Option<Rect>,
    pub keyboard_visible: bool,
    pub portrait_split: bool,
    pub landscape_window: bool,
    prefers_side_navigation: bool,
    pub book_tracks: bool,
    pub panes: Vec<Rect>,
    paint_panes: Vec<Rect>,
}

impl Viewport {
    pub fn read(wire: &[i32], surface: (u32, u32)) -> Option<Self> {
        if wire.len() < HEADER || wire.len() > MAX_WORDS || wire[0] != 1 || wire[11] <= 0 {
            return None;
        }
        let (width, height) = (wire[1], wire[2]);
        if width <= 0 || height <= 0 || surface != (width as u32, height as u32) {
            return None;
        }
        let safe = Rect::read(&wire[3..7]);
        let text_scale = f32::from_bits(wire[8] as u32);
        let regions = &wire[HEADER..];
        let count = usize::try_from(wire[10]).ok()?;
        if !safe.fits(width, height)
            || !(-1..=1).contains(&wire[7])
            || !text_scale.is_finite()
            || text_scale <= 0.0
            || !(0..=127).contains(&wire[9])
            || count != regions.len() / 5
            || regions.len() % 5 != 0
        {
            return None;
        }
        let tabletop = wire[9] & 2 != 0;
        let mut book_tracks = !regions.is_empty();
        let mut panes = vec![safe];
        let mut paint_panes = vec![Rect {
            top: 0,
            bottom: height,
            ..safe
        }];
        let mut tabletop_hinge: Option<Rect> = None;
        for fields in regions.chunks_exact(5) {
            let flags = fields[0];
            let region = Region {
                bounds: Rect::read(&fields[1..]),
                vertical: flags & 1 != 0,
                separates: flags & 2 != 0,
            };
            if !region.bounds.fits(width, height) || !(0..=15).contains(&flags) || flags & 6 == 0 {
                return None;
            }
            book_tracks &= region.vertical && region.separates;
            if tabletop
                && !region.vertical
                && region.separates
                && flags & 8 == 0
                && tabletop_hinge.is_none_or(|hinge| region.bounds.top < hinge.top)
            {
                tabletop_hinge = Some(region.bounds);
            }
            panes = panes
                .into_iter()
                .flat_map(|pane| pane.without(region))
                .collect();
            paint_panes = paint_panes
                .into_iter()
                .flat_map(|pane| pane.without(region))
                .collect();
        }
        panes.retain(|pane| pane.area() > 0);
        panes.sort_by_key(|rect| (rect.left, rect.top));
        Some(Self {
            revision: wire[11],
            surface,
            text_scale,
            dark: wire[9] & 1 != 0,
            allow_blur: wire[9] & 16 != 0,
            portrait_side: wire[7],
            tabletop,
            tabletop_hinge,
            keyboard_visible: wire[9] & 4 != 0,
            portrait_split: wire[9] & 8 != 0,
            landscape_window: wire[9] & 32 != 0,
            prefers_side_navigation: wire[9] & 64 != 0,
            book_tracks,
            panes,
            paint_panes,
        })
    }

    pub fn paint_pane(&self, safe: Rect) -> Rect {
        // Extend vertically only where a single drawable region contains the pane.
        self.paint_panes
            .iter()
            .find(|pane| pane.intersect(safe) == safe)
            .map_or(safe, |pane| Rect {
                top: pane.top,
                bottom: pane.bottom,
                ..safe
            })
    }

    pub fn compact_portrait_dock(&self, available_width: f32) -> bool {
        // System bars can make a continuous portrait window's safe area wider than tall.
        let (width, height) = self.surface;
        self.panes.len() == 1
            && !self.tabletop
            && !self.book_tracks
            && !self.portrait_split
            && height > width
            && available_width >= 320.0
    }

    pub fn tabletop_navigation_pane(&self, reading: Rect, scale: f32) -> Option<Rect> {
        let hinge = self.tabletop_hinge?;
        if self.keyboard_visible || reading.bottom > hinge.top {
            return None;
        }
        self.panes
            .iter()
            .copied()
            .filter(|pane| {
                pane.top >= hinge.bottom
                    && (pane.right - pane.left) as f32 / scale >= 320.0
                    && (pane.bottom - pane.top) as f32 / scale
                        >= 3.0 * NAVIGATION_TAP + NAVIGATION_MARGIN
            })
            .max_by_key(|pane| pane.area())
    }

    fn side_navigation_edge(&self, scale: f32, rtl: bool) -> Option<DockEdge> {
        if self.tabletop {
            return None;
        }
        let physical_edge = match self.portrait_side {
            -1 => Some(DockEdge::Left),
            1 => Some(DockEdge::Right),
            _ => None,
        };
        let outer_edge = |first: &Rect, last: &Rect| {
            let right_inset = self.surface.0 as i32 - last.right;
            if first.left < right_inset || (first.left == right_inset && rtl) {
                DockEdge::Left
            } else {
                DockEdge::Right
            }
        };
        // A real book hinge is stronger evidence than the window aspect ratio.
        if self.book_tracks && self.panes.len() == 2 {
            // Preserve the same outer edge as the open display. Only move away
            // from a narrow pane when the rail would crowd out a node tile.
            let left = self.panes.iter().min_by_key(|pane| pane.left)?;
            let right = self.panes.iter().max_by_key(|pane| pane.right)?;
            let left_width = left.right - left.left;
            let right_width = right.right - right.left;
            let remaining = left_width.min(right_width) as f32 / scale - SIDE_RAIL_STRIP;
            return physical_edge.or_else(|| {
                if remaining < 15.0 * 16.0 * self.text_scale + 24.0 && left_width != right_width {
                    Some(if left_width > right_width {
                        DockEdge::Left
                    } else {
                        DockEdge::Right
                    })
                } else {
                    Some(outer_edge(left, right))
                }
            });
        }
        // Three screens keep the trailing rail unless rotation supplies its edge.
        if self.panes.len() != 1 || self.book_tracks {
            return physical_edge.or(self.prefers_side_navigation.then_some(if rtl {
                DockEdge::Left
            } else {
                DockEdge::Right
            }));
        }
        let pane = self.panes[0];

        let available = (pane.right - pane.left) as f32 / scale - SIDE_RAIL_STRIP;
        if !self.prefers_side_navigation {
            return (available >= 840.0 * self.text_scale).then_some(DockEdge::Left);
        }
        if available < 320.0 {
            return None;
        }
        physical_edge.or_else(|| Some(outer_edge(&pane, &pane)))
    }

    pub fn side_navigation_pane(
        &self,
        scale: f32,
        rtl: bool,
    ) -> Option<(Rect, DockEdge, f32, f32, f32)> {
        let side = self.side_navigation_edge(scale, rtl)?;
        self.rail_on_edge(scale, side).or_else(|| {
            if self.book_tracks && self.panes.len() == 2 && self.portrait_side == 0 {
                let other = if side == DockEdge::Left {
                    DockEdge::Right
                } else {
                    DockEdge::Left
                };
                self.rail_on_edge(scale, other)
            } else {
                None
            }
        })
    }

    fn rail_on_edge(&self, scale: f32, side: DockEdge) -> Option<(Rect, DockEdge, f32, f32, f32)> {
        let outer_edge = |pane: &Rect| {
            if side == DockEdge::Left {
                -pane.left
            } else {
                pane.right
            }
        };
        let edge = self.panes.iter().map(outer_edge).max()?;
        self.panes
            .iter()
            .filter(|pane| outer_edge(pane) == edge)
            // place_navigation limits a rail to a third of its pane.
            .filter(|pane| (pane.right - pane.left) as f32 / scale >= 3.0 * NAVIGATION_TAP)
            .filter_map(|&pane| {
                rail_geometry((pane.bottom - pane.top) as f32 / scale)
                    .map(|(width, offset, height)| (pane, side, width, offset, height))
            })
            .max_by_key(|(pane, ..)| pane.area())
    }

    pub fn reading_pane(&self, rtl: bool) -> Option<Rect> {
        // Use the earliest pane on area ties. In tabletop posture, keep the
        // interactive page above the hinge when there is usable space there.
        self.panes.iter().copied().max_by_key(|pane| {
            let top = if self.tabletop { -pane.top } else { 0 };
            let inline = if rtl { pane.left } else { -pane.left };
            let preferred = match self.portrait_side {
                -1 => -pane.left,
                1 => pane.right,
                _ => inline,
            };
            (top, pane.area(), preferred, -pane.top)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use polaris_application_ui::{home_adaptive, mobile_chrome};

    fn wire(safe_bottom: i32, regions: &[[i32; 5]]) -> Vec<i32> {
        let mut values = vec![
            1,
            800,
            600,
            0,
            24,
            800,
            safe_bottom,
            0,
            1_f32.to_bits() as i32,
            0,
            regions.len() as i32,
            1,
        ];
        values.extend(regions.iter().flatten().copied());
        values
    }

    #[test]
    fn home_lane_publication_distinguishes_state_changes_from_service_wakes() {
        let geometry = MobileHomeGeometry::Continuous(mobile_chrome::Rect {
            x: 0.0,
            y: 24.0,
            width: 640.0,
            height: 480.0,
        });
        let disconnected = HomeLayoutInput {
            geometry,
            text_scale: 1.0,
            rtl: false,
            running: false,
        };
        let connected = HomeLayoutInput {
            running: true,
            ..disconnected
        };
        let last = Cell::default();
        for (input, lane) in [(disconnected, 1), (connected, 0), (disconnected, 1)] {
            assert!(input.should_publish(&last));
            let lanes = home_adaptive::place_in_viewport(input.geometry, 1.0, false, input.running)
                .unwrap()
                .unwrap();
            assert!(lanes[lane]
                .cards
                .contains(&home_adaptive::Card::TrafficComposition));
            assert!(!input.should_publish(&last));
        }
        let no_geometry = HomeLayoutInput {
            geometry: MobileHomeGeometry::UnconfirmedFold { safe_pane: None },
            ..disconnected
        };
        assert!(no_geometry.should_publish(&last));
        assert!(!no_geometry.should_publish(&last));
        assert!(disconnected.should_publish(&last));
        let right_to_left = HomeLayoutInput {
            rtl: true,
            ..disconnected
        };
        assert!(right_to_left.should_publish(&last));
        assert!(!right_to_left.should_publish(&last));
    }

    #[test]
    fn separating_crease_selects_reading_pane_and_refuses_previous_surface() {
        let mut values = wire(564, &[[3, 400, 0, 400, 600]]);
        assert!(Viewport::read(&values, (790, 600)).is_none());
        let projected = Viewport::read(&values, (800, 600)).unwrap();
        assert_eq!(projected.revision, 1);
        assert_eq!(projected.panes.len(), 2);
        assert_eq!(projected.reading_pane(false).unwrap().right, 400);
        assert_eq!(projected.reading_pane(true).unwrap().left, 400);
        values[11] = 0;
        assert!(Viewport::read(&values, (800, 600)).is_none());
    }

    #[test]
    fn portrait_dock_uses_the_full_surface_before_system_bars() {
        let mut values = wire(2094, &[]);
        values[1..7].copy_from_slice(&[2076, 2152, 0, 128, 2076, 2094]);
        let opened = Viewport::read(&values, (2076, 2152)).unwrap();
        let pane = opened.reading_pane(false).unwrap();
        assert!(pane.bottom - pane.top < pane.right - pane.left);
        assert!(opened.compact_portrait_dock(852.0));
        assert!(!opened.compact_portrait_dock(319.0));

        values[9] = 8;
        let split = Viewport::read(&values, (2076, 2152)).unwrap();
        assert!(!split.compact_portrait_dock(426.0));
        let landscape = Viewport::read(&wire(564, &[]), (800, 600)).unwrap();
        assert!(!landscape.compact_portrait_dock(800.0));
    }

    #[test]
    fn tabletop_navigation_requires_a_clear_lower_pane() {
        let mut values = wire(444, &[[6, 0, 298, 800, 304]]);
        values[9] = 2;
        let projected = Viewport::read(&values, (800, 600)).unwrap();
        let reading = projected.reading_pane(false).unwrap();
        assert!(projected.tabletop);
        assert!(!projected.book_tracks);
        assert_eq!(reading.bottom, 298);
        let lower = projected.tabletop_navigation_pane(reading, 1.0).unwrap();
        assert_eq!(lower.top, 304);
        assert_eq!(lower.bottom, 444);
        assert!(projected.tabletop_navigation_pane(lower, 1.0).is_none());
        assert!(projected.tabletop_navigation_pane(reading, 2.0).is_none());

        values[6] = 443;
        let projected = Viewport::read(&values, (800, 600)).unwrap();
        assert!(projected.tabletop_navigation_pane(reading, 1.0).is_none());

        values[6] = 444;
        values[9] = 6;
        let projected = Viewport::read(&values, (800, 600)).unwrap();
        let reading = projected.reading_pane(false).unwrap();
        assert!(projected.keyboard_visible);
        assert_eq!(reading.bottom, 298);
        assert!(projected.tabletop_navigation_pane(reading, 1.0).is_none());

        let mut crease = wire(444, &[[2, 0, 304, 800, 304]]);
        crease[9] = 2;
        let projected = Viewport::read(&crease, (800, 600)).unwrap();
        let reading = projected.reading_pane(false).unwrap();
        assert_eq!(reading.bottom, 304);
        assert_eq!(
            projected.tabletop_navigation_pane(reading, 1.0),
            Some(lower)
        );
    }

    #[test]
    fn side_rail_bottom_alignment_preserves_all_five_hit_targets() {
        assert_eq!(rail_geometry(219.0), None);
        assert_eq!(rail_geometry(224.0), Some((46.0, 2.0, 220.0)));
        assert_eq!(rail_geometry(228.0), Some((46.0, 0.0, 220.0)));
        assert_eq!(rail_geometry(333.0), Some((46.0, 97.0, 228.0)));
        assert_eq!(rail_geometry(334.0), Some((54.0, 62.0, 264.0)));
        assert_eq!(rail_geometry(600.0), Some((54.0, 328.0, 264.0)));
    }

    #[test]
    fn continuous_navigation_respects_unfolded_windows_and_minimum_reading_width() {
        let edge = |width: i32, height: i32, flags: i32, side: i32, scale: f32| {
            let mut values = wire(height - 24, &[]);
            values[1] = width;
            values[2] = height;
            values[5] = width;
            values[7] = side;
            values[9] = flags;
            Viewport::read(&values, (width as u32, height as u32))
                .unwrap()
                .side_navigation_pane(scale, false)
                .map(|(_, side, ..)| side)
        };

        assert_eq!(edge(2152, 2076, 32 | 64, 1, 2.4375), Some(DockEdge::Right));
        assert_eq!(edge(2076, 2152, 64, 0, 2.4375), Some(DockEdge::Right));
        assert_eq!(edge(2152, 2076, 32 | 64, -1, 2.4375), Some(DockEdge::Left));
        assert_eq!(edge(903, 850, 32, 1, 1.0), None);
        assert_eq!(edge(904, 850, 32, 1, 1.0), Some(DockEdge::Left));
        assert_eq!(edge(2424, 1080, 32 | 64, 1, 2.625), Some(DockEdge::Right));
        assert_eq!(edge(2424, 1080, 32 | 64, -1, 2.625), Some(DockEdge::Left));
        assert_eq!(edge(383, 280, 32 | 64, 1, 1.0), None);
        assert_eq!(edge(384, 280, 32 | 64, 1, 1.0), Some(DockEdge::Right));
    }

    #[test]
    fn side_rail_uses_the_physical_outer_pane_even_when_the_reading_pane_is_wider() {
        for (side, hinge, rail_left, reading_left) in [
            (-1, [7, 300, 0, 320, 600], 0, 320),
            (1, [7, 480, 0, 500, 600], 500, 0),
        ] {
            let mut values = wire(564, &[hinge]);
            values[7] = side;
            let viewport = Viewport::read(&values, (800, 600)).unwrap();
            for rtl in [false, true] {
                assert_eq!(viewport.reading_pane(rtl).unwrap().left, reading_left);
            }
            assert_eq!(
                viewport.side_navigation_pane(1.0, false).unwrap().0.left,
                rail_left
            );
        }

        let mut narrow = wire(564, &[[7, 96, 0, 120, 600]]);
        narrow[7] = -1;
        let viewport = Viewport::read(&narrow, (800, 600)).unwrap();
        assert!(viewport.side_navigation_pane(1.0, false).is_none());

        let mut values = wire(564, &[[7, 300, 0, 320, 600], [4, 0, 170, 300, 400]]);
        values[7] = -1;
        let viewport = Viewport::read(&values, (800, 600)).unwrap();
        assert!(rail_geometry(540.).is_some());
        assert_eq!(viewport.reading_pane(false).unwrap().left, 320);
        assert!(viewport.side_navigation_pane(1.0, false).is_none());
    }

    #[test]
    fn portrait_split_survives_a_landscape_shaped_ime_surface() {
        let mut values = wire(410, &[]);
        values[9] = 8 | 16;
        let split = Viewport::read(&values, (800, 600)).unwrap();
        assert!(split.portrait_split);
        assert!(split.allow_blur);
        assert!(!split.keyboard_visible);

        values[2] = 430;
        values[9] = 8 | 4;
        let ime = Viewport::read(&values, (800, 430)).unwrap();
        assert!(ime.portrait_split);
        assert!(!ime.allow_blur);
        assert!(ime.keyboard_visible);
        assert!(!ime.landscape_window);
        assert_eq!(ime.reading_pane(false).unwrap().bottom, 410);

        values[9] = 4;
        let full_window = Viewport::read(&values, (800, 430)).unwrap();
        assert!(!full_window.portrait_split);
        assert!(full_window.keyboard_visible);
        assert!(!full_window.landscape_window);

        values[9] |= 32;
        let landscape = Viewport::read(&values, (800, 430)).unwrap();
        assert!(landscape.landscape_window);
    }

    #[test]
    fn book_navigation_uses_a_fitting_outer_edge_before_the_bottom_dock() {
        for (left, right, edge, rtl_edge) in [
            (390, 410, DockEdge::Right, DockEdge::Left),
            (660, 680, DockEdge::Left, DockEdge::Left),
            (120, 140, DockEdge::Right, DockEdge::Right),
            (270, 290, DockEdge::Right, DockEdge::Right),
        ] {
            for flags in [0, 64] {
                let mut values = wire(564, &[[7, left, 0, right, 600]]);
                values[9] = flags;
                let book = Viewport::read(&values, (800, 600)).unwrap();
                assert_eq!(book.side_navigation_pane(1., false).unwrap().1, edge);
                assert_eq!(book.side_navigation_pane(1., true).unwrap().1, rtl_edge);
            }
        }
    }

    #[test]
    fn half_fold_keeps_the_open_window_rail_on_the_same_side() {
        for region in [vec![], vec![[3, 1038, 0, 1038, 2152]]] {
            let mut values = wire(2074, &region);
            values[1..7].copy_from_slice(&[2076, 2152, 0, 136, 2076, 2074]);
            values[9] = 80;
            let window = Viewport::read(&values, (2076, 2152)).unwrap();
            for (rtl, edge) in [(false, DockEdge::Right), (true, DockEdge::Left)] {
                assert_eq!(window.side_navigation_pane(2.4375, rtl).unwrap().1, edge);
            }
        }
    }

    #[test]
    fn two_hinges_preserve_three_panes_and_full_occlusion_can_remove_them() {
        let mut values = wire(570, &[[7, 240, 0, 248, 600], [7, 552, 0, 560, 600]]);
        values[9] = 64;
        let projected = Viewport::read(&values, (800, 600)).unwrap();
        assert_eq!(projected.panes.len(), 3);
        for (rtl, left, expected) in [(false, 560, DockEdge::Right), (true, 0, DockEdge::Left)] {
            let (pane, edge, ..) = projected.side_navigation_pane(1., rtl).unwrap();
            assert_eq!((pane.left, edge), (left, expected));
        }
        assert!(
            Viewport::read(&wire(570, &[[4, 0, 0, 800, 600]]), (800, 600))
                .unwrap()
                .reading_pane(false)
                .is_none()
        );
    }
}
