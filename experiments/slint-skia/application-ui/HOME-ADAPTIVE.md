# Mobile Home lane contract

`home_adaptive::plan` is a host-neutral Rust presentation plan, not a native
geometry decoder, Slint page, or new VPN state owner. The current App at
`1964c385b` remains the source. Mockups do not change the shipped Home arrangement.

- `ui/src/mobile/home/home-lanes.ts` is the canonical list of six cards and
  the real two-lane assignment. `HomeScreenView.tsx` retains the active
  arrangement while iOS rechecks the VPN or has system evidence. The caller
  supplies that arrangement separately from geometry; the render plan
  cannot infer a running VPN or remount cards as data grows.
- Use actual logical content size after rails, safe insets and occlusion.
  On an uninterrupted surface the current-App cutoff is `2 × 16.25em +
  actual gap`; the first lane rounds in logical pixels and the following
  lane absorbs the remainder. Short landscape keeps all six cards, places
  Rule Hits (and Traffic Composition only in the active arrangement) in
  the first lane, and never pads a lane with a fabricated issue card.
- `ui/src/mobile/ios-layout.ts::layoutHomeBook` has a separate `18em`
  book cutoff and accepts pre-qualified outer reading tracks from the
  shell. The host supplies physical pane identities in logical reading
  order (including RTL) and qualifies those tracks. Never broaden a safe
  pane across an unknown hinge. With no proven safe pane, the plan waits
  rather than assigning cards to blocked space.
- Home is capped at the current App's two lanes, using outer tracks on a
  confirmed three-pane book. Navigation changes may affect usable geometry,
  but must not invent a third content column, change card semantics, or add
  a new connection view. Keep the existing Host Traffic TOP and connection
  actions unchanged.
- Pending/apply, write feedback, notices, and nav are not additional cards.
  They keep their existing owners and do not alter card counts or lane
  assignment. Controls inside the Current card remain part of that card.

The first check is deliberately pure:
`cargo test --locked --offline --manifest-path experiments/slint-skia/application-ui/Cargo.toml`.
A future Slint consumer must bind the six slot identities and demonstrate
their actual render order, focus order, scrolling reach, and pending action
placement. In particular the current Android geometry contract reports one
safe rectangle; this slice does not upgrade it to multi-pane evidence or
claim iOS/Android real-device behavior.
