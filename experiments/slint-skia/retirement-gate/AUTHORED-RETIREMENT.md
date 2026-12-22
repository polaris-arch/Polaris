# Tauri authored-asset retirement ledger

App reference: `1964c385bdae9e1d159bddef2051531254289c12`.
Audited migration snapshot: `8c43ba2b775d00633cd221f91217d5e5351d0ba8`,
tree `8c5ea66e76532196644f3dcbeb875ef7c1e8fd62`.

**1/15 production consumer groups retired; 14 still active.** Count one
independently verifiable replacement/removal unit, not each file, search
match, test or platform build. Shared retained assets are not retired and
not in the denominator. If a newly found independent consumer warrants a
new row, add an ID and update the denominator explicitly.

| ID | Status | Active owner or retirement evidence | Branch cleanup gate |
| --- | --- | --- | --- |
| R01-brand-source | Retired | `14beaa2` removes the duplicate logo source; Dashboard and Android launcher generation use byte-identical `assets/branding/polaris-logo.svg`. | Old path absent, no references; 20 render input specs and 23 asset hashes verified. 20 PNGs and two adaptive XMLs unchanged; background XML comment only. Pinned renderer not rerun. |
| R02-desktop-web-root | Waiting | `ui/index.html`, `ui/src/main.tsx`, Vite input; desktop window in `src-tauri/src/lib.rs`, implicit WindowConfig index URL and default capability. | Product Slint main window passes cold start, reopen and representative intents. Old default URL, Web entry and exclusive staged resources absent. |
| R03-mobile-web-root | Waiting | `ui/mobile.html`, `ui/src/mobile/MobileMain.tsx`, Vite input and shared Android/iOS mobile window. About still uses its separate Web logo. | Both platforms use the replacement product entry; navigation, geometry and existing actions covered locally. Remove shared entry/exclusive assets only after both sides stop loading it. |
| R04-tray-web-window | Waiting | `ui/tray.html`, `ui/src/tray/main.tsx`, Vite input, `src-tauri/src/tray/window.rs` and tray capability. | Native tray overlay reaches original actions, state and focus/close. Check no old overlay HTML/handlers/capability load; retain OS tray behavior and imagery. |
| R05-updater-web-window | Waiting | `ui/update-popup.html`, `ui/src/update-popup/main.ts` and its live CSS import; Tauri update window, startup/tray entry, update-popup capability. Frozen Slint tests no longer read old CSS. | Startup and tray use the same replacement window and original updater owner. Exercise five phases, generation/publication, close/dismiss, log and completion without a second updater. No old window/HTML/CSS/ACL fallback in staging. |
| R06-dashboard-tauri-window | Waiting | `src-tauri/src/commands/misc/dashboard.rs` uses `WebviewUrl::External`; `ui/src/ipc/api/system.ts` and SettingsNetwork route to it, independent of Vite inputs. | Existing open/refresh/close relayed to replacement host, with no dynamic fallback to Tauri. Keep required Core dashboard content. |
| R07-android-webhost-transport | Waiting | Android Manifest and `MainActivity.kt`, TauriActivity/WebView, BackupPicker/VPN plugin and the system consumer of StatsBridge in BoxService. | Product NativeActivity path carries lifecycle, safe geometry, backup/permissions and stats. Move shared system logic before dropping Tauri glue; inspect merged Manifest, JNI and dynamic bridges. |
| R08-ios-webhost-transport | Waiting | `src-tauri/gen/apple/Sources/polaris/main.mm`, Swift VPN plugin, SystemTabNavigation, ViewportObserver, PrivacyShield, QuickConnectBridge and TurnCover paths that use WKWebView. | Product UIKit/Slint scene and adapter preserve lifecycle, privacy, navigation and shortcuts. Verify App and extension target membership before dropping WebHost glue. |
| R09-common-tauri-runtime | Waiting | Builder, commands/events, custom scheme and three capabilities in `src-tauri`; `build.rs` and native-app Cargo path still pull it in. | One runtime owner, platform adapters, command/event/scheme parity and target-aware dependency resolution; no product branch consumes old host or its dedicated capabilities. |
| R10-common-tauri-setup | Waiting | `src-tauri/tauri.conf.json` frontendDist/hooks, `.github/workflows/package.yml`, local-package and packaging verification scripts, Tauri CLI pin and production JS lock. | Local staging and resolved scripts/input graphs no longer run Tauri bundler or require old frontend; preserve package and installer contracts. |
| R11-windows-bundle | Waiting | Windows overlay, base NSIS/WebView2/hook settings, installation/portable workflows. Classification still names historical NSIS template. | Staging for both distributions, preserved install/upgrade/uninstall/helper hooks; no stale WebView2/Tauri template or classification dependencies. |
| R12-macos-bundle | Waiting | arm64 and x64 macOS overlays, Info.plist, localizations, DMG/installer workflow and packaging resources. | Comparable staging and bundle identity on both architectures; preserved helper/localizations and no old Tauri overlay. |
| R13-linux-bundle | Waiting | Linux overlay, base DEB/AppImage, WebKit/Polkit dependencies and postinst/prerm packaging hooks. | Both staging/manifest paths preserve shared files and install behavior, but no old WebKit/Tauri-only dependency or hook remains. |
| R14-android-bundle | Waiting | Android overlay, APK build script/workflow, generated Tauri Gradle settings/property consumers. | Local build configuration and staged manifests preserve application ID, API/ABI/JNI, permissions and update identity without Tauri-generated inputs. |
| R15-ios-bundle | Waiting | iOS overlay, XcodeGen project/generated pbxproj, formal `scripts/mobile-core/apple-rust.mjs` using `tauri/custom-protocol` staticlib, developer Xcode hook, `libapp.a`/`ffi::start_app`. | Formal and developer entry/link graphs switch; staging retains bundle ID, entitlements, PacketTunnel and QuickControls with no legacy staticlib/hook. |

