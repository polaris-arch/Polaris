# Desktop update window: read-only Slint fixture

This opt-in fixture is not the application updater or a replacement window.
`DesktopUpdatePanel` is reusable Slint content. Rust `BoundPopupView` takes a
seeded `PopupSession::view()` before creating the fixture, applies refreshes
from that same window generation, and emits typed intents without acting. The adapter's `on_action` carries the
window generation and publication seen by the user. The Rust updater's
shared owner admission checks that receipt against the current slot; the
shipping WebView IPC uses the same phase gate with its unchanged, unstamped
wire payload. Neither the Slint fixture nor this admission API runs effects.
Tests drive the real host-neutral updater session through its existing phase
constructors; the transport only suppresses OS/IPC. No updater service,
transfers, install, network, credentials, Tauri code or permissions are involved.

The panel reads the existing five auxiliary locale bundles and retains the
popup palette, fixed 380px width, owner-supplied phase heights, close button,
ordered actions, progress facts, and distinctions between Done, NoUpdate,
and Error. The 11px desktop pending strip belongs to a different surface and
is not reused here. These are native headless semantic/geometry checks, not a
pixel comparison. No promise of platform fonts or wrapping parity yet.

```sh
cargo test --locked --offline --manifest-path experiments/slint-skia/desktop-update-window/Cargo.toml
```

No retirement gate is satisfied by this fixture alone. A real window host still
needs same-owner push/replay, auto-close generation guarding, monitor placement
and no focus theft on Windows/macOS/Linux, live theme/language changes, exact
visual comparison, and wiring the admitted native intent to the live effect dispatcher. The fixture rejects both cross-window generation and older popup publications
within a generation. A shipping host must still publish authoritative live
appearance epochs and use the combined host guard.

## Frozen legacy parity inputs

The headless palette/size test now uses
[dev-1964c385-popup.json](baselines/dev-1964c385-popup.json), not the live legacy
popup stylesheet. It freezes only 15 RGB roles per theme and the five
owner-sized window bounds, extracted from Git objects at exact dev
`1964c385bdae9e1d159bddef2051531254289c12`. The JSON names both source blobs and
line ranges: verify via `git show <dev>:<path>` and `git rev-parse <dev>:<path>`.
The explicit light and auto-light CSS role maps were identical at extraction.
The old CSS blob was also identical on migration base `14beaa2`.

This is a test baseline only, not an authorization to remove the old CSS.
Production `ui/src/update-popup/main.ts` still imports it. No pixel or platform
window claims are derived from these source facts.
