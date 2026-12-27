# Mobile navigation and content-edge contract

The [Rust navigation model](src/mobile_chrome.rs) uses the host's resolved
physical dock edge, measured tap boxes and the safe scrollport of each pane.
All rectangles share one logical coordinate space. Text direction controls
reading order. It does not override a physical dock position chosen by the system.

The shell keeps scrolling content, the stationary dock, pending actions and
floating controls separate. The selection plate follows the active tap box.
Tab icons use the smallest measured tab. Android sizes the action icon at
36% of the button diameter after a 2 dp inset on each side, bounded to 17–22 dp.
Portrait iPhones use a 20 pt action icon in the same compact row. The five
tabs and independent action button sit side by side. UIKit hides its own
bar while this row is mounted and still tracks the
selected destination. Duo and wider native layouts keep their UIKit controls.
In both iOS layouts a routing editor keeps the current tab until it closes.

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
ui/slint/application-ui/Cargo.toml`. This gate covers typed
layout/paint instructions. Rendered frames, native backdrop availability,
actual view hit regions and Android/iOS integration need separate acceptance.

## Fold/navigation acceptance matrix

Keep existing Home card placement, connection entry points and five destinations.
Use the measured window, existing resolved navigation owner and verified usable
panes, never the marketing name of a device. The geometry tests cover the
shared contract. Each row below needs device evidence.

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
