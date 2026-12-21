# One application model, five native hosts

```text
Rust domain and services → Rust application state → Rust ViewModel → Slint model → UI
UI callback (intent) → Rust application service → validated result → fresh ViewModel
```

Prefer native lifecycle integration over retaining the old host. A platform shell
is an adapter, not a second application. Preserve existing service contracts and
installed data while moving ownership; do not preserve Tauri solely to host new UI.

- **Domain and services own truth:** configuration, persistence, sessions, policies,
  permission-sensitive commands and upstream subscriptions. Do not duplicate the
  current owners or synthesize successful receipts.
- **Application state accepts observations:** the shared Rust presentation crate
  retains only the inputs needed by the current view. It projects connected state,
  effective outlet and attributable rates. Unready states and measured zero are
  distinct. Host observations do not become persistent configuration.
- **ViewModel and Slint:** Rust owns one coherent immutable snapshot. The adapter
  maps it to a Slint struct with one assignment, only when presentation changes.
  Slint renders labels, layout and interaction affordances. Focus, local animation,
  hover and scroll may stay local. No runtime calls, raw config, durable writes or
  second set of business rules in the renderer. Lists should use row IDs and row
  updates rather than rebuilding or owning a second domain list.
- **Intents travel up:** an action sends an ID/intent, not an optimistic success.
  Rust validates and persists, then publishes the outcome and resulting model.
  The current desktop prototype is read-only; its pending controls are not wired
  to production mutations.

| Native host | Owns OS integration; delegates application state to Rust |
| --- | --- |
| macOS | Application/window lifecycle, menus/tray, accessibility, permissions and existing helper boundary |
| Windows | Window lifecycle, tray/single instance, native authorization and existing service boundary |
| Linux | Window/display protocol integration, tray, desktop permissions and existing helper boundary |
| iOS/iPadOS | UIKit scene, system navigation, focus/keyboard, safe/fold bounds and PacketTunnel coordination |
| Android | Slint NativeActivity + android-activity, input/window geometry. VpnService, boot receiver, tile, widget, permission host and notification/push integration belong to the independent Kotlin system layer. A component that can start without UI must not depend on an Activity instance. New push functionality is not implied. |

The cross-platform Rust contract is being proven first on the experimental desktop
Home surface. This is not evidence that all five hosts already consume it, that
platform services have moved, or that native behavior has passed. Headless covers
Rust/state and Slint/interaction; true display, OS behavior and service teardown
are grouped separately. Equal results are not proof of a completed Tauri retirement.
