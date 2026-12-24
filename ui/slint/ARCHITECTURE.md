# One application model, five native hosts

```text
Rust domain and services → Rust application state → Rust ViewModel → Slint model → UI
UI callback (intent) → Rust application service → validated result → fresh ViewModel
```

Each platform shell connects its lifecycle, input and native services to the shared Rust application.
Opening or restoring a window reuses the admitted runtime and its existing profile.

The [Rust host](../../app/src/slint_host/) reads configuration, observations
and operation results from the current runtime. A missing measurement and a
measured zero remain distinct. The [presentation models](application-ui/src/)
hold the data required for display.

Slint keeps local interaction state such as focus, scrolling and hover. A
control sends the action and its target ID to Rust. The application validates
the request, persists changes when needed and publishes the result. Saving a
configuration and applying it to the running Core are separate outcomes.

| Native host | System responsibilities |
| --- | --- |
| macOS | Application/window lifecycle, menus/tray, accessibility, permissions and existing helper boundary |
| Windows | Window lifecycle, tray/single instance, native authorization and existing service boundary |
| Linux | Window/display protocol integration, tray, desktop permissions and existing helper boundary |
| iOS/iPadOS | UIKit scene, system navigation, focus/keyboard, safe/fold bounds and PacketTunnel coordination |
| Android | NativeActivity input and window geometry. Kotlin manages VpnService, the boot receiver, quick settings tile, widget, permissions and notifications. |

The [headless tests](TOOLCHAIN.md) cover models and Slint interactions.
Installation, window behavior, permissions and service teardown require checks
on the corresponding platform.
