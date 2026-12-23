# Tauri authored-asset retirement ledger

App reference: `1964c385bdae9e1d159bddef2051531254289c12`.
Audited migration snapshot: `8c43ba2b775d00633cd221f91217d5e5351d0ba8`,
tree `8c5ea66e76532196644f3dcbeb875ef7c1e8fd62`.

**1/15 production consumer groups retired; 14 still active.** Count one
independently verifiable replacement/removal unit, not each file, search
match, test or platform build. Shared retained assets are not retired and
not in the denominator. If a newly found independent consumer warrants a
new row, add an ID and update the denominator explicitly.

## Latest migration-branch checkpoint

Audited commit `1bf6b094a190fa7df18795e96921e4b04a2f225c`
(tree `a2f2726a4e98bb447913f153da6735becb9ac19e`), including upstream
App dev `0255956e7`. The checked-in source scan inspected all 5,557
eligible text files, recorded 396 blocking file/rule pairs and no
unresolved reads, and correctly returned `legacy-consumers-remain`.
All five inventory tests passed. The group result remains **1/15**.

- The Web public directory has no tracked assets after `92a4a59`.
  The remaining in-source SVG and font retain actual stylesheet consumers.
  Shared brand, native icons, Core/Helper and system resources stay.
- Linux no longer compiles the old tray renderer's cold build or ready
  presentation path; scoped CLI assets, dedicated ACL and warm settings
  were removed or restricted to their actual hosts. macOS/Windows still
  consume the existing Web tray window. The shared native GTK menu remains.
- Formal Linux entry still has a real GTK event-loop dependency. Moving the
  appearance module and the shared Slint window binder did not switch
  who drives GTK or how it wakes while the window is hidden.
- Formal iOS still links the existing start wrapper, launch resources and
  archive in both build paths. Android still consumes generated Gradle
  settings and its current activity/URI reader. The mobile Web root,
  Dashboard and update window are not yet eligible for deletion.
- The releases, installed-package graph, and physical devices were not
  built or checked in this scan; scoped renderer or text-byte fixtures
  do not certify an installed framework cutover.

## Earlier migration-branch checkpoint

Audited source commit `e3fa6d4e883498ee6c0573d5ffc9b03175b666e3`,
tree `f52a25b8ce9b812ec4edc0fd135b2abbf0d97fb4`. The retirement
gate still rejects the overall cutover: all 5,552 eligible text files
were inspected, with 396 blocking file/rule pairs and no unresolved
reads. These are inventory leads, not 396 independent blockers. The
group result is unchanged at **1/15**.

- **R04 (partial):** `6b1bce8` and `079dfc1` omit the Linux Web tray
  entry and stop compiling or registering its cold-construction chain.
  The native GTK menu and existing main-window intents remain. The
  macOS/Windows Web tray and capability are still live. `3b73576`
  omits only the tray entry for matching official mobile CLI frontend
  hooks; the iOS direct archive path is not changed. The 21-case Vite
  config check used plugin substitutes; it is not an emitted bundle.
- **R05 (still active):** `345b3f0` dispatches two user close paths and
  the existing terminal timer directly to the one `UpdaterRuntime`
  receiving the exact publication. `0c3b569` restores the IPC argument
  gate without changing the serialized payload. The Wry transport and
  window still serve both formal routes. Native hide or close-request
  is not a physical destruction receipt; replacement must bind the
  exact platform window ID and session generation.
- **R02/R09 (still active):** `e3fa6d4` binds the matched exit
  coordinator to the one admitted runtime in the existing formal
  startup. It is handed out only after the exact runtime is registered.
  The package still starts the existing formal desktop host.
- **R07/R08 (still active):** `b24370d` moves actual Android app-picker
  queries into Kotlin without widening package visibility, keeping
  Tauri JSON at the existing adapter. `a10216e` shares UIKit reserved
  region reads between the formal Web viewport and the Metal probe
  with each consumer's coordinate contract; it does not mount Slint
  Home in the formal mobile app.
