# Mobile Home lane contract

[`home_adaptive::plan`](src/home_adaptive.rs) places six cards from `READING_ORDER`
in lanes using the safe geometry supplied by the host. The caller selects
`Inactive` or `ActiveOrRetained`. The latter can preserve placement during an
iOS VPN recheck and carries no proof of connectivity.

- Use actual logical content size after rails, safe insets and occlusion.
  On an uninterrupted surface the current-App cutoff is `2 × 16.25em +
  actual gap`; the first lane rounds in logical pixels and the following
  lane absorbs the remainder. Short landscape keeps all six cards, places
  Rule Hits (and Traffic Composition only in the active arrangement) in
  the first lane, and never pads a lane with a fabricated issue card.
- The Rust book planner has a separate `18em`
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

Run `cargo test --locked --offline --manifest-path ui/slint/application-ui/Cargo.toml`
to check the planning rules. Check native reading and focus order, scroll reach
and pending actions on the target device with measured pane bounds.
