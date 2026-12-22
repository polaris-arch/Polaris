# Nodes / speed-test presentation slice

Isolated, read-only Slint experiment against App dev
`1964c385bdae9e1d159bddef2051531254289c12`; not wired to the app or Core.
It adds an immutable Rust view projection and a Slint render surface, not
a second sorter, selection/edit writer, speed-test service or receipt validator.

| Current Polaris contract | Boundary in this slice |
| --- | --- |
| [Desktop NodesScreen](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/components/screens/nodes/NodesScreen.tsx#L71-L100) separates effective list, disk nodes, pending save, saved selection and actual status. [configuredExitId](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/domain/actual-exit.ts#L46-L58) can return a saved/derived value while stopped. | Consume a saved ID and a separate **explicitly confirmed** runtime ID; do not feed the stopped selector's fallback to the confirmed field. Pending save comes from the edit owner. Neither exit ID is batch selection. |
| [projectVisibleServers](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/components/screens/nodes/nodes-list-projection.ts#L17-L57) serves desktop and mobile, and returns full ordered filtered IDs before the render window. [NodesGrid](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/components/screens/nodes/NodesGrid.tsx#L74-L126) keys by stable ID. | Take the owner's ordered IDs without duplicating text search, locale order or latency sort. Count logical visibility and batch intersection before slicing. Group empty, no filter result and off-window are separate. Ambiguous/missing IDs yield a projection error, not a silent partial grid. |
| [NodeCard](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/components/screens/nodes/NodeCard.tsx#L143-L178) distinguishes no observation, measured latency, timeout and not applicable; [speed-test contract](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/contracts/speed-test.ts#L20-L64) separates interruption from node failure and records failure phase/kind. | Carry separate admission and observation, including prior observation during a run or after interruption. Do not infer a failed sample from missing data or map all node failures to timeout. Exact localization/visibility policy is still supplied by the real owner. |
| Indexed `ResultIdentity` in `commands/speedtest.rs:1111` flows into `runtime/measurement_ledger.rs:271` and `supersedes_stored` (speedtest.rs:5465). | Only consume the ledger owner's accepted observations. This slice never compares fingerprints, retries connection, owns probe lifecycle, records measurements or accepts a result just because a UI ID matches. |

Practical proof: CodeGraph 1.6.7 on the exact dev checkout returns desktop and
mobile consumers of `projectVisibleServers`, including `useNodesRenderWindow`
and `MobileNodesScreen`, and both Nodes surfaces consume `configuredExitId`.

## Visual baseline

The shared native `design-system` owns Polaris palette and card primitives.
`ui/node-visuals.slint` contains only Nodes-specific values missing from that
palette, generated from the checked-out production CSS (not from screenshots).
This slice preserves the current name/source, latency, protocol and state-pill
hierarchy. Current runtime and batch selection remain distinct. It uses a
single framed compact list and a leading selection strip on narrow mobile,
then cards as the measured pane permits. It preserves the original visual hierarchy and spacing,
not the React/Tauri component tree.

| Production anchor | Slint migration |
| --- | --- |
| [Desktop card](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/components/screens/nodes/NodeCard.tsx#L226-L265) and [card CSS](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/styles/screens.css#L114-L156) | Keep name/source, dot, trailing latency, semantic badges, 200px minimum card width, 12px gap and desktop 470px content single-column threshold. |
| [Mobile list/card CSS](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/mobile/nodes/nodes.css#L455-L621), [width/posture owner](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/mobile/nodes/NodesScreenView.tsx#L544-L566) | Set the compact list without changing the saved list preference; use content width, mobile font size, actual pane/posture and host cap for grid columns. |
| [Production paint](https://github.com/polaris-arch/Polaris/blob/1964c385bdae9e1d159bddef2051531254289c12/ui/src/styles/materials.css) | Cards use production paint; RTL mirrors columns, pill order and logical edges without reversing the owner model. Long localized status moves below the name when needed; text elides visually but is intact in accessibility labels. |

## Reproduce

Use Rust 1.100.1, Slint 1.19.1 and edition 1.19. From this directory
with the toolchain/dependencies already cached:

```sh
cargo test --locked --offline --features slint-contract -- --test-threads=1
python3 tools/generate_visuals.py --check
out=$(mktemp -d)
for f in ui/fixture.slint ui/fixture-narrow.slint ui/fixture-rtl.slint; do
  slint-viewer --edition 1.19 --check "$f"
  slint-viewer --edition 1.19 --screenshot "$out/$(basename "$f" .slint).png" "$f"
done
```

The component tests assert actual Slint accessibility/layout bounds at narrow,
mid and desktop widths, including duplicate display names with distinct IDs,
separate saved/current/selection states, the cutover widths, stable owner order,
RTL mirroring and a stress label that must not cover the name. The viewer captures
are explicitly synthetic: EN desktop 920×440, EN narrow 390×515, and FA dark
620×470. They are not live data, native-device screenshots, a strict P140 pixel
diff, or proof of OS accessibility, scrolling performance, or omitted actions.

The desktop runtime now exposes a saved-catalog receipt from its published
ConfigManager cache and an independent runtime selection from the existing
Home status receipt. This is not yet an enabled screen: the saved-catalog
source preserves store order, which must not be substituted for the existing
locale-aware Nodes Name sort. The real query/draft/measurement owners must
supply ordered IDs, active scope and accepted readings to the existing Slint
panel. A renderer does not receive raw config, addresses, target URLs, or
credentials for this projection. A later address query must stay inside its
owner, not add an address column or copy that data into the panel.
