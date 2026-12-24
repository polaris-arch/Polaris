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

    /// Match dpi 0.1.2: divide the origin and the size separately before
    /// adding. Leave positioning to the host when it cannot supply a scale.
    #[must_use]
    pub fn popup_anchor(self, (width, height): (u32, u32)) -> Option<PopupAnchor> {
        if !self.valid_scale() {
            return None;
        }
        let edge = |origin, extent| f64::from(origin) / self.scale + f64::from(extent) / self.scale;
        Some(PopupAnchor {
            right: edge(self.left, self.width),
            bottom: edge(self.top, self.height),
            width,
            height,
        })
    }

    fn valid_scale(self) -> bool {
        self.scale.is_sign_positive() && self.scale.is_normal()
    }
}

/// The current presenter uses the full display (not its work area).
/// `right` and `bottom` are already in that host's logical coordinate space.
#[derive(Debug, Clone, Copy)]
pub struct PopupAnchor {
    pub right: f64,
    pub bottom: f64,
    pub width: u32,
    pub height: u32,
}

impl PopupAnchor {
    /// Leave placement to the window manager if the coordinates are out of range.
    #[must_use]
    pub fn checked_position(self) -> Option<(i32, i32)> {
        let axis = |edge: f64, extent: u32| {
            checked_coordinate(edge.trunc() - f64::from(extent) - f64::from(POPUP_MARGIN))
        };
        Some((
            axis(self.right, self.width)?,
            axis(self.bottom, self.height)?,
        ))
    }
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
    fn preserves_full_monitor_bottom_right_and_negative_truncation() {
        for (right, bottom, width, height, expected) in [
            (1920.0, 1080.0, 380, 184, (1524, 880)),
            (
                -13.333_333_333_333_3,
                -26.666_666_666_666_7,
                380,
                184,
                (-409, -226),
            ),
            (2560.0, 800.0, 380, 184, (2164, 600)),
            (1920.3, 1080.9, 380, 116, (1524, 948)),
        ] {
            let anchor = PopupAnchor {
                right,
                bottom,
                width,
                height,
            };
            assert_eq!(anchor.checked_position(), Some(expected));
        }
    }

    #[test]
    fn physical_geometry_preserves_separate_fractional_conversion() {
        let monitor = PhysicalPopupMonitor {
            left: -1540,
            top: -2200,
            width: 1520,
            height: 2160,
            scale: 1.5,
        };
        let anchor = monitor.popup_anchor((380, 184)).unwrap();
        assert_eq!(anchor.checked_position(), Some((-409, -226)));
        for scale in [0.0, -1.0, f64::INFINITY, f64::NAN, f64::from_bits(1)] {
            let invalid = PhysicalPopupMonitor { scale, ..monitor };
            assert!(invalid.popup_anchor((380, 184)).is_none());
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
    fn leaves_invalid_positions_to_the_window_manager() {
        let anchor = PopupAnchor {
            right: f64::from(i32::MAX) + 400.0,
            bottom: f64::NAN,
            width: 380,
            height: 116,
        };
        assert_eq!(anchor.checked_position(), None);
        let anchor = PopupAnchor {
            bottom: 1080.0,
            ..anchor
        };
        assert_eq!(anchor.checked_position(), None);
    }
}
