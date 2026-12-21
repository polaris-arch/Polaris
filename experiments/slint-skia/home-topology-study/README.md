# Home topology: compact pane study (opt-in, synthetic)

**Recommendation under test:** keep the approved wide Home Sankey unchanged.
In a narrow pane, keep the existing host row and relative count, but let the
user expand one target inline to recover the already-known outbound breakdown.
Do not squeeze all three Sankey columns onto a small pane or expose a second
routing control. Default collapsed; the comparison fixture opens one host so
its information is visible in a screenshot. Expansion is read-only and by
the stable host key, not by display order.

## Why this small exception

At production reference `1964c385bdae9e1d159bddef2051531254289c12`:

- `HomeScreen.tsx:1237–1239` uses the existing Sankey; `components.css:205–215,230–239`
  measures the **card container**, not device class, and switches to narrow
  content at 540 logical px. Keep this decision at the eventual shell boundary,
  using usable content after insets/rails. This study is only the compact side.
- `ConnectionTopology.tsx:548–579` draws host name, aurora bar, and count in
  the narrow fallback, but no route relationship. At 390 px the synthetic
  inline reference elides the 34-character hostname and reports 9; the
  candidate allocates a stable name/count/disclosure line and, when inspected,
  exposes **5 proxy / 3 direct / 1 blocked** using the same underlying 9.
  Route dots match `topology-layout.ts:122–160`: flow for proxy, faint for
  direct/aggregate, warning (not error) for block. Display strings distinguish
  the latter two even without color. Shared `design-system/tokens.slint` is
  used directly and five locale labels are generated from the production JSON.
- `ConnectionTopology.tsx:46–54,96–128,496–522` fences projection by generation,
  query and slot budget; privacy has no projection and stopped differs from
  confirmed active-with-zero. The study renders Live, Loading, Stopped,
  ConfirmedEmpty, ConfirmedNoMatch and Hidden separately. Only the caller that
  owns matched-view projection may declare no-match or empty. No button or
  row from a stale receipt is shown outside `live`.
- `ConnectionTopology.tsx:416–459` and `topology-layout.ts:26–42,89–109`
  distinguish real hosts from the aggregate sentinel. The study does not
  display an action for aggregate hosts and never provides "add rule".
  `crates/stats-engine/src/aggregator.rs:867` projects existing full-table values;
  no second aggregation owner, no demand polling, and no delivery of full
  connection data are introduced here. `fixture.json` is fake data, including
  domains under reserved example names. It checks route sums and identity
  uniqueness only for synthetic generation.

The study preserves visual intent, not the old Web DOM or exact skin:
shared color/type hierarchy and separation are retained; the card is rendered
as an isolated solid surface. It is neither an exact P140 reproduction nor
a proposal to redesign the rest of Home. It does not implement search/hover,
wide Sankey, rule editing, real data, platform sensitivity, or accessibility
sign-off. The test that exercises assistive-role callbacks is a software gate,
not a screen reader session.

## Files and verification

- `topology.slint`, `types.slint`: independent CompactTopology; the parent passes
  bounded rows, phase, total and the selected ID, receives a string intent, and
  owns any state/lifecycle. The view never reads the fixture directly.
- `fixture.slint`, `fixture.json`, `prepare.py`, `generated.slint`: separately
  marked sample shell and reproducible locale/data projection.
- `verify.py`: official Slint viewer 1.19.1 paints nine distinct PNGs, checks
  dimensions plus per-case byte-identical A/A, appends a hash receipt.
- `src/lib.rs`: no-event-loop software gesture, scoped route, state, and RTL
  bounds checks; no OS-window or true keyboard/device claim.

```sh
python3 experiments/slint-skia/home-topology-study/prepare.py --check
python3 experiments/slint-skia/home-topology-study/verify.py \
  --viewer /path/to/slint-viewer-1.19.1 --output /tmp/polaris-topology-receipt
cargo test --locked --manifest-path experiments/slint-skia/home-topology-study/Cargo.toml
```

For visual review start with `390-inline-reference-zh.png` and
`390-detail-zh.png`, then `340-detail-fa-dark.png` and `510-short-ru.png`.
The inline reference is a synthetic reconstruction of the contract above,
not a production screenshot. No existing Dashboard/Home is switched to this
by default; integrate only a selected visual slice after review against the
actual production App.
