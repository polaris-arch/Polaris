# Polaris Slint + Skia migration

Independent experiment on Polaris dev 1964c385bdae9e1d159bddef2051531254289c12. No changes to the production or Flutter branches, an installed profile, or release configuration. Shared runtime changes on this branch keep the current Tauri consumers in place.

| Lane | Scope | Not implied |
| --- | --- | --- |
| Desktop | Slint 1.19.1, Winit + Skia explicitly selected; original brand asset and generated resolved P140 tokens and five locales. The shown window uses an explicit unbound status. | A headless screenshot is not P140 parity, a GPU run, true window relaunch, or Core data. |
| Core consumer | Reuses the existing polaris-singbox-grpc client with the verified Linux Core from the dev manifest, one unprivileged loopback profile, and a managed child. | This standalone Core test is not wired into the Slint window or the production AppRuntime. |
| Android | Isolated API 26 proof: Jetpack WindowManager fold geometry and AndroidX insets, plus a Slint Skia input surface. | Native Rust/JNI linkage, Gradle APK, physical fold, real IME or VPN parity. |
| iOS | UIKit-owned native shell and candidate Skia/Metal content surface. No extra UIWindow, no PacketTunnel changes. | Swift↔Rust factory/C-ABI integration, actual Duo viewport events, installed build, VoiceOver or IME. |

## Headless render

Run from this directory with the verified official slint-viewer 1.19.1:

    python3 tool/prepare-ui.py --check
    slint-viewer --edition 1.19 --check ui/capture-light.slint
    slint-viewer --edition 1.19 --check ui/capture-dark-fa.slint
    slint-viewer --edition 1.19 --screenshot light.png ui/capture-light.slint
    slint-viewer --edition 1.19 --screenshot dark-fa.png ui/capture-dark-fa.slint

All capture values are synthetic. The upstream viewer uses headless software rasterization without `--backend`, preferring Skia when built with it. The fixture launcher requires a display. For real Winit/Skia smoke, build this independent crate and run with `--cycle-probe` only inside an isolated test desktop. It hides and reopens the same UI instance; it does not provide tray or real Core integration.

## Go/no-go

1. Linux and Windows: same real Core PID, OS start identity and Core incarnation across actual close/reopen, maximum one statistics consumer, stale results rejected. Compare RSS, first frame, scrolling and hidden CPU on equal inputs.
2. iOS: real Slint content and UIKit navigation/modal in the same UIWindowScene, actual Duo geometry, then VoiceOver, keyboard and lifecycle.
3. Android: build at API 26 minimum; test physical fold, narrow software split and Persian IME. Adopt existing VPN service only when a dedicated real-service check is available.
4. No Tauri retirement, install, new application identity, or publication for this prototype. Before any distribution, check licensing and attribution.

## First product migration slice

The opt-in native-app target consumes the shared snapshots and status attachment in the existing AppRuntime package. It uses a fresh profile, never opens a Tauri window, and does not start, stop or adopt a real user's Core. The dependency still links the old runtime package during extraction; this does not prove Tauri can already be removed. The fixture launcher and native-app are separate. There are no package, upgrade, or retirements until corresponding checks pass.

## Headless component interaction

From the repository root:

```sh
cargo test --locked --manifest-path experiments/slint-skia/ui-interaction/Cargo.toml -- --test-threads=1
```

The Slint testing backend exercises the real component with synthetic input. These checks cover pending-control visibility, distinct Apply/Reset callbacks (pointer, Return and accessibility action), narrow Persian RTL geometry, and isolation of fixture captions. They do not exercise native input or write an AppRuntime configuration.

## Headless runtime acceptance

Use the production workspace lock for local cold acceptance:

```sh
cargo test --locked -p polaris --features slint-desktop-host --test slint_cold_wiring -- --nocapture
```

It runs the same assertions as the app: the opt-in `native-app --headless-check` enters before creating a Slint renderer or event loop. It opens only a temporary profile and verifies the actual AppRuntime's projected configuration, stopped-status generation, first cold stats receipt, exclusive subscription, and detach/reopen state. It must be built with the legacy runtime's current Linux system dependencies until that crate is split; headless does not mean dependency-free. A passing cold run is 4/4 cold adapter checks only, not connected traffic, native window acceptance, or evidence for Tauri retirement. The actual Core fixture must be run on a machine that allows the Core's Linux Netlink initialization.
