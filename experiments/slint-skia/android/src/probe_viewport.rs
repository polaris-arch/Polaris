//! Interpret only the safe scrollport measured by the existing FoldProbe.
//! The Android v1 wire merges bars, cutouts and IME; it cannot attest that
//! scrolling content is under a specific bar or that nav/FAB chrome exists.
use super::geometry::Layout;
use polaris_application_ui::mobile_chrome::{Rect, VerticalUnderlays, content_fades};

pub(crate) type ViewportStamp = (Layout, u32);

#[derive(Debug, PartialEq)]
pub(crate) struct ProbeViewport {
    pub stamp: ViewportStamp,
    // None for a synchronized window with no safe area. This differs from a
    // missing/stale snapshot (outer None from probe_viewport).
    pub safe_scrollport: Option<Rect>,
}

pub(crate) fn probe_viewport(
    snapshot: Option<Layout>,
    size: (u32, u32),
    scale: f32,
) -> Option<ProbeViewport> {
    let layout = snapshot.filter(|layout| {
        (layout.surface_width as u32, layout.surface_height as u32) == size
            && scale.is_finite()
            && scale > 0.0
    })?;
    let safe_scrollport = if let Some(pane) = layout.pane {
        let logical = Rect {
            x: pane.0 as f32 / scale,
            y: pane.1 as f32 / scale,
            width: pane.width() as f32 / scale,
            height: pane.height() as f32 / scale,
        };
        // Validate the same logical scrollport used by the shared paint
        // contract. No vertical cover was observed: keep both absent. Only
        // the rectangle reaches the existing probe; don't add paint slots.
        content_fades(logical, VerticalUnderlays::default()).ok()?;
        Some(logical)
    } else {
        None
    };
    Some(ProbeViewport {
        stamp: (layout, scale.to_bits()),
        safe_scrollport,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::decode;

    #[test]
    fn fold_probe_uses_the_same_safe_logical_rectangle_without_invented_underlay() {
        // Measured surface is 1200×1600 physical; selected safe pane is the
        // leading side of the real opaque region in this synthetic wire.
        let fold = decode(&[1, 1200, 1600, 20, 60, 1180, 1500, 1, 1, 590, 0, 630, 1600]);
        let receipt = probe_viewport(fold, (1200, 1600), 2.0).unwrap();
        let r = receipt.safe_scrollport.unwrap();
        assert_eq!(
            r,
            Rect {
                x: 10.0,
                y: 30.0,
                width: 285.0,
                height: 720.0
            }
        );
        assert_eq!(
            content_fades(r, VerticalUnderlays::default()),
            Ok([None, None])
        );
    }

    #[test]
    fn altered_size_retired_snapshot_and_malformed_scales_do_not_publish_content() {
        let snapshot = decode(&[1, 900, 700, 0, 40, 900, 680, 0]);
        assert!(probe_viewport(snapshot, (700, 900), 2.0).is_none());
        assert!(probe_viewport(None, (900, 700), 2.0).is_none());
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::MIN_POSITIVE] {
            assert!(
                probe_viewport(snapshot, (900, 700), scale).is_none(),
                "{scale}"
            );
        }
    }

    #[test]
    fn a_synchronized_empty_safe_region_is_not_an_unavailable_snapshot() {
        let no_pane = decode(&[1, 900, 700, 0, 50, 900, 50, 0]);
        let receipt = probe_viewport(no_pane, (900, 700), 2.0).unwrap();
        assert_eq!(receipt.safe_scrollport, None);
        assert_ne!(probe_viewport(None, (900, 700), 2.0), Some(receipt));
    }

    #[test]
    fn new_scale_and_ime_resize_are_observed_without_creating_a_bottom_bar() {
        let initial = decode(&[1, 900, 700, 0, 40, 900, 680, 0]);
        let shrunk = decode(&[1, 900, 700, 0, 40, 900, 370, 0]);
        let before = probe_viewport(initial, (900, 700), 2.0).unwrap();
        let after = probe_viewport(shrunk, (900, 700), 2.0).unwrap();
        let resized_scale = probe_viewport(shrunk, (900, 700), 2.5).unwrap();
        assert_ne!(before.stamp, after.stamp);
        assert_ne!(after.stamp, resized_scale.stamp);
        let r = after.safe_scrollport.unwrap();
        assert_eq!(r.height, 165.0);
        assert_eq!(
            content_fades(r, VerticalUnderlays::default()),
            Ok([None, None])
        );
    }
}
