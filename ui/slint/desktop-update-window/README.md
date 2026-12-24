# Polaris desktop windows

`windows.slint` exports the update window, tray, in-app Dashboard and Taildrop
views. The desktop host in `app/src/slint_extras.rs` provides the
admitted AppRuntime and native window integration. The Slint modules render
that state and return intents to the host.

## Update window

Startup, tray and Settings share the updater slot. See
[the host contract](HOST-INTEGRATION.md) for the publication, activation and
close rules. The panel uses the five existing auxiliary locale bundles,
a 380-point logical width, phase-dependent heights and the original controls.

Run these offline checks from the repository root.

```sh
cargo test --locked --offline -p polaris-updater --lib popup::
cargo test --locked --offline --manifest-path ui/slint/desktop-update-window/Cargo.toml --lib
```

The window tests exercise a real `PopupSession` and the same
`DisplayFrame::project`, `BoundPopupView::seed_frame` and `apply_frame` paths
as the desktop host. Their test transport performs no transfer or install.

[The frozen visual reference](baselines/dev-1964c385-popup.json) records 15
RGB roles per theme and five window sizes. It lists the source blobs and
line ranges at `1964c385bdae9e1d159bddef2051531254289c12`. The explicit
and automatic light roles matched at extraction. Compare against this
reference when changing the window. Native monitor, font and focus checks
still require the target window manager.
