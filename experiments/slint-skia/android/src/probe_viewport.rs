//! Interpret only the safe scrollport measured by the existing FoldProbe.
//! The Android v1 wire merges bars, cutouts and IME; it cannot attest that
//! scrolling content is under a specific bar or that nav/FAB chrome exists.
use super::geometry::{Layout, decode};
use polaris_application_ui::mobile_chrome::{Rect, VerticalUnderlays, content_fades};

const PUBLICATION_VERSION: i32 = 2;
const PUBLICATION_HEADER: usize = 5;
pub(crate) const MAX_VIEWPORT_WORDS: usize = PUBLICATION_HEADER + 48;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ObserverStamp {
    generation: u64,
    sequence: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ViewportPublication {
    owner: ObserverStamp,
    layout: Option<Layout>,
}

pub(crate) fn read_publication(packet: &[i32]) -> Option<ViewportPublication> {
    if !(PUBLICATION_HEADER..=MAX_VIEWPORT_WORDS).contains(&packet.len())
        || packet[0] != PUBLICATION_VERSION
    {
        return None;
    }
    let long = |i: usize| u64::from(packet[i] as u32) << 32 | u64::from(packet[i + 1] as u32);
    let owner = ObserverStamp {
        generation: long(1),
        sequence: long(3),
    };
    // The pre-observer array is all zero; Java longs accept only the positive range.
    if owner.generation == 0
        || owner.sequence == 0
        || owner.generation > i64::MAX as u64
        || owner.sequence > i64::MAX as u64
    {
        return None;
    }
    Some(ViewportPublication {
        owner,
        layout: decode(&packet[PUBLICATION_HEADER..]),
    })
}

#[derive(Default)]
pub(crate) struct ViewportOwner {
    latest: Option<ObserverStamp>,
    drawn: Option<(ObserverStamp, u32)>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum ScreenUpdate {
    Unchanged,
    Waiting,
    Ready(ProbeViewport),
}

impl ViewportOwner {
    pub(crate) fn consume(
        &mut self,
        packet: Option<ViewportPublication>,
        size: (u32, u32),
        scale: f32,
    ) -> ScreenUpdate {
        let Some(packet) = packet else {
            return self.clear();
        };
        let stamp = packet.owner;
        if self.latest.is_some_and(|latest| {
            stamp.generation < latest.generation
                || stamp.sequence < latest.sequence
                || (stamp.sequence == latest.sequence && stamp.generation != latest.generation)
        }) {
            return ScreenUpdate::Unchanged;
        }
        // Keep the watermark even if this publication invalidates the view
        // or cannot yet match Slint's current size. A live surface resize
        // may re-read this same immutable measurement.
        self.latest = Some(stamp);
        let Some(viewport) = probe_viewport(packet.layout, size, scale) else {
            return self.clear();
        };
        let draw = (stamp, scale.to_bits());
        if self.drawn.replace(draw) == Some(draw) {
            return ScreenUpdate::Unchanged;
        }
        ScreenUpdate::Ready(viewport)
    }

    fn clear(&mut self) -> ScreenUpdate {
        if self.drawn.take().is_some() {
            ScreenUpdate::Waiting
        } else {
            ScreenUpdate::Unchanged
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct ProbeViewport {
    pub features: usize,
    // None for a synchronized window with no safe area. This differs from a
    // missing/stale snapshot (outer None from probe_viewport).
    pub safe_scrollport: Option<Rect>,
}

fn probe_viewport(snapshot: Option<Layout>, size: (u32, u32), scale: f32) -> Option<ProbeViewport> {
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
        features: layout.features,
        safe_scrollport,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_ne!(before.safe_scrollport, after.safe_scrollport);
        assert_ne!(after.safe_scrollport, resized_scale.safe_scrollport);
        let r = after.safe_scrollport.unwrap();
        assert_eq!(r.height, 165.0);
        assert_eq!(
            content_fades(r, VerticalUnderlays::default()),
            Ok([None, None])
        );
    }

    const EXACT_SIZE: (u32, u32) = (900, 700);
    const SAME_SURFACE: &[i32] = &[1, 900, 700, 0, 40, 900, 680, 0];

    fn publish(epoch: u64, sequence: u64, body: &[i32]) -> Option<ViewportPublication> {
        let mut packet = vec![
            PUBLICATION_VERSION,
            (epoch >> 32) as i32,
            epoch as i32,
            (sequence >> 32) as i32,
            sequence as i32,
        ];
        packet.extend_from_slice(body);
        read_publication(&packet)
    }

    #[test]
    fn masked_words_decode_the_exact_positive_owner_stamp_and_empty_publication() {
        let epoch = 0x0001_4000_ffff_ff01;
        let sequence = 0x4000_0000_ffff_ffff;
        let p = publish(epoch, sequence, &[]).unwrap();
        assert_eq!(
            p.owner,
            ObserverStamp {
                generation: epoch,
                sequence
            }
        );
        assert_eq!(p.layout, None);
        assert!(publish(0, 0, SAME_SURFACE).is_none());
        assert!(publish(u64::MAX, 1, SAME_SURFACE).is_none());
        assert!(read_publication(&[0, 1, 0]).is_none());
        assert!(read_publication(SAME_SURFACE).is_none());
        assert!(read_publication(&[1; MAX_VIEWPORT_WORDS + 1]).is_none());
    }

    #[test]
    fn a_new_observer_epoch_applies_even_if_the_window_looks_identical() {
        let mut owner = ViewportOwner::default();
        let old = publish(1, 2, SAME_SURFACE);
        let new = publish(2, 4, SAME_SURFACE);
        let first = owner.consume(old, EXACT_SIZE, 2.0);
        assert!(matches!(first, ScreenUpdate::Ready(_)));
        assert_eq!(owner.consume(old, EXACT_SIZE, 2.0), ScreenUpdate::Unchanged);
        // The intermediate retire notification may have been coalesced.
        assert_eq!(owner.consume(new, EXACT_SIZE, 2.0), first);
        assert_eq!(owner.consume(old, EXACT_SIZE, 2.0), ScreenUpdate::Unchanged);
        assert_eq!(owner.consume(new, EXACT_SIZE, 2.0), ScreenUpdate::Unchanged);
    }

    #[test]
    fn explicit_retirement_and_invalidations_do_not_resurrect_old_geometry() {
        let mut owner = ViewportOwner::default();
        let old = publish(1, 2, SAME_SURFACE);
        assert!(matches!(
            owner.consume(old, EXACT_SIZE, 2.0),
            ScreenUpdate::Ready(_)
        ));
        assert_eq!(
            owner.consume(publish(2, 3, &[]), EXACT_SIZE, 2.0),
            ScreenUpdate::Waiting
        );
        assert_eq!(owner.consume(old, EXACT_SIZE, 2.0), ScreenUpdate::Unchanged);
        assert!(matches!(
            owner.consume(publish(2, 4, SAME_SURFACE), EXACT_SIZE, 2.0),
            ScreenUpdate::Ready(_)
        ));
        assert_eq!(
            owner.consume(publish(2, 5, &[1, 2]), EXACT_SIZE, 2.0),
            ScreenUpdate::Waiting
        );
        assert_eq!(
            owner.consume(publish(2, 4, SAME_SURFACE), EXACT_SIZE, 2.0),
            ScreenUpdate::Unchanged
        );
    }

    #[test]
    fn same_publication_can_retry_size_and_scale_without_a_new_java_packet() {
        let mut owner = ViewportOwner::default();
        let p = publish(2, 4, SAME_SURFACE);
        assert_eq!(owner.consume(p, (700, 900), 2.0), ScreenUpdate::Unchanged);
        assert!(matches!(
            owner.consume(p, EXACT_SIZE, 2.0),
            ScreenUpdate::Ready(_)
        ));
        assert!(matches!(
            owner.consume(p, EXACT_SIZE, 2.5),
            ScreenUpdate::Ready(_)
        ));
        assert_eq!(owner.consume(p, (700, 900), 2.5), ScreenUpdate::Waiting);
        assert!(matches!(
            owner.consume(p, EXACT_SIZE, 2.5),
            ScreenUpdate::Ready(_)
        ));
    }
}
