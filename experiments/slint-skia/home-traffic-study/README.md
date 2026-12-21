# Home traffic, isolated visual proposal

Current reference: Polaris dev `1964c385b`,
`ui/src/mobile/home/HomeScreenView.tsx:1177` and
`ui/src/mobile/home/home.css:968–1041`. Preserve the frame, download/up
colors, common scale, and missing/zero distinction. The proposed changes
are legibility only: leave a gutter for axis labels, keep measured segments
open across gaps, distinguish upload with the existing dashed convention,
and use fewer time labels in the narrow pane without changing its span.
The paths explicitly fill the same axis rectangle at every width so the tip
cannot claim an older time simply because the panel got wider.

The reusable implementation is `../design-system/traffic-trend-card.slint`.
The study is synthetic: it neither computes Core rates nor implements real
history/measurement expiry. The label "Now" is a fixture, not a runtime sample.
No product Dashboard wiring or final design acceptance is implied.

Run pinned `slint-viewer 1.19.1 --edition 1.19 --size 390x314 --screenshot out.png fixture.slint`
and repeat at `760x314`. Render `traffic.slint` with no input to inspect
the no-sample state. Geometry, true timestamps, lifetime and accessibility
remain separately asserted in the eventual product adapter.
