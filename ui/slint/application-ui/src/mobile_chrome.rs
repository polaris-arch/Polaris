//! Placement and paint boundaries only. The mobile shell owns navigation,
//! resolved safe regions, and chrome lifetimes. There is no renderer or OS I/O.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    fn right(self) -> f32 {
        self.x + self.width
    }
    fn bottom(self) -> f32 {
        self.y + self.height
    }

    fn valid(self) -> bool {
        [
            self.x,
            self.y,
            self.width,
            self.height,
            self.right(),
            self.bottom(),
        ]
        .into_iter()
        .all(f32::is_finite)
            && self.right() > self.x
            && self.bottom() > self.y
    }

    fn contains(self, inner: Self) -> bool {
        inner.x >= self.x
            && inner.y >= self.y
            && inner.right() <= self.right()
            && inner.bottom() <= self.bottom()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockEdge {
    Bottom,
    Left,
    Right,
}

pub const NAVIGATION_TABS: usize = 5;
pub const NAVIGATION_MARGIN: f32 = 8.0;
pub const NAVIGATION_TAP: f32 = 44.0;
const COMPACT_DOCK_HEIGHT: f32 = 52.0;

fn bottom_launcher_size(height: f32) -> f32 {
    // The compact Android button is smaller than its capsule. iOS uses the full row.
    if !cfg!(target_os = "ios") && height <= COMPACT_DOCK_HEIGHT {
        height.min(48.0)
    } else {
        height
    }
}

/// Reserve one row for both the five destinations and the optional launcher.
/// Use the host's unobscured pane, including its measured safe-area exclusions.
pub fn bottom_dock(mut bounds: Rect, compact: bool, end_margin: f32) -> (Rect, Rect) {
    let (width_limit, height_limit) = if compact {
        (248.0, COMPACT_DOCK_HEIGHT)
    } else {
        (500.0, 64.0)
    };
    let height = height_limit.min((bounds.height - end_margin) / 3.0);
    // Spend the gutter before shrinking any of the five tap targets.
    let min_tabs = if compact {
        width_limit
    } else {
        NAVIGATION_TABS as f32 * NAVIGATION_TAP
    };
    let minimum = min_tabs + NAVIGATION_MARGIN + bottom_launcher_size(height);
    let gutter = ((bounds.width - minimum) / 2.0).clamp(0.0, NAVIGATION_MARGIN);
    bounds.x += gutter;
    bounds.width -= 2.0 * gutter;
    let width = bounds.width.min(width_limit);
    let dock = Rect {
        x: bounds.x + (bounds.width - width) / 2.0,
        y: bounds.bottom() - height - end_margin,
        width,
        height,
    };
    (bounds, dock)
}

/// Place the flat iPhone's landscape capsule on the resolved physical edge.
/// `bounds` already excludes system chrome. The reading pane reserves the rail's strip.
pub fn ios_phone_side_dock(bounds: Rect, edge: DockEdge) -> Option<(Rect, Rect)> {
    let width = 48.0;
    // Keep the regular 16 pt edge on wide phones. Shrink it before taking
    // space from the 320 pt reading column on smaller landscape windows.
    let margin = ((bounds.width - 320.0 - width) / 2.0).clamp(NAVIGATION_MARGIN, 16.0);
    let strip = width + 2.0 * margin;
    let height = bounds
        .height
        .min(NAVIGATION_TABS as f32 * width + (NAVIGATION_TABS - 1) as f32 * 4.0);
    if height < NAVIGATION_TABS as f32 * NAVIGATION_TAP || bounds.width < 320.0 + strip {
        return None;
    }
    let mut reading = bounds;
    let x = match edge {
        DockEdge::Left => {
            reading.x += strip;
            bounds.x + margin
        }
        DockEdge::Right => bounds.right() - margin - width,
        DockEdge::Bottom => return None,
    };
    reading.width -= strip;
    let dock = Rect {
        x,
        y: bounds.bottom() - height,
        width,
        height,
    };
    Some((reading, dock))
}

/// Compute a compact dock and square launcher within the same continuous pane.
pub fn companion_dock(edge: DockEdge, bounds: Rect, dock: Rect, rtl: bool) -> Option<(Rect, Rect)> {
    let tabs_min = NAVIGATION_TABS as f32 * NAVIGATION_TAP;
    let gap = NAVIGATION_MARGIN;
    let (compact, launcher) = match edge {
        DockEdge::Bottom => {
            let size = bottom_launcher_size(dock.height);
            let width = dock.width.min(bounds.width - size - gap);
            if size < NAVIGATION_TAP || width < tabs_min {
                return None;
            }
            // Keep the normal dock centered if the launcher fits alongside it.
            let nav_x = if rtl {
                dock.x.max(bounds.x + size + gap)
            } else {
                dock.x.min(bounds.right() - size - gap - width)
            };
            let button_x = if rtl {
                nav_x - gap - size
            } else {
                nav_x + width + gap
            };
            (
                Rect {
                    x: nav_x,
                    width,
                    ..dock
                },
                Rect {
                    x: button_x,
                    y: dock.y + (dock.height - size) / 2.0,
                    width: size,
                    height: size,
                },
            )
        }
        DockEdge::Left | DockEdge::Right => {
            let size = dock.width;
            let height = dock.height.min(dock.bottom() - bounds.y - size - gap);
            if size < NAVIGATION_TAP || height < tabs_min {
                return None;
            }
            let y = dock.bottom() - height;
            (
                Rect { y, height, ..dock },
                Rect {
                    y: y - gap - size,
                    height: size,
                    ..dock
                },
            )
        }
    };
    (bounds.contains(compact) && bounds.contains(launcher)).then_some((compact, launcher))
}

/// Lay out measured tap boxes in semantic destination order.
pub fn dock_targets(edge: DockEdge, mut dock: Rect, rtl: bool) -> [Option<Rect>; NAVIGATION_TABS] {
    // A tall side capsule centers a 48 dp row for each glyph and its selection ring.
    // Short rails keep the entire available height for the five touch targets.
    const ROW: f32 = 48.0;
    let gap = if dock.width == ROW { 4.0 } else { 2.0 };
    let group = NAVIGATION_TABS as f32 * (ROW + gap) - gap;
    if edge != DockEdge::Bottom && dock.height >= group {
        let top = dock.y + (dock.height - group) / 2.0;
        return std::array::from_fn(|index| {
            Some(Rect {
                y: top + index as f32 * (ROW + gap),
                height: ROW,
                ..dock
            })
        });
    }
    // Compact tabs sit inside the capsule's rim. Spend that padding first
    // when a narrow pane would otherwise squeeze the five touch targets.
    if edge == DockEdge::Bottom && dock.height <= COMPACT_DOCK_HEIGHT {
        let inset = ((dock.width - NAVIGATION_TABS as f32 * NAVIGATION_TAP) / 2.0)
            .clamp(0.0, NAVIGATION_MARGIN);
        let vertical = ((dock.height - NAVIGATION_TAP) / 2.0).max(0.0);
        dock.x += inset;
        dock.y += vertical;
        dock.width -= 2.0 * inset;
        dock.height -= 2.0 * vertical;
    }
    std::array::from_fn(|index| {
        let slot = if edge == DockEdge::Bottom && rtl {
            NAVIGATION_TABS - 1 - index
        } else {
            index
        };
        let offset = slot as f32 / NAVIGATION_TABS as f32;
        // Derive both endpoints from the dock instead of accumulating rounding error.
        let end = (slot + 1) as f32 / NAVIGATION_TABS as f32;
        Some(if edge == DockEdge::Bottom {
            let x = dock.x + dock.width * offset;
            let x_end = dock.x + dock.width * end;
            Rect {
                x,
                width: x_end - x,
                ..dock
            }
        } else {
            let y = dock.y + dock.height * offset;
            let y_end = dock.y + dock.height * end;
            Rect {
                y,
                height: y_end - y,
                ..dock
            }
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryError {
    InvalidRect,
    TabOutsideDock,
    UnmappedTab,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnmountedNavigation {
    Hidden,
    UIKitOwned,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NavigationInput {
    Unmounted(UnmountedNavigation),
    AppOwned {
        /// The host has already chosen the physical edge. This does not
        /// interpret a hinge, mirror a resolved physical side, or move it.
        edge: DockEdge,
        dock: Rect,
        /// Measured tap boxes in the shell's existing tab order. Absent
        /// measurements are not zero-size tabs.
        tabs: [Option<Rect>; NAVIGATION_TABS],
        active: Option<usize>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NavigationPlan {
    Unmounted(UnmountedNavigation),
    AppOwned {
        edge: DockEdge,
        dock: Rect,
        marker: Option<Rect>,
        glyph_size: Option<u8>,
    },
}

pub fn navigation(input: NavigationInput) -> Result<NavigationPlan, GeometryError> {
    let (edge, dock, tabs, active) = match input {
        NavigationInput::Unmounted(state) => return Ok(NavigationPlan::Unmounted(state)),
        NavigationInput::AppOwned {
            edge,
            dock,
            tabs,
            active,
        } => (edge, dock, tabs, active),
    };
    if !dock.valid() {
        return Err(GeometryError::InvalidRect);
    }
    let mut glyph_size = None::<u8>;
    for rect in tabs.iter().flatten() {
        if !rect.valid() {
            return Err(GeometryError::InvalidRect);
        }
        if !dock.contains(*rect) {
            return Err(GeometryError::TabOutsideDock);
        }
        // A shared glyph size must fit the smallest actual tap box.
        let glyph = (rect.width.min(rect.height) / 2.0)
            .floor()
            .clamp(14.0, 26.0) as u8;
        glyph_size = Some(glyph_size.map_or(glyph, |prior| prior.min(glyph)));
    }
    let target = active
        .map(|i| tabs.get(i).copied().ok_or(GeometryError::UnmappedTab))
        .transpose()?
        .flatten();
    let marker = target.and_then(|r| {
        let side = r.width.min(r.height) - 4.0;
        (side > 0.0).then(|| Rect {
            x: r.x + (r.width - side) / 2.0,
            y: r.y + (r.height - side) / 2.0,
            width: side,
            height: side,
        })
    });
    Ok(NavigationPlan::AppOwned {
        edge,
        dock,
        marker,
        glyph_size,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalEdge {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContentFade {
    pub from_edge: VerticalEdge,
    /// Paint and clip only scroll content here, in the current coordinate
    /// space. Never apply this ramp to navigation, FAB, or status glyphs.
    pub strip: Rect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VerticalUnderlays {
    /// Actual measured chrome covering this scrollport's edge from above.
    /// Leave absent when content is docked below the chrome or geometry is unknown.
    pub top: Option<Rect>,
    /// Actual lower cover when scroll content goes underneath. A side rail
    /// or floating action is not a lower cover.
    pub bottom: Option<Rect>,
}

/// This is a directional alpha feather for content, not a backdrop blur.
/// The page rect is a measured visible scrollport (per pane if split).
pub fn content_fades(
    page: Rect,
    underlays: VerticalUnderlays,
) -> Result<[Option<ContentFade>; 2], GeometryError> {
    if !page.valid()
        || underlays.top.is_some_and(|r| !r.valid())
        || underlays.bottom.is_some_and(|r| !r.valid())
    {
        return Err(GeometryError::InvalidRect);
    }
    let short = page.height < 450.0;
    Ok([
        band(page, underlays.top, VerticalEdge::Top, 0.16),
        band(
            page,
            underlays.bottom,
            VerticalEdge::Bottom,
            if short { 0.18 } else { 0.24 },
        ),
    ])
}

fn band(page: Rect, cover: Option<Rect>, edge: VerticalEdge, cap: f32) -> Option<ContentFade> {
    let cover = cover?;
    let lo = page.x.max(cover.x);
    let hi = page.right().min(cover.right());
    if hi <= lo {
        return None;
    }
    let covered = match edge {
        VerticalEdge::Top if cover.y <= page.y && cover.bottom() > page.y => {
            cover.bottom() - page.y
        }
        VerticalEdge::Bottom if cover.y < page.bottom() && cover.bottom() >= page.bottom() => {
            page.bottom() - cover.y
        }
        _ => return None,
    };
    // Fade beyond the status bar and leave a short tail above the gesture area.
    // The host still owns the safe insets, including each half of a folded screen.
    let depth = match edge {
        VerticalEdge::Top => covered.max(16.0) + 24.0,
        VerticalEdge::Bottom => (covered + 12.0).max(28.0),
    }
    .min(page.height * cap)
    .floor();
    (depth > 0.0).then(|| ContentFade {
        from_edge: edge,
        strip: Rect {
            x: lo,
            y: if edge == VerticalEdge::Top {
                page.y
            } else {
                page.bottom() - depth
            },
            width: hi - lo,
            height: depth,
        },
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackingOwner {
    UIKit,
    App,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackdropEvidence {
    /// Verified real composed-content backdrop on the current surface.
    Supported,
    UnsupportedOrUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transparency {
    Allowed,
    ReducedOrUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChromeBacking {
    ManagedByUIKit,
    RealBackdrop,
    SolidCurrentToken,
}

/// Shared mobile navigation/FAB *backplate* policy. The icons, hitboxes, and
/// status remain unfiltered; there is no desktop material or color choice here.
pub fn chrome_backing(
    owner: BackingOwner,
    evidence: BackdropEvidence,
    transparency: Transparency,
) -> ChromeBacking {
    match (owner, evidence, transparency) {
        (BackingOwner::UIKit, _, _) => ChromeBacking::ManagedByUIKit,
        (_, BackdropEvidence::Supported, Transparency::Allowed) => ChromeBacking::RealBackdrop,
        _ => ChromeBacking::SolidCurrentToken,
    }
}

#[cfg(test)]
mod tests;
