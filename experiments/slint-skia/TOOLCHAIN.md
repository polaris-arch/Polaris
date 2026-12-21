# Slint development and acceptance toolchain

Baseline: **1.19.1 stable**, edition **1.19**. Keep Rust Slint crates, Slint
compiler, Slint testing backend and CI viewer on the same version. LSP/editor
integration can update independently only if it supports the pinned edition.
Review major/minor updates in a separate change; don't introduce nightly in a
migration slice.

| Layer | Tool and role |
| --- | --- |
| Codex | [Official Slint plugin](https://docs.slint.dev/latest/docs/slint/guide/tooling/ai-coding-assistants/), for diagnostics, docs and preview. Install per client only when requested. |
| Claude Code | Same [official Slint distribution](https://github.com/slint-ui/ai-plugins), with its own client plugin; not a separate UI specification. |
| VS Code | [Official Slint extension](https://docs.slint.dev/latest/docs/slint/guide/tooling/vscode/) for Slint diagnostics and preview; rust-analyzer for host types. For non-VS Code editors use the official slint-lsp for `.slint`, not a second simultaneous Slint language server. |
| Scripted automation | Official `i-slint-backend-testing` pinned to the application. Run in-process by default; no display, ports, or agents required. |
| Agent interaction | Slint's embedded runtime MCP, in an isolated synthetic fixture only. It can inspect the rendered tree and trigger interactions but cannot substitute for deterministic acceptance. |

## Headless baseline: local first, callable by CI

Run from the repository root with the official 1.19.1 viewer:

```sh
experiments/slint-skia/tool/verify-headless.sh /path/to/slint-viewer /tmp/polaris-slint-headless
```

The entry point checks Rust application state, compiles the real Slint component
and verifies scripted pointer, keyboard and accessibility behavior, then renders
the five-language, two-theme, three-size matrix. It validates dimensions and
per-render repeatability; receipts explicitly do not claim P140 or native parity.

## Screenshot + UI tree + action: local debug MCP lane

The stock viewer that produced our PNGs is not the running MCP application.
Build the isolated fixture with the pinned MCP and software renderer first, then
run the local probe. No editor plugin is required for the smoke:

```sh
cargo build --locked --manifest-path experiments/slint-skia/mcp-fixture/Cargo.toml --features slint/mcp
python3 experiments/slint-skia/tool/verify-mcp.py \
  --binary experiments/slint-skia/mcp-fixture/target/debug/polaris-slint-mcp-fixture \
  --output /tmp/polaris-slint-mcp
```

The probe starts its own debug-only app on an ephemeral loopback port, verifies
there is one fixture window, captures PNG and tree before/after an Apply click,
asserts that the pending controls disappear, and closes the app. Its renderer
is headless software, not Skia; it verifies the automation transport, not visual
parity. The fixture has no configuration, Core, VPN or real-system action.
Do not bind outside loopback, use live profiles, or include MCP or component debug
metadata in package/release features.

## CI acceptance lanes

1. Add the headless entry point to the existing UI CI on the approved migration
   branch. Pin the viewer artifact and verify its checksum; retain logs and
   receipt on failures. Do not replace deterministic tests with an agent run.
2. Treat interactive runtime MCP as a debug/screenshot workflow and separate
   it from the compulsory no-socket-in-process tests. Retain tree/actions and
   before/after screenshots only from read-only test fixtures.
3. Batch Linux/Windows/macOS desktop targets and Android/iOS SDK builds on their
   actual target runners. Android needs API 26 plus NDK r30 tooling; Swift/Xcode
   and Android native-link/package lanes should report unrun rather than pass on
   synthetic evidence. Device-only checks remain a separate later batch.

No tool installation, workflow trigger or CI run is implied by this file.
