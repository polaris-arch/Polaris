# QuickConnect app handoff: keep one receiver

Status: **native port blocked**, source regression executable. The probe is
not the formal Polaris app scene and must not observe or drain the live
request. No production change is part of this checkpoint.

## Current ownership on the migration baseline

- The [QuickControls extension](../../../src-tauri/gen/apple/QuickControls/QuickConnection.swift)
  owns its existing direct path. On refusal or failed start,
  its intent returns the App-opening intent. This checkpoint never calls
  that path and makes no change to consent or PacketTunnel.
- The [OpenPolarisIntent producer](../../../src-tauri/gen/apple/QuickControls/OpenPolarisIntent.swift)
  is also a source member of the formal app. On the main actor, a connect
  intent sets one volatile process-local slot and sends a nudge. Opening
  without connect does not deposit a request. Two pending requests before
  any drain coalesce to the newest note; a new process has no old slot.
- The [formal app target](../../../src-tauri/gen/apple/project.yml) uses
  TaoSceneDelegate. [VpnPlugin.load](../../../crates/tauri-plugin-polaris-ios/ios/Sources/VpnPlugin.swift)
  installs one [QuickConnectBridge](../../../crates/tauri-plugin-polaris-ios/ios/Sources/QuickConnectBridge.swift)
  before document start. The JavaScript nudge only asks the page to poll.
  The bridge's reply handler drains the slot and emits at most one connect
  receipt per deposit, with the refusal diagnostic sent through the
  already-existing route. The nudge is not a connection or render receipt.
- The [page listener](../../../ui/src/mobile/quick-connect.ts) polls once
  at installation and again on a hot nudge. It disposes the listener and
  clears its callback on unmount. [MobileApp](../../../ui/src/mobile/MobileApp.tsx)
  navigates to Home and records pending UI intent.
  [MobileHome](../../../ui/src/mobile/home/MobileHomeScreen.tsx) holds it
  until privacy is unlocked and the authoritative status and saved config
  are available; it then clears pending and uses the existing connection
  button handler only if neither connection owner is already active. That
  handler owns its existing busy, draft, and write rules. Receiving the
  request before unlock does not authorize starting a connection.

## Reproducible negative regression

From the repository root, use Node 24 and Swift 6.4 (or compatible Swift with
Foundation). Set SWIFTC explicitly if the compiler is not on PATH.

~~~sh
node experiments/slint-skia/ios/tests/quick-connect-receipt.mjs
~~~

The fixture reads the exact checked-in source bodies; if an anchor changes,
it fails instead of testing stale copies. It runs the producer and drain
statements on local Foundation, including two disposable test processes; it
does not run AppIntents, UIKit, WebKit, the formal app, Core or VPN. It feeds
those simulated bridge replies through the real injected WK script and
TypeScript listener in an isolated JS context and runs the exact Home
pending gate with an inert button sink. It covers no-connect open, cold
pending plus duplicate pull, hot duplicate nudge without duplicate drain,
replacement before drain, no replay in a fresh process, unknown reply,
listener cleanup, and readiness/active-owner negatives.

This is not an App Intent delivery, Apple compile, privacy unlock, current
frame, extension or installed-app receipt. In particular, it exercises
the policy behind the receiver, not registration of the Apple callback.

## Unblock the native path

Wire only when the formal UIKit app scene has the one authoritative Rust
runtime and the app's real privacy/readiness path. Transfer receiver
ownership as part of that same change; do not attach the candidate to
observe, mirror or take the live volatile slot alongside WK. Pending must
remain pending through cold launch, scene detach and locked/unready states,
with one accepted operation for a delivered request and no silent replay.

The final iOS probe still lacks a trusted actual presentation callback in
the pinned Slint Metal integration. Do not treat GPU submit, a display tick,
or an attached view as proof of reveal or permission to execute anything.
When validating the replacement, use a synthetic intent sink with the same
unsigned app scene first, to assert cold and duplicate-hot parity without
running Core or a real intent. Device/extension packaging remains a separate
acceptance stage.
