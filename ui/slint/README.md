# Polaris native interface

Polaris uses Slint for the interface and Skia for rendering on all five
platforms. The Rust `AppRuntime` owns application state. Windows and scenes
attach to that runtime and send actions through the [Rust host](../../app/src/slint_host/).

| Platform | Application entry | System integration |
| --- | --- | --- |
| Windows, macOS and Linux | [Desktop host](../../app/src/slint_host/desktop.rs) | Window lifecycle, single instance, system tray and desktop helper |
| Android | [NativeActivity](../../app/mobile/android/app/src/main/java/com/polaris2/app/PolarisNativeActivity.kt) and [Rust entry](../../app/src/android_ui.rs) | [Kotlin services](android/SYSTEM-BOUNDARY.md), permissions, VPN, shortcuts and window geometry |
| iOS and iPadOS | [UIKit scene](../../app/mobile/apple/polaris_iOS/PolarisSceneDelegate.swift) and [Slint surface](../../app/src/slint_ios.rs) | UIKit navigation, input, safe areas, PacketTunnel and [QuickControls](ios/QUICK-CONNECT-ACCEPTANCE.md) |

See the [host boundaries](ARCHITECTURE.md) for how the [Rust presentation models](application-ui/src/) feed the [screens](screens/) and [shared components](design-system/README.md). The [source assets](../src/) supply
translations, flag data and contract fixtures.

## Tray and windows

Windows and macOS pass tray clicks to [the same Slint card](desktop-update-window/tray.slint).
Linux presents a native indicator menu with an entry for that card.
Manual nodes, mesh nodes and each subscription are separate groups. The tray
orders each full group by the Home picker's name or latency preference before
showing up to 200 nodes. A selected node outside the first 200 takes the last
slot. Larger groups start with a link to manage all nodes in the main window.
The [window owner](../../app/src/slint_host/desktop.rs) handles
both hidden windows and windows released in lightweight mode.

The [update window](desktop-update-window/README.md) and [in-app Dashboard](../../app/src/slint_extras/dashboard.rs)
use Slint. Core can also serve a separate browser dashboard. Desktop packages
include that site's resources for Core. Polaris opens its own Dashboard in a
native window.

## Isolated checks

Run from the repository root with the [native build dependencies](../../docs/build-and-package.en.md).
The [toolchain notes](TOOLCHAIN.md) cover label generation, presentation models
and display-free component interaction.

```sh
cargo test --locked -p polaris --lib slint_desktop::tests::slint_cold_wiring_and_window_lifecycle -- --exact
cargo test --locked -p polaris --test desktop_single_instance_boundary
```

The cold test opens a temporary profile and checks runtime ownership, initial state,
recall, observer lifetime and final release without opening a production window.
On Linux, run the two-process test on a disposable session bus.

```sh
dbus-run-session -- cargo test --locked -p polaris-linux-instance --lib --test session -- --include-ignored --test-threads=1
```

These checks leave native focus, system menus and visible window placement for the platform pass.
