# Slint + Skia: adversarial architecture review

Production source anchored at Polaris dev `1964c385bdae9e1d159bddef2051531254289c12`.
Candidate defects below were observed on the isolated migration before baselining
to that commit; no candidate build or mock proves production equivalence.

**Decision:** continue Slint + Rust + Skia as the lead candidate. Do not approve
five-host cutover until the ownership, recovery and native interface gaps below
have evidence. Preserve behavior, not historical host classes.

## Issues that change the implementation

1. **Host-neutral AppRuntime is more than a constructor.** In dev
   `src-tauri/src/lib.rs:1086–1210`, boot/recovery registers real Core paths,
   cleans old system proxy takeover, drains WARP state, seeds resources and
   owns background schedulers outside `AppRuntime::new`. The candidate's
   fresh-profile constructor and process-local lock are valid probes, not
   migration of those responsibilities or cross-process arbitration. Move
   orchestration into explicit boot/recovery services with typed platform
   capabilities and no dependency on windows. Use a profile-scoped cross-process
   writer gate and verified activation handoff; the Windows production race
   is concrete in `lib.rs:879–908,1759–1766`. Don't open the old profile in
   a second runtime merely because Slint has one UI object.
2. **Saved intent, effective config and published receipt are different facts.**
   `runtime/config.rs:2070–2126` enforces compare-and-set, and
   `runtime/proxy/runtime_config.rs:7754–7770,7857–7878` has outcomes not
   expressible as a Boolean. The current measurement path
   `runtime/proxy/prerequisite.rs:833–850,2206–2229` and decoded runtime
   publication `runtime/proxy/runtime_config/api_handoff.rs:760–815`
   allow metadata-only refresh under the original effective graph but reject
   changed bindings. Don't implement this policy again in a ViewModel. Use
   typed intent and revisioned receipts. Source identity should be opaque to
   the shared view (desktop PID is not mobile VPN identity), and keep
   stopping/cleanup-unknown distinct from stopped. Use latest-value conflation
   for telemetry; use reliably observable transaction outcomes for writes.
   The desktop candidate still polls and lacks a real window recreation path;
   deduplication alone does not prove one live subscription or zero UI wakeups.
3. **Android: move admission out of the plugin, not out of the owner.**
   `BoxService.kt:124–217,244–251,438,519–551` depends on `VpnBridge`
   in `PolarisVpnPlugin.kt:1593`; split admission/state/receipt from Tauri
   while keeping the sole Service/TUN owner. The NoDisplay widget path
   `QuickWidget.kt:147–160` can actually apply a route; confirm it works
   when NativeActivity never opened. Separate Open UI, request foreground
   permission, and execute an authorized action into explicit routes. Add
   JNI visibility/IME continuity and ABI/R8 proof without assuming Java or
   geometry tests prove Android packaging. Production API is already 26.
4. **iOS: one UIKit scene/window owner and a separate VPN owner.**
   A Slint Winit SceneDelegate owns its Slint window, not a draggable UIKit
   child surface. For native UIKit chrome use the UIKit-hosted Slint/Metal
   surface candidate and explicitly implement real reserved regions, stable
   focus/IME/VoiceOver, generation invalidation on zero-size/scene changes,
   and a presented-frame receipt. The candidate currently passes empty
   reserved regions (`ios/App/ProbeApp.swift`, `UIKitDuoHost.swift`),
   and its frame bridge must not report success on a dropped draw.
   Dev `crates/tauri-plugin-polaris-ios/src/native.rs:12,90,1423`
   still carries NE operations through an embedded Tauri PluginHandle;
   extract a typed Swift/Rust service transport before retiring it.
   `PacketTunnelProvider.swift:395–435` and the production App Group
   are not replacements for the presentation host. Test same-provider
   session through UI close/reopen and compatible app upgrade.

## Criteria that need evidence rather than a redesign verdict

- Same controlled workloads, GPU/backend, refresh rate and actual package
  identity for performance claims. Track UI, Core, helper, VPN/extension
  and GPU separately; headless PNGs don't quantify production footprint.
- Platform-native DPI, tray, signing/install/update, fold, Duo, IME and
  accessibility remain separate from headless implementation progress.
- Deterministic Rust/state, Slint interaction, runtime MCP and isolated
  real Core are different layers. The first three may all pass without
  proving a real production session.

## First falsifiable vertical slice

Connect one real typed read/write feature, not all screens at once. Use a
metadata-only refresh and then a changed effective detour under the same
visible node ID; accept the first measurement, reject attribution for the
second, and keep saved/applied/outcome separate. Then inject a delayed
response, reopen the UI and launch a second entry while the first is live.
Require the original runtime/session, one subscription/writer, observable
result recovery, no repeated commit and no unintended reauthorization.
Run portable tests headless; only call this end-to-end when the real host
and its own Core/extension produce the receipts.
