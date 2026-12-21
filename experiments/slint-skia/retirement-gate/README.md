# Legacy Tauri retirement checkpoint (read-only)

This inventories the **checked-in Git tree** at Polaris dev
`1964c385bdae9e1d159bddef2051531254289c12` by default. Use a locally
available candidate commit explicitly to compare:

```sh
python3 experiments/slint-skia/retirement-gate/inventory.py --repo . --json
python3 experiments/slint-skia/retirement-gate/inventory.py --repo . --ref HEAD
python3 experiments/slint-skia/retirement-gate/inventory.py --repo . --ref HEAD --retirement-gate
```

No remote, generated app, OS service, profile, device, build, or working-tree
changes are read or made by this command. The report contains checked-in file
paths, rule names, line positions and counts, not extracted source text. It
hash-pins neither a working tree nor an unpacked artifact: inspect those
separately.

## What it separates

- **Build/release**: Tauri configs, version pins, CLI invocations and workflows.
- **Dependency/features**: Cargo manifests and lock inventory, aliases using
  Cargo `package` keys, Cargo feature strings, JS manifests and locks.
  This includes an indirect Cargo path into the legacy host (even when its package is named Polaris), and is a source scan rather than the resolved feature graph on each target.
- **Runtime/transport**: Rust command/app/window/IPC and event registration;
  JS imports, invokes and subscribers; Android Tauri/Wry activity and
  plugin edges; iOS plugin/WKWebView and native entry edges.
- **Installed asset channels**: main, tray, mobile and update-popup web
  surfaces, capability manifests, frontend root, installer hooks, localized
  plist strings and captured Core/dashboard/rule resource references.
  A Core/helper or native platform asset referenced by the old bundler is a
  **port-and-verify item**, not a deletion instruction.
- **Context, not release blockers**: tests/fixtures, documentation/design
  archives, vendored source and non-production probes. The Slint native app's
  remaining Rust Tauri coupling is separately shown as candidate integration.
  Scope is classified by path; inline test/doc code and dynamic wiring may
  require manual classification and follow-through.

Finding totals are file × rule pairs; per-scope file counts are distinct within that scope and may overlap between scopes. Default execution succeeds when the inventory report was produced. See
`status`, not the shell exit alone. With `--retirement-gate`, exit 2 means
the static checkpoint does **not** authorize retirement, whether consumers
remain or source appears clear. Exit 3 means incomplete/unread coverage.
This first gate has no production-approval shortcut: even with zero product
findings, report `required-independent-review`. No checked-in match is not
evidence that a feature was migrated.

## Required beyond the inventory

1. Reconcile actual Cargo feature resolution and packaged UI/window/installer
   entries per OS/architecture against a frozen, approved product matrix.
2. Enumerate and compare the signed/installed artifacts: installer payload,
   dynamic dependencies, packaged resources and entrypoints; match app ID,
   signing and updater/upgrade receipts. A clean source tree is insufficient.
3. Verify equivalent tray/update/launch paths, service/consent ownership,
   extension/widget independence, protected assets and no duplicate writers.
   Run established device tests separately. Track intentional retirements
   rather than silently dropping a feature.

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover \
  -s experiments/slint-skia/retirement-gate -p 'test_*.py' -v
```
