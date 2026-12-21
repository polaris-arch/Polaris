//! View-local safe pane computed from immutable Android viewport snapshots.
//! All inputs to this module are physical Android pixels; only the Slint host
//! converts the resulting rectangle into Slint logical units.

const VERSION: i32 = 1;
const HEADER: usize = 8;
const STRIDE: usize = 5;
const MAX_FEATURES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect(pub i32, pub i32, pub i32, pub i32);

impl Rect {
    pub fn width(self) -> i32 {
        self.2 - self.0
    }
    pub fn height(self) -> i32 {
        self.3 - self.1
    }

    fn area(self) -> i64 {
        if self.width() <= 0 || self.height() <= 0 {
            0
        } else {
            i64::from(self.width()) * i64::from(self.height())
        }
    }

    fn inside(self, frame: Rect) -> bool {
        self.0 >= frame.0 && self.1 >= frame.1 && self.2 <= frame.2 && self.3 <= frame.3
    }

    fn cut(self, blocked: Rect, mode: i32, out: &mut Vec<Self>) {
        let Rect(l, t, r, b) = self;
        let Rect(x1, y1, x2, y2) = blocked;
        match mode {
            2 if l < x1 && x1 < r && y1 < b && t < y2 => {
                // Continuous but logically separating vertical crease. A partial
                // crease is conservatively split across the containing pane.
                out.extend([Rect(l, t, x1, b), Rect(x1, t, r, b)]);
            }
            3 if t < y1 && y1 < b && x1 < r && l < x2 => {
                out.extend([Rect(l, t, r, y1), Rect(l, y1, r, b)]);
            }
            1 => {
                let (ix1, iy1, ix2, iy2) = (l.max(x1), t.max(y1), r.min(x2), b.min(y2));
                if ix1 >= ix2 || iy1 >= iy2 {
                    out.push(self);
                } else {
                    out.extend(
                        [
                            Rect(l, t, r, iy1),
                            Rect(l, iy2, r, b),
                            Rect(l, iy1, ix1, iy2),
                            Rect(ix2, iy1, r, iy2),
                        ]
                        .into_iter()
                        .filter(|r| r.area() > 0),
                    );
                }
            }
            _ => out.push(self),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub surface_width: i32,
    pub surface_height: i32,
    pub pane: Option<Rect>,
    pub features: usize,
}

/// Wire v1: [version, surface width, surface height, safe left/top/right/bottom,
/// feature count] then (mode,left,top,right,bottom) per feature. All positions
/// refer to the content surface origin, not the screen or the Android window.
/// 1=opaque rectangle; 2/3=vertical/horizontal separating crease. Android sends
/// continuous non-separating, non-opaque features as mode 0 for observability.
pub fn decode(input: &[i32]) -> Option<Layout> {
    if input.len() < HEADER || input[0] != VERSION {
        return None;
    }
    let (width, height) = (input[1], input[2]);
    if !(1..=32768).contains(&width) || !(1..=32768).contains(&height) {
        return None;
    }
    let frame = Rect(0, 0, width, height);
    let safe = Rect(input[3], input[4], input[5], input[6]);
    let count = usize::try_from(input[7]).ok()?;
    if count > MAX_FEATURES
        || input.len() != HEADER + count * STRIDE
        || !safe.inside(frame)
        || safe.0 > safe.2
        || safe.1 > safe.3
    {
        return None;
    }
    let mut panes = if safe.area() > 0 {
        vec![safe]
    } else {
        Vec::new()
    };
    for item in input[HEADER..].chunks_exact(STRIDE) {
        let mode = item[0];
        let f = Rect(item[1], item[2], item[3], item[4]);
        if !f.inside(frame)
            || f.0 > f.2
            || f.1 > f.3
            || !(0..=3).contains(&mode)
            || mode == 1 && f.area() == 0
            || mode == 2 && (f.width() != 0 || f.height() == 0)
            || mode == 3 && (f.height() != 0 || f.width() == 0)
        {
            return None;
        }
        let mut next = Vec::new();
        for pane in panes {
            pane.cut(f, mode, &mut next);
        }
        panes = next;
    }
    let pane = panes.into_iter().max_by_key(|r| (r.area(), -r.1, -r.0));
    Some(Layout {
        surface_width: width,
        surface_height: height,
        pane,
        features: count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonseparating_fold_does_not_split() {
        let a = [1, 600, 900, 0, 30, 600, 860, 1, 0, 300, 0, 300, 900];
        assert_eq!(decode(&a).unwrap().pane, Some(Rect(0, 30, 600, 860)));
    }

    #[test]
    fn opaque_hinge_does_not_receive_content() {
        let a = [1, 600, 900, 0, 0, 600, 900, 1, 1, 298, 0, 342, 900];
        assert_eq!(decode(&a).unwrap().pane, Some(Rect(0, 0, 298, 900)));
    }

    #[test]
    fn two_equal_fold_panes_choose_physical_top_left_deterministically() {
        let a = [1, 600, 900, 0, 0, 600, 900, 1, 2, 300, 0, 300, 900];
        assert_eq!(decode(&a).unwrap().pane, Some(Rect(0, 0, 300, 900)));
    }

    #[test]
    fn keyboard_snapshot_can_change_preferred_pane_on_tabletop_device() {
        let a = [1, 600, 900, 0, 30, 600, 650, 1, 3, 0, 390, 600, 390];
        assert_eq!(decode(&a).unwrap().pane, Some(Rect(0, 30, 600, 390)));
    }

    #[test]
    fn horizontal_hinge_and_vertical_hinge_keep_rectangles_disjoint() {
        let a = [
            1, 900, 600, 0, 0, 900, 600, 2, 1, 150, 0, 170, 600, 1, 0, 340, 900, 360,
        ];
        assert_eq!(decode(&a).unwrap().pane, Some(Rect(170, 0, 900, 340)));
    }

    #[test]
    fn complete_occlusion_does_not_fall_back_to_covering_hinge() {
        let a = [1, 600, 900, 0, 0, 600, 900, 1, 1, 0, 0, 600, 900];
        assert_eq!(decode(&a).unwrap().pane, None);
    }

    #[test]
    fn stale_or_malformed_wire_snapshot_is_rejected() {
        assert!(decode(&[2, 600, 900, 0, 0, 600, 900, 0]).is_none());
        assert!(decode(&[1, 600, 900, 0, 0, 600, 900, -1]).is_none());
        assert!(decode(&[1, 600, 900, 0, 0, 600, 900, 1, 1, -1, 0, 42, 900]).is_none());
        assert!(decode(&[1, 600, 900, 0, 0, 600, 1000, 0]).is_none());
        assert!(decode(&[1, 600, 900, 10, 0, 2, 900, 0]).is_none());
    }
}
