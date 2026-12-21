# Native Slint design assets

These are native shared assets for new page composition, not wrappers around
Tauri, WebView, DOM or the legacy widget tree. Stable appearance is the migration
contract, not an instruction to recreate old host structure.

- `tokens.slint`: narrow, generated subset of the approved Polaris visual and
  locale contract. The conversion script reads the existing token/locale sources
  at authoring time; the native runtime imports only Slint. Keep regeneration
  drift checked until the cross-surface design-token source is formally moved.
- `surface-card.slint`: tokenized frame, no business state or host dependency.
- `traffic-trend-card.slint`: reusable visual with supplied labels, paths,
  scales and ticks. No samples are measured or interpolated here. Compare the
  opt-in `home-traffic-study` harness before adding to product Home.
- `motion-cue.slint`: decorative motion over a committed state. Unknown OS
  preference defaults to reduced; actual preference belongs to native shells.

Compose pages based on current platform constraints and available pane area.
Use native layouts and explicit callbacks; no one-to-one legacy rendering layer.
