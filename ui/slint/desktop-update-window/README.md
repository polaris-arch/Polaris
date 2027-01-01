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

The popup tests check the displayed size for each update phase and follow
a theme change on the same window. The current colors live in
[PopupInk](popup.slint). Check native monitor placement, fonts and focus on
the target window manager.