## Current source/build-hook checkpoint: R02–R09

Evidence base: `c97d477d19a9610b7fcd1dd82153683ab52a489f`, tree
`5dc9bb7d50865aab902c0b873ed2dd66a38629a5`. All **8/8 reviewed groups
still have a production consumer; 0/8 can be closed on this evidence**.
This is a targeted source and build-hook readback, not a new full
inventory, resolved Cargo/Gradle/Xcode build, staged package inspection,
or parity receipt. The earlier headline and file counts describe the
historical snapshot above; they have not been recalculated.

| ID | Already split or reusable | Still active, and the minimum removal gate |
| --- | --- | --- |
| R02 | Desktop runtime admission/publication and shared config/status reads exist; the Slint launcher consumes them in a temporary profile. | `src-tauri/src/lib.rs:430` `create_main_window` is still the product cold-start and reopen/rebuild owner. Its desktop URL is the implicit `WindowConfig` default `index.html`; the document loads `ui/src/main.tsx` and is a Vite input. Switch the two actual desktop entry paths to the admitted product Slint host, preserving profile, window lifecycle and representative UI actions. Then remove the exclusive desktop input/assets; `capabilities/default.json` stays while the mobile `main` still needs it. |
| R03 | A shared Rust runtime/read boundary exists; Android and iOS have separate native probes, not a replacement product mobile root. | The same product `create_main_window` explicitly sets `WebviewUrl::App("mobile.html")` on both platforms. `ui/mobile.html` imports `MobileMain.tsx`, Vite includes it, and mobile About still references `ui/public/polaris-logo.svg`. Cut over the **two** actual mobile entries and verify navigation, geometry and actions (R07/R08); only then drop the shared Web input and exclusive About mirror. Keep the shared brand source and other native uses. |
| R04 | `crates/system-integration/src/tray_overlay.rs` owns the reveal/generation reducer and the production `src-tauri/src/tray/lifecycle.rs` imports it. | `tray/window.rs` still builds label `tray` for `tray.html` via `WebviewWindowBuilder`; Vite and `capabilities/tray.json` still serve it. Attach a native presenter to that same owner and existing actions. Prove reveal/reopen, focus/close and action delivery without any Web fallback; remove the exclusive HTML/JS/ACL together. Keep the OS tray, glyphs and app action/runtime adapters. |
| R05 | Update action/progress/session logic is typed and process-owned; the Slint popup experiment exercises its window contract. | `runtime/startup_tasks.rs:244` and `tray/commands.rs:246` still reach `update_popup_show`; `runtime/updater.rs` owns `PopupSession<TauriPopupTransport>` and `runtime/update_popup.rs` still constructs `update-popup.html`. Vite, the popup entry's CSS and `capabilities/update-popup.json` still belong to this path. Move **both** triggers and the existing session's show/update/close effects to one native window, preserving the original updater and progress/terminal behavior. Remove the Web presenter and its exclusive input/ACL only after both routes run without fallback. |
| R06 | User-open vs background refresh intent and close/generation binding are typed in `commands/misc/dashboard/{intent,window_binding}.rs`. | Settings' `SettingsNetwork.tsx` → `ui/src/ipc/api/system.ts`, confirmed handoff refresh in `runtime/proxy.rs:1214` and close dispatch in `lib.rs:1814` still converge on `commands/misc/dashboard.rs`, which constructs `WebviewUrl::External` at line 181. This is **not** a Vite HTML input. Replace the actual presenter and retest open/reuse/refresh/native-close with endpoint/privacy isolation preserved; keep the Core dashboard content, runtime management and connection/refresh semantics. |
| R07 | Lifecycle event sink, prepared readiness/follow and process runtime ownership are separated from part of the Android UI coupling; the NativeActivity probe is a different package (`org.polaris.slintfold`). | The product `gen/android/app/src/main/AndroidManifest.xml:75` still selects `MainActivity`, which extends `TauriActivity` and binds WebView hooks; the product plug-in still adapts Tauri Channel/backup/permission edges. `BoxService.kt` activates and closes `StatsBridge` independently of the renderer. Replace the formal product entry and the remaining WebView/JNI/UI adapters; check **resolved merged** Manifest, permissions, cold/foreground handoff and stats. Keep service, StatsBridge, boot/tile/widget, QuickConnect, backup/permissions, FileProvider and notifications until their non-Web owners are verified. |
| R08 | UIKit/Slint Duo host and Metal surface have separate probe entry/identity; not the formal app target. | Formal `gen/apple/Sources/polaris/main.mm` still calls `ffi::start_app()`. `crates/tauri-plugin-polaris-ios/ios/Sources/VpnPlugin.swift:108` is the WKWebView ingress; navigation, viewport, privacy and QuickConnect still use that host, with TurnCover installed by `ViewportObserver.swift:178`; formal and developer entry/link hooks remain in both `gen/apple/project.yml` and the generated project (including `libapp.a`). Switch the formal UIKit/Slint scene, preserve lifecycle/privacy/navigation metadata and verify both build entry graphs and the three target memberships. Retain PacketTunnel, QuickControls, App Group/entitlements/localization and the `VpnEvidence.swift` source consumed by both extensions. |
| R09 | Shared runtime admission, config/status projections and several platform effects no longer need a new owner per call; that does not make the existing library link Tauri-free. | `src-tauri/src/main.rs` runs the Tauri builder in `lib.rs` (plugins, app commands/events, custom scheme, generated context and window hooks); `src-tauri/build.rs` still invokes `tauri_build`, and its manifest declares non-optional Tauri. The Slint native-app manifest still reaches that package via `slint-desktop-host`; the flag is not a Tauri dependency exclusion. Once the remaining production presenters/adapters are replaced, remove host-only features and build hooks by checking the resolved per-target graph and staged manifests (R10–R15 remain separate). Keep the shared Rust runtime, OS integrations, Core/Helper, identity and installer contracts; do not delete the whole crate/directory. |

