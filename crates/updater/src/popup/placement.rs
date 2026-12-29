//! Initial popup anchor math. Each window host owns its monitor read,
//! positioning request, and presentation lifecycle.

const POPUP_MARGIN: i32 = 16;

/// Physical origin and extent of the full display, not its work area.
#[derive(Debug, Clone, Copy)]
pub struct PhysicalPopupMonitor {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
}

impl PhysicalPopupMonitor {
    /// Keep the target in desktop pixels for hosts whose native positioning
    /// API would otherwise apply the new window's current scale factor.
    #[must_use]
    pub fn physical_popup_position(self, (width, height): (u32, u32)) -> Option<(i32, i32)> {
        if !self.valid_scale() {
            return None;
        }
        let axis = |origin, extent, logical_size| {
            let inset = (f64::from(logical_size) + f64::from(POPUP_MARGIN)) * self.scale;
            checked_coordinate(f64::from(origin) + f64::from(extent) - inset.round())
        };
        Some((
            axis(self.left, self.width, width)?,
            axis(self.top, self.height, height)?,
        ))
    }

    fn valid_scale(self) -> bool {
        self.scale.is_sign_positive() && self.scale.is_normal()
    }
}

/// Inset from the AppKit visible frame in desktop-wide points. Winit's
/// logical y-coordinate runs down from the top of the primary display.
#[must_use]
pub fn macos_popup_position(
    (right, top): (f64, f64),
    primary_top: f64,
    width: u32,
) -> Option<(i32, i32)> {
    let margin = f64::from(POPUP_MARGIN);
    Some((
        checked_coordinate((right - f64::from(width) - margin).floor())?,
        checked_coordinate((primary_top - top + margin).ceil())?,
    ))
}

fn checked_coordinate(origin: f64) -> Option<i32> {
    #[allow(clippy::cast_possible_truncation)]
    (origin.is_finite() && origin >= f64::from(i32::MIN) && origin <= f64::from(i32::MAX))
        .then_some(origin as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_uses_visible_top_right_in_global_points() {
        let primary_top = 900.0;
        for (visible_corner, expected) in [
            // Primary display with an 80pt right Dock and 24pt menu bar.
            ((1360.0, 876.0), (964, 40)),
            // A display to the left and above the primary, at any backing scale.
            ((-80.0, 1180.0), (-476, -264)),
            // A display on the right with a different vertical origin.
            ((2880.0, 850.0), (2484, 66)),
            // Round towards the usable area so the full inset survives.
            ((1360.5, 875.5), (964, 41)),
        ] {
            assert_eq!(
                macos_popup_position(visible_corner, primary_top, 380),
                Some(expected),
            );
        }
    }

    #[test]
    fn physical_placement_rejects_invalid_scales() {
        let monitor = PhysicalPopupMonitor {
            left: -1540,
            top: -2200,
            width: 1520,
            height: 2160,
            scale: 1.5,
        };
        for scale in [0.0, -1.0, f64::INFINITY, f64::NAN, f64::from_bits(1)] {
            let invalid = PhysicalPopupMonitor { scale, ..monitor };
            assert!(invalid.physical_popup_position((380, 184)).is_none());
        }
    }

    #[test]
    fn physical_placement_uses_the_target_monitors_scale_and_origin() {
        let monitor = PhysicalPopupMonitor {
            left: 1920,
            top: -360,
            width: 2560,
            height: 1440,
            scale: 1.5,
        };
        assert_eq!(
            monitor.physical_popup_position((380, 184)),
            Some((3886, 780))
        );
        let left = PhysicalPopupMonitor {
            left: -2560,
            top: -1440,
            scale: 1.25,
            ..monitor
        };
        assert_eq!(left.physical_popup_position((380, 116)), Some((-495, -165)));
        let overflowing = PhysicalPopupMonitor {
            left: i32::MAX,
            ..monitor
        };
        assert_eq!(overflowing.physical_popup_position((380, 184)), None);
    }

    #[test]
    fn macos_leaves_invalid_positions_to_the_window_manager() {
        assert_eq!(macos_popup_position((1360.0, f64::NAN), 900.0, 380), None);
        let outside = f64::from(i32::MAX) + 400.0;
        assert_eq!(macos_popup_position((outside, 876.0), 900.0, 380), None);
    }
}
