//! Mobile Home presentation plan. Input is safe logical geometry supplied by
//! the host after rails, insets and reserved regions. This does not decode
//! native posture, infer VPN state, or schedule any actions.
use crate::mobile_chrome::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Card {
    Current,
    UnlockDetection,
    TrafficChart,
    TrafficComposition,
    RuleHits,
    HostTrafficTop,
}

pub const READING_ORDER: [Card; 6] = [
    Card::Current,
    Card::UnlockDetection,
    Card::TrafficChart,
    Card::TrafficComposition,
    Card::RuleHits,
    Card::HostTrafficTop,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrangement {
    Inactive,
    /// The existing Home owner may retain the active arrangement during the
    /// iOS VPN check. This is a placement decision, not a running receipt.
    ActiveOrRetained,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SafeArea {
    pub inline: f32,
    pub block: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SafePane {
    /// Stable host identity, independent of reading direction and slot order.
    pub id: u8,
    pub area: SafeArea,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Geometry {
    Continuous(SafeArea),
    /// Panes are in logical reading order, already clear of reserved regions.
    Book {
        panes: [SafePane; 2],
        /// The current App accepts outer tracks already qualified by its shell.
        qualified_outer_tracks: bool,
    },
    ConfirmedThree {
        panes: [SafePane; 3],
        qualified_outer_tracks: bool,
    },
    /// A wide surface or a hinge count alone does not prove usable panes.
    /// Only the host's single safe fallback, if any, may be used.
    UnconfirmedFold {
        safe_pane: Option<SafePane>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Placement {
    Continuous { logical_start: f32, inline: f32 },
    Pane { id: u8 },
}

#[derive(Debug, PartialEq)]
pub struct Lane {
    pub placement: Placement,
    pub cards: Vec<Card>,
}

#[derive(Debug, PartialEq)]
pub enum Plan {
    AwaitingSafeGeometry,
    Ready { lanes: Vec<Lane>, short: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidGeometry;

pub fn plan(
    geometry: Geometry,
    font: f32,
    gap: f32,
    arrangement: Arrangement,
) -> Result<Plan, InvalidGeometry> {
    // HomeScreenView uses a text-relative 260px lane at 16px font; book
    // tracks have a separate 18em gate (ios-layout.ts).
    if !font.is_finite() || font <= 0.0 || !gap.is_finite() || gap < 0.0 {
        return Err(InvalidGeometry);
    }
    let normal_min = 16.25 * font;
    let book_min = 18.0 * font;
    if !book_min.is_finite() {
        return Err(InvalidGeometry);
    }
    let (placements, short) = match geometry {
        Geometry::Continuous(area) => {
            checked(area)?;
            let short = area.block < 480.0;
            let count = if area.inline >= 2.0 * normal_min + gap {
                2
            } else {
                1
            };
            (continuous(area.inline, gap, count), short)
        }
        Geometry::Book {
            panes,
            qualified_outer_tracks,
        } => {
            checked_panes(&panes)?;
            book(panes, qualified_outer_tracks, book_min)
        }
        Geometry::ConfirmedThree {
            panes,
            qualified_outer_tracks,
        } => {
            checked_panes(&panes)?;
            // Preserve the current App's outer reading tracks. The center
            // pane never creates another content lane or drill-in.
            book([panes[0], panes[2]], qualified_outer_tracks, book_min)
        }
        Geometry::UnconfirmedFold {
            safe_pane: Some(pane),
        } => {
            checked(pane.area)?;
            pane_placements(&[pane])
        }
        Geometry::UnconfirmedFold { safe_pane: None } => return Ok(Plan::AwaitingSafeGeometry),
    };

    // Pending/apply and write feedback are not Home cards and cannot add a
    // column. Preserve owner reading order within each lane.
    let mut lanes: Vec<_> = placements
        .into_iter()
        .map(|placement| Lane {
            placement,
            cards: Vec::new(),
        })
        .collect();
    let count = lanes.len();
    for card in READING_ORDER {
        lanes[lane(card, count, arrangement)].cards.push(card);
    }
    Ok(Plan::Ready { lanes, short })
}

fn lane(card: Card, count: usize, arrangement: Arrangement) -> usize {
    match count {
        1 => 0,
        2 => match card {
            Card::Current | Card::UnlockDetection | Card::RuleHits => 0,
            Card::TrafficComposition if arrangement == Arrangement::ActiveOrRetained => 0,
            _ => 1,
        },
        _ => unreachable!(),
    }
}

fn checked(a: SafeArea) -> Result<(), InvalidGeometry> {
    if a.inline.is_finite() && a.inline > 0.0 && a.block.is_finite() && a.block > 0.0 {
        Ok(())
    } else {
        Err(InvalidGeometry)
    }
}

fn checked_panes(panes: &[SafePane]) -> Result<(), InvalidGeometry> {
    for (i, p) in panes.iter().enumerate() {
        checked(p.area)?;
        if panes[..i].iter().any(|earlier| earlier.id == p.id) {
            return Err(InvalidGeometry);
        }
    }
    Ok(())
}

fn wider(a: SafePane, b: SafePane) -> SafePane {
    if a.area.inline >= b.area.inline {
        a
    } else {
        b
    }
}

fn book(panes: [SafePane; 2], qualified: bool, minimum: f32) -> (Vec<Placement>, bool) {
    if qualified || panes.iter().all(|p| p.area.inline >= minimum) {
        pane_placements(&panes)
    } else {
        pane_placements(&[wider(panes[0], panes[1])])
    }
}

fn pane_placements(panes: &[SafePane]) -> (Vec<Placement>, bool) {
    (
        panes.iter().map(|p| Placement::Pane { id: p.id }).collect(),
        panes.iter().any(|p| p.area.block < 480.0),
    )
}

fn continuous(inline: f32, gap: f32, count: usize) -> Vec<Placement> {
    let mut start = 0.0;
    let mut left = inline - (count - 1) as f32 * gap;
    (0..count)
        .map(|i| {
            let remaining = count - i;
            // The App rounds the first lane. The trailing lane absorbs rounding,
            // not a renderer coordinate spanning a second physical pane.
            let width = if remaining > 1 {
                let exact = left / remaining as f32;
                let rounded = exact.round();
                if rounded > 0.0 && rounded < left {
                    rounded
                } else {
                    exact
                }
            } else {
                left
            };
            let p = Placement::Continuous {
                logical_start: start,
                inline: width,
            };
            left -= width;
            start += width + gap;
            p
        })
        .collect()
}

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

#[derive(Debug, PartialEq)]
pub struct ViewportLane {
    pub bounds: Rect,
    pub cards: Vec<Card>,
}

pub fn place_in_viewport(
    geometry: MobileHomeGeometry,
    text_scale: f32,
    rtl: bool,
    active_or_retained: bool,
) -> Result<Option<Vec<ViewportLane>>, InvalidGeometry> {
    fn area(rect: Rect) -> SafeArea {
        SafeArea {
            inline: rect.width,
            block: rect.height,
        }
    }

    fn pane(id: u8, rect: Rect) -> SafePane {
        SafePane {
            id,
            area: area(rect),
        }
    }

    let (rects, measured) = match &geometry {
        MobileHomeGeometry::Continuous(rect) => (
            std::slice::from_ref(rect),
            Geometry::Continuous(area(*rect)),
        ),
        MobileHomeGeometry::Book {
            panes: rects,
            qualified_outer_tracks,
        } => (
            rects.as_slice(),
            Geometry::Book {
                panes: [pane(0, rects[0]), pane(1, rects[1])],
                qualified_outer_tracks: *qualified_outer_tracks,
            },
        ),
        MobileHomeGeometry::ConfirmedThree {
            panes: rects,
            qualified_outer_tracks,
        } => (
            rects.as_slice(),
            Geometry::ConfirmedThree {
                panes: [pane(0, rects[0]), pane(1, rects[1]), pane(2, rects[2])],
                qualified_outer_tracks: *qualified_outer_tracks,
            },
        ),
        MobileHomeGeometry::UnconfirmedFold { safe_pane } => (
            safe_pane.as_slice(),
            Geometry::UnconfirmedFold {
                safe_pane: safe_pane.map(|rect| pane(0, rect)),
            },
        ),
    };
    if rects.iter().any(|rect| {
        rect.x < 0.0
            || rect.y < 0.0
            || !(rect.x + rect.width).is_finite()
            || !(rect.y + rect.height).is_finite()
    }) || rects.windows(2).any(|pair| {
        if rtl {
            pair[1].x + pair[1].width > pair[0].x
        } else {
            pair[0].x + pair[0].width > pair[1].x
        }
    }) {
        return Err(InvalidGeometry);
    }

    let arrangement = if active_or_retained {
        Arrangement::ActiveOrRetained
    } else {
        Arrangement::Inactive
    };
    let Plan::Ready { lanes, .. } = plan(measured, 16.0 * text_scale, 12.0, arrangement)? else {
        return Ok(None);
    };

    let lanes: Vec<_> = lanes
        .into_iter()
        .map(|lane| {
            let bounds = match lane.placement {
                Placement::Pane { id } => rects[usize::from(id)],
                Placement::Continuous {
                    logical_start,
                    inline,
                } => {
                    let bounds = rects[0];
                    let offset = if rtl {
                        bounds.width - logical_start - inline
                    } else {
                        logical_start
                    };
                    Rect {
                        x: bounds.x + offset,
                        width: inline,
                        ..bounds
                    }
                }
            };
            ViewportLane {
                bounds,
                cards: lane.cards,
            }
        })
        .collect();
    Ok(Some(lanes))
}

#[cfg(test)]
mod tests;
