# Slint development and acceptance toolchain

The [application manifest](../../app/Cargo.toml) pins Slint. The [interaction
tests](ui-interaction/Cargo.toml) use the matching `i-slint-backend-testing`
version to run components in process without a display. Use the repository
[Rust toolchain](../../rust-toolchain.toml) and an editor that supports the
Slint version in the manifest.

## Headless checks

Run from the repository root.

```sh
python3 ui/slint/tool/prepare-ui.py --check
cargo test --locked --manifest-path ui/slint/Cargo.toml --workspace --lib --jobs 1 -- --test-threads=1
```

The first command checks generated Slint labels against the locale catalogs.
The UI workflow runs the second command for the shared presentation models,
the desktop surface, the update window and component interactions. The four
suites share one lockfile. Serial compilation keeps the two generated dashboards
from reaching peak memory usage together. Use the native hosts for platform behavior and the
[visual checks](VISUAL-BASELINE.md) for layout and rendering.