**Shortest independent removal candidate: R04.** Its real reveal reducer
already runs under the production tray path, and only one independent
Web entry and ACL need to go away after the presenter switch. The receipt
must cover the existing OS tray ingress and actions and show absence of
its HTML/chunks/ACL and any fallback in a staged desktop host. R05 is an
independent follow-on once startup **and** tray are on the same native
session. Neither should wait for the common R09 closeout, and neither
removal is authorized merely by an isolated Slint build.

## Retained or rehomed, not counted as retired

- Shared brand source, generated Android launcher assets, live Web About
  mirror (covered as a consumer of R03), application icons and native tray
  glyphs/inputs. Some default icon paths are implicit in code generation.
- Android application/VPN services, boot, tile, widget, QuickConnect,
  FileProvider, permission and notification roles. iOS PacketTunnel,
  QuickControls, App Group, entitlements and native localization.
  `VpnEvidence.swift` is consumed by both extension targets and is not
  disposable when its old plugin directory is split.
- Core/Helper, shared Dashboard content and data, third-party notices,
  application identity, installer upgrades/uninstall and OS housekeeping.
  Vendor or patch sources require actual resolved dependency evidence;
  never remove a whole path because its name contains Tauri.

## Closing a row

At the same candidate SHA retain: a local/headless receipt for the real
replacement, absence of old exclusive production consumers and staged
outputs, and results for the shared behavior that must remain. Check source,
resolved feature/entry configuration, bundling and installer manifests.
The heuristic inventory can locate work; no matches alone are not proof
of retirement. On the audited snapshot it covered 5,458 eligible files,
with 392 file/rule matches and zero unresolved findings; it did not check
dynamic loading, generated packages or behavioral parity.

Work only on the migration branch; its main-branch recovery copy remains.
After independently verified retirement for the whole denominator, notify
once. Build and validate the cleaned branch on physical devices afterwards.
