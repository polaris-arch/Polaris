//! Resolve the host's safe reading surfaces. The six cards reflow inside
//! each surface in Slint. No connection or traffic state changes this plan.
use crate::mobile_chrome::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidGeometry;

/// Safe window-local logical rectangles after system chrome and any active
/// dock. Book panes must already be provided in the current reading order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MobileHomeGeometry {
    Continuous(Rect),
    Book {
        panes: [Rect; 2],
        qualified_outer_tracks: bool,
    },
    ConfirmedThree {
        panes: [Rect; 3],
        qualified_outer_tracks: bool,
    },
    UnconfirmedFold {
        safe_pane: Option<Rect>,
    },
}

pub fn place_in_viewport(
    geometry: MobileHomeGeometry,
    text_scale: f32,
    rtl: bool,
) -> Result<Vec<Rect>, InvalidGeometry> {
    let (panes, qualified) = match &geometry {
        MobileHomeGeometry::Continuous(rect) => (std::slice::from_ref(rect), false),
        MobileHomeGeometry::Book {
            panes,
            qualified_outer_tracks,
        } => (panes.as_slice(), *qualified_outer_tracks),
        MobileHomeGeometry::ConfirmedThree {
            panes,
            qualified_outer_tracks,
        } => (panes.as_slice(), *qualified_outer_tracks),
        MobileHomeGeometry::UnconfirmedFold { safe_pane } => (safe_pane.as_slice(), false),
    };
    if !text_scale.is_finite()
        || text_scale <= 0.0
        || panes.iter().any(|r| {
            r.x < 0.0
                || r.y < 0.0
                || r.width <= 0.0
                || r.height <= 0.0
                || !(r.x + r.width).is_finite()
                || !(r.y + r.height).is_finite()
        })
        || panes.windows(2).any(|pair| {
            let (left, right) = if rtl {
                (pair[1], pair[0])
            } else {
                (pair[0], pair[1])
            };
            left.x + left.width > right.x + 0.001
        })
    {
        return Err(InvalidGeometry);
    }
    let [first, .., last] = panes else {
        return Ok(panes.to_vec());
    };
    // Three adjoining surfaces form one uninterrupted canvas. Never span an
    // occluded region or put controls across a real book fold.
    if panes.len() == 3
        && panes.windows(2).all(|pair| {
            let (a, b) = (pair[0], pair[1]);
            a.y == b.y
                && a.height == b.height
                && ((a.x - b.x).abs() - if rtl { b.width } else { a.width }).abs() < 0.001
        })
    {
        let x = first.x.min(last.x);
        let end = (first.x + first.width).max(last.x + last.width);
        return Ok(vec![Rect {
            x,
            width: end - x,
            ..*first
        }]);
    }
    if qualified || first.width.min(last.width) >= 288.0 * text_scale {
        Ok(vec![*first, *last])
    } else {
        Ok(vec![if first.width >= last.width {
            *first
        } else {
            *last
        }])
    }
}

#[cfg(test)]
mod tests;