- **R10–R15 (still active):** no new installer was produced. Keep the
  pinned Tauri fallback icon and all shared application, extension,
  permission, Core, and Helper inputs that still have a consumer.

The checks above are code, configuration, and fixture checks. They do
not certify packaged output or physical-device behavior.

## Consumer groups

| ID | Status | Active owner or retirement evidence | Branch cleanup gate |
| --- | --- | --- | --- |
| R01-brand-source | Retired | `14beaa2` removes the duplicate logo source; Dashboard and Android launcher generation use byte-identical `assets/branding/polaris-logo.svg`. | Old path absent, no references; 20 render input specs and 23 asset hashes verified. 20 PNGs and two adaptive XMLs unchanged; background XML comment only. Pinned renderer not rerun. |
| R02-desktop-web-root | Waiting | `ui/index.html`, `ui/src/main.tsx`, Vite input; desktop window in `src-tauri/src/lib.rs`, implicit WindowConfig index URL and default capability. | Product Slint main window passes cold start, reopen and representative intents. Old default URL, Web entry and exclusive staged resources absent. |
| R03-mobile-web-root | Waiting | `ui/mobile.html`, `ui/src/mobile/MobileMain.tsx`, Vite input and shared Android/iOS mobile window. About consumes the shared R01 logo source; its former public mirror is already absent. | Both platforms use the replacement product entry; navigation, geometry and existing actions covered locally. Remove shared entry/exclusive assets only after both sides stop loading it. |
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
| R03 | A shared Rust runtime/read boundary exists; Android and iOS have separate native probes, not a replacement product mobile root. | The same product `create_main_window` explicitly sets `WebviewUrl::App("mobile.html")` on both platforms. `ui/mobile.html` imports `MobileMain.tsx`, Vite includes it, and mobile About imports `assets/branding/polaris-logo.svg?url&no-inline`. Its former public mirror has already been retired under R01. Cut over the **two** actual mobile entries and verify navigation, geometry and actions (R07/R08); only then drop the shared Web input and its exclusive assets. Keep the shared brand source and other native uses. |
| R04 | `crates/system-integration/src/tray_overlay.rs` owns the reveal/generation reducer and the production `src-tauri/src/tray/lifecycle.rs` imports it. | `tray/window.rs` still builds label `tray` for `tray.html` via `WebviewWindowBuilder`; Vite and `capabilities/tray.json` still serve it. Attach a native presenter to that same owner and existing actions. Prove reveal/reopen, focus/close and action delivery without any Web fallback; remove the exclusive HTML/JS/ACL together. Keep the OS tray, glyphs and app action/runtime adapters. |
| R05 | Update action/progress/session logic is typed and process-owned; the Slint popup experiment exercises its window contract. | `runtime/startup_tasks.rs` and `tray/commands.rs` still call the Rust presenter `runtime::update_popup::show_update_popup` directly. The separate unconsumed Tauri command `update_popup_show` is no longer registered; popup actions remain. Separately, `runtime/updater.rs` owns `PopupSession<TauriPopupTransport>` and `runtime/update_popup.rs` still constructs `update-popup.html`. Vite, the popup entry's CSS and `capabilities/update-popup.json` still belong to this path. Move **both** triggers and the existing session's show/update/close effects to one native window, preserving the original updater and progress/terminal behavior. Remove the Web presenter and its exclusive input/ACL only after both routes run without fallback. |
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

## Current packaging checkpoint: R10–R15

Evidence base: `bcd17c0ad7483da645b6f5e14e71b1f638d9fcc3`, tree
`0bb06181c35644c2f9e1d433af2e3aaa8d3594ae`. All **6/6 reviewed groups
still consume the Tauri packaging path; 0/6 newly retired**. Layer 1 below
is checked-in source, lock, and declared input evidence. Layer 2 is the
future same-candidate staged acceptance required to close a row; it was
not run. No inference from a source-only check to an actual installer,
APK, IPA, or installed host is intended.

