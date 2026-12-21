# Desktop update window: read-only Slint fixture

This opt-in fixture is not the application updater or a replacement window.
`DesktopUpdatePanel` is reusable Slint content. Rust `BoundPopupView` takes a
seeded `PopupSession::view()` before creating the fixture, applies refreshes
from that same window generation, and emits typed intents without acting.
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
visual comparison, and proven routing of the same intent to the original action
owner. The fixture rejects both cross-window generation and older popup publications
within a generation. A shipping host must still publish authoritative live
appearance epochs and use the combined host guard.
