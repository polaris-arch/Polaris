//! Initial popup anchor math. Each window host owns its monitor read, unit
//! conversion, positioning request, and presentation lifecycle.

const POPUP_MARGIN: i32 = 16;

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
    /// Exact existing Wry cast-before-subtraction behavior.
    #[must_use]
    pub fn legacy_position(self) -> (i32, i32) {
        let axis = |edge: f64, extent: u32| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            let origin = edge as i32 - extent as i32 - POPUP_MARGIN;
            origin
        };
        (axis(self.right, self.width), axis(self.bottom, self.height))
    }

    /// The native candidate declines out-of-range results and leaves default
    /// placement to its shell. This does not change Wry's fallback behavior.
    #[must_use]
    pub fn checked_position(self) -> Option<(i32, i32)> {
        let axis = |edge: f64, extent: u32| {
            let origin = edge.trunc() - f64::from(extent) - f64::from(POPUP_MARGIN);
            #[allow(clippy::cast_possible_truncation)]
            (origin.is_finite() && origin >= f64::from(i32::MIN) && origin <= f64::from(i32::MAX))
                .then_some(origin as i32)
        };
        Some((axis(self.right, self.width)?, axis(self.bottom, self.height)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_full_monitor_bottom_right_and_negative_truncation() {
        for (right, bottom, width, height, expected) in [
            (1920.0, 1080.0, 380, 184, (1524, 880)),
            (-13.333_333_333_333_3, -26.666_666_666_666_7, 380, 184, (-409, -226)),
            (2560.0, 800.0, 380, 184, (2164, 600)),
            (1920.3, 1080.9, 380, 116, (1524, 948)),
        ] {
            let anchor = PopupAnchor { right, bottom, width, height };
            assert_eq!(anchor.legacy_position(), expected);
            assert_eq!(anchor.checked_position(), Some(expected));
        }
    }

    #[test]
    fn retains_existing_host_specific_out_of_range_behavior() {
        let anchor = PopupAnchor {
            right: f64::from(i32::MAX) + 400.0,
            bottom: f64::NAN,
            width: 380,
            height: 116,
        };
        assert_eq!(anchor.legacy_position(), (i32::MAX - 396, -132));
        assert_eq!(anchor.checked_position(), None);
        let anchor = PopupAnchor { bottom: 1080.0, ..anchor };
        assert_eq!(anchor.checked_position(), None);
    }
}