| ID | Layer 1: current production packaging graph | Retain independent of Tauri | Layer 2: shortest real cutover and future staged receipt |
| --- | --- | --- | --- |
| R10 | Base `src-tauri/tauri.conf.json` still points at `../ui/dist` and invokes pnpm dev/build hooks. `.github/workflows/package.yml` runs frozen UI install and resolves platform configs before its Tauri producer; `scripts/local-package.mjs` separately selects the pinned CLI and calls `tauri build` for the local DEB, NSIS and arm64 app legs. `scripts/tauri-cli.version`, the Tauri entries in `Cargo.lock` and `ui/pnpm-lock.yaml`, and `scripts/verify-packaging.mjs`'s config/output rules witness different legs, not interchangeable locks. | Target and version selection, source/provenance, resource manifest and Core/Helper identity, updater naming, rules/dashboard data and notices where shipped, and separate local vs distribution custody. | Put those common inputs into the replacement producer/verifier, then switch **both** workflow and local commands and all resolved target graphs (R11–R15). On a staged candidate the new producers must have no Tauri CLI/bundler, Web-build hook or `ui/dist` input/output dependency. Remove only the now-unconsumed pins/lock edges and checks; keep shared test and delivery contracts. |
| R11 | `tauri.windows.conf.json` adds the Windows resources; the base config selects NSIS, the WebView2 download bootstrapper, and `nsis-hooks.nsh`. `package.yml` runs the first-Cargo Windows leg; `scripts/windows-package-integrity.mjs` verifies the frozen target inputs, generated NSIS resource map and **both** actual installer/portable payloads. Local `cargo-xwin` still delegates installer production to Tauri. | Application/install identity, registered install/autostart/upgrade and guarded Helper/cleaner/uninstall semantics, static CRT closure and localized UI; the portable layout/`portable.marker` and updater's separate installer/ZIP selection. NSIS itself need not be removed if the replacement still uses it. | Replace the Tauri-generated installer producer and hook binding while preserving both carriers' first-App/resource custody. Stage actual installer and portable ZIP against member/hash checks, prove clean install/upgrade/uninstall and Helper cleanup, and show no bootstrapper, old generated Tauri template/plugins, or Tauri runtime dependencies in the replaced outputs. |
| R12 | `package.yml` selects `tauri.macos-arm64.conf.json` or `tauri.macos-x64.conf.json` with the matching Rust triple and platform resource set. It still produces the app/DMG through Tauri, then embeds the first-open guide, seals the application and reopens the final image for nested-code verification. Local `mac-arm64` builds an app only; it is not an Intel or DMG receipt. | Bundle ID, executable/version, minimum OS and `Info.macos.plist` semantics; icon and five InfoPlist localizations, the architecture-specific Core/Helper identities, launch/upgrade behavior, guide and final signing/seal checks. | Replace the upstream `.app` producer and resource mapping first; reuse the downstream DMG/guide and nested-code verification where the input contract matches. Stage/open **both** arm64 and x64 DMGs, verify the real app/architecture, identity, launch, localized files and sealed nested bytes; no old overlay/hook or Web assets should appear in the replacement path. |
| R13 | `tauri.linux.conf.json` adds Linux Core/Helper resources; base config carries **both** DEB and AppImage, WebKit-related dependencies, DEB postinst/prerm, the Polkit policy, and AppImage AppStream metadata. `package.yml` still produces both via Tauri and calls `postprocess-appimage.mjs` with the cached Tauri linuxdeploy plugin; `verify-packaging.mjs` distinguishes the DEB data tree and actual AppDir from the intermediate tree. Local packaging covers DEB, not AppImage. | DEB identity/desktop integration, Core registration with the existing Helper (`polaris-postinst`), headless session-exit/removal (`polaris-prerm`), Polkit privacy policy, AppStream metadata, platform app/Core/Helper and resource layout. Keep GTK/AppIndicator/other native libraries if the new runtime still resolves them. | Produce the native DEB data/control graph and AppDir explicitly, preserving hooks' installed path contracts or changing producer and consumers together. Stage **both** carriers, verify installed runtime resources and ELF dependencies, launch and rollback/removal semantics. Remove WebKit/JavaScriptCore-only linkage and the Tauri linuxdeploy dependency only after the staged dependency scan and hook/metadata readback confirm the replacement. |
| R14 | `android.yml` uses `build-android-apk.mjs` for split arm64 and the combined arm64/armv7 leg. It pins the Rust NDK (30.0.16248370) and the mobile component source/receipt inputs, merges `tauri.android.conf.json` and calls the pinned `tauri android build`. Product Gradle still applies generated `tauri.settings.gradle`/`tauri.build.gradle.kts`, reads `tauri.properties` for version fields, and the Rust Gradle plug-in consumes the JNI library. The Android verifier checks packaged binary manifest/ABI/resource evidence; a source manifest alone is insufficient. | Verified product application ID `com.polarisarch.polaris` (Gradle and `verify-apk.mjs`), distinct from namespace/overlay identifier `com.polaris2.app`; package version, release signature and debug suffix, API 26/37, ABI/NDK/native-input contracts, VPN/boot/tile/widget/FileProvider, permissions and user data. | After R07, make the product NativeActivity and Rust JNI/version/resource inputs explicit in the formal Gradle/CI sources rather than generated Tauri inputs. Stage split/combined outputs against the merged binary manifest, version/signing, actual JNI/ELF members, complete permissions/system contracts and update/upgrade identity. Remove generated scripts/properties/support inputs only when no build leg consumes them. |
| R15 | Formal Mac `scripts/mobile-core/build-apple-app.mjs` freezes component/link inputs, invokes `apple-rust.mjs`, then archives the product project. The Rust leg uses `Cargo.lock`, iOS overlay and `--locked --features tauri/custom-protocol`, stages `libapp.a`, and checks `_start_app`. `gen/apple/project.yml` and tracked `polaris.xcodeproj/project.pbxproj` link that archive; the **developer** branch still calls `tauri ios xcode-script`. The formal script's App/extension link-carrier result is not standalone signed-distribution acceptance. | App identity/version, entitlements, App Group, localized files and installed data; PacketTunnel/QuickControls memberships, separately pinned Libbox/native link receipts and the native tailnet dylib/link map. Keep the shared `VpnEvidence.swift` consumer in both extensions. | After R08, change the actual App scene/link inputs together in the formal and developer paths and regenerate the tracked project. Stage and inspect the real App+extensions archive/IPA and link receipts for intended destinations, IDs, entitlements/signing and native assets; show there is no legacy App-start symbol/archive or Tauri Web/hook input. Preserve extension product/sharing and independent Core receipts. |

**Historical Windows placeholder removed:** `src-tauri/nsis-installer.nsi`
was an all-comment note, not an installer template. The base config has
`nsis.template: null`, the Windows overlay has no template override,
and the formal verifier reads the generated `nsis/x64/installer.nsi`.
The only other tracked name was a changed-path literal in
`scripts/classify-ci-impact.mjs`; it does not load the file and stays in
place for historical diffs. The actual `nsis-hooks.nsh`, localization,
WebView2 and install/update/uninstall policy are unchanged. The previous
note can be read at `c6e034b`; the active hook and configuration remain
authoritative. This is an asset cleanup within R11, not retirement of R11.

## Retained or rehomed, not counted as retired

- Shared brand source, now also imported by the live Web About screen,
  generated Android launcher assets, application icons and native tray
  glyphs/inputs. The byte-identical public About mirror was removed once
  the real importer used the canonical SVG; the Web screen remains an
  R03 consumer. Some default icon paths are implicit in code generation.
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
