# Mobile navigation and content-edge contract

This is a Rust presentation boundary for a future native Slint shell, not a
change to the shipped Android/iOS page, frozen folding or card layout, palette,
route behavior, or connection switch. All rectangles share one logical
coordinate space, with a measured safe scrollport per pane.

## Existing ownership retained

- `ui/src/mobile/ios-layout.ts::navigationRailSide` owns physical navigation
  side, including system precedence and the tabletop fallback. The Rust
  contract consumes the resolved edge and measured boxes. It never
  mirrors a physical rail from text direction, chooses a new fold layout,
  derives another pane, or instantiates app-owned chrome over UIKit.
- `ui/src/mobile/MobileShell.tsx` keeps the scrollport, stationary dock,
  pending slot and floating controls separate. The Rust contract consumes
  those boundaries, not an approximation of them from device class.
  `BottomNavigation.tsx` supplies the observed selected-plate geometry and
  glyph rule: center in the real active tap box; shared size follows the
  smallest measured box. No destination, state indicator, or actions are added.

## Two independent paint decisions

- **Content feather:** requires a measured upper/lower underlap across the
  matching vertical edge and a positive horizontal overlap in that pane.
  Output stays inside the scrollport, points inward, and is depth-capped for
  short height. Touching/disjoint bars, an interior overlay, missing
  measurements, and another pane's chrome yield no band. There is no
  side mask, backdrop blur, shadow, tint, or instruction to paint chrome
  glyphs/FAB/status. The shell must pass actual vertical covers, never a
  side rail or an approximate safe inset as a cover.
- **Mobile navigation/FAB backplate:** UIKit-owned chrome stays system-owned.
  For an app-owned backplate, only verified sampling of real content on the
  current surface plus a permitted transparency preference can yield a
  native backdrop. Reduced/unknown preference and unavailable/unknown
  sampling use the same current solid surface token. This does not apply a
  desktop material or a blur to any controls. Unsupported rendering never
  produces simulated/fake blur. Content feather and the backing decision
  do not depend on one another.

Headless gate: `cargo test --locked --offline --manifest-path
experiments/slint-skia/application-ui/Cargo.toml`. This gate covers typed
layout/paint instructions, not rendered frames, native backdrop availability,
actual view hit regions, or Android/iOS integration. The Android FoldProbe
and iOS PaneSmoke are not the production mobile shell, so this change does not
wire those experiments in place of a genuine App route.

## Fold/navigation acceptance matrix

Keep existing Home card placement, connection entry points and five destinations.
Use the measured window, existing resolved navigation owner and verified usable
panes, never the marketing name of a device. The Android safe-scrollport probe
and the pure geometry tests do not certify any device row below.

| Geometry | What the candidate must preserve on the same build |
| --- | --- |
| Outer screen / ordinary phone, portrait and landscape | Existing compact bottom or eligible physical rail, with safe area, clear glyphs and independent FAB hit box. A keyboard resize must not masquerade as rotation. |
| Two usable inner panes, both orientations | Keep the existing qualified reading tracks. Validate the actual physical rail side against the usable outer edge. No navigation target or indicator can cross the hinge. |
| Tri-fold open to two or three usable panes, both orientations | Use the actual usable regions and existing outer-track layout. Check left- and right-side rail placements where the host qualifies them. Never invent a third content lane or detail route. |
| Tabletop, half-open posture, or a narrow pane | Keep the existing bottom/compact fallback. Test the available lower dock, if present, above the hinge and system inset. Unknown bounds must not paint a control over an obstruction. |
| iPad/Duo and window resizing | Keep UIKit navigation ownership when reported. Verify UIKit handoff, reachable actions and no duplicate Slint bar; don't extrapolate hardware fold data from a split window. |

For each row capture both themes, initial and scrolled states, navigation
focus/selection/re-selection, a page action, font scaling, and rotation or
posture transitions where supported. Clipped controls and any side blur are a
failure. Top or bottom fading must stay in the scroller and not soften the
navigation, FAB or status glyphs. Native screenshots/interaction and real
backdrop proof are tracked separately from headless checks.
