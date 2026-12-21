# Polaris Slint + Skia migration ledger

Baseline: Polaris dev 1964c385bdae9e1d159bddef2051531254289c12.
Scope: independent work/slint-skia-migration. Flutter is paused. No changes to the published app, installed profiles, or platform support outside this branch.

| Slice | Implemented evidence | Still required |
| --- | --- | --- |
| Desktop admission | Isolated Linux cross-process proof 5/5, including simultaneous contenders, pre-ready denial, release, and strong-kill recovery of the lease. | Production old/new launcher arbitration and actual cleanup, plus Windows and macOS adapters not tested. |
| Nodes | Read-only projection and independent Slint fixture 7/7; actual-vs-saved selection and interrupted measurements remain distinct. | Real Core/service data, user mutations, panel interactions and live measurements are not wired. |
| Shared data ownership | Pure Rust application projection and ViewModel; desktop reads typed status/rate observations and publishes one Slint snapshot per change. Projection 5/5 and exact typed Rust adapter 4/4, including unchanged revision suppression, unknown vs zero and stale frames. | Compile/run the real desktop host against AppRuntime; extend the same contract to other surfaces and native hosts. See [architecture](ARCHITECTURE.md). |
| Shared visual assets and responsive details | Native tokens, card, chart and motion cue are independent of the old widget tree. Home fixture 50/50 repeatable; previous 30/30 byte-identical and 20 new 390px portrait/923px short landscape combinations. Slint interaction 7/7 including reachability and reduced-motion/state. | True paired App/P140 screenshots and native geometry, motion, accessibility still separate. |
| Desktop home and appearance | Shared source tokens and five locales, isolated Slint shell, locale/theme hydration candidate. Headless 30/30 (5 locales × 2 skins × 3 widths), each repeated byte-identically in the same renderer. Standalone Linux Slint+Skia cargo check passed; virtual display could not open sandbox-local X sockets. | Compare against frozen P140 with equal content and rendering conditions; verify keyboard, native window, DPI and required desktop interactions. |
| Desktop component interactions | Slint no-display tests 4/4: pending visibility, Apply via pointer and Return, Reset via accessibility action, Persian narrow layout, and runtime caption provenance. Synthetic pointer exposed and confirmed the FocusScope hit-target fix. | Actual config mutations, native IME and screen reader, plus real Core transition remain separate. |
| Desktop exit caption | Uses the current, running Core receipt and resolves only a display name or existing five-language direct/blocked labels. Unknown, stopped and busy states do not advertise a saved choice. Fixture captions excluded from live mode; existing fixture frames remain byte-identical 30/30. | Headless component case passes. Verify the runtime assertion and real Core exit changes in the separate runtime batch. |
| Native runtime reads | Workspace-locked `slint_cold_wiring` integration test and `native-app --headless-check` share the same assertions and drive the real AppRuntime without Winit: config, cold status, exclusive stats, detach/reopen. Actual AppRuntime cold fixture passed 4/4 with no display or Core launch after staging verified local dependencies. The GUI adapter and live Core remain separate. Shared config and status paths preserve current renderer contract; source gates 11/11, IPC 212/193, bounded delivery tests 3/3 and native receipt projection tests 4/4 (including late frame and active transition). Native Slint application has read/status/attach code for an isolated AppRuntime. | Native runtime target compile and execute. Read real measured traffic on the same Core when closing and reattaching. Verify maximum upstream subscriber count, identical PID/start time/generation and stale-view isolation. |
| Core loopback | Exact Linux dev Core and sidecar SHA verified, accepted the temporary loopback config; Rust gRPC consumer built. | Cloud sandbox denied Linux Netlink socket at startup even on the loopback-only config. No live-Core traffic or using a real user's Core; use an authorized environment when available. |
| Android | API 26; isolated geometry, wake ownership and palette tests 11/11, Slint syntax pass, observer Java compile-only with AndroidX 1.5.1 and SDK 36 stubs. Independent Kotlin command and consent contract 19/19 on JVM. | SDK 37/NDK r30 native build, JNI, actual fold/hinge/IME/lock and TalkBack. No current VPN service changes. |
| Apple | UIKit tab/sheet in a single scene candidate; viewport epoch invalidation and frame-submission source, Rust epoch tests 3/3 and C header syntax pass. | Native Xcode build, true content on a Duo screen, real reserved geometry, IME/VoiceOver. No PacketTunnel changes. |
| Tauri retirement | None. Read-only [retirement inventory](retirement-gate/README.md) records checked-in references and fails closed; old consumers still present. | For each retired surface, list existing consumers, parity receipt, removed code/assets/bridge/permissions/package refs, and a source+artifact parity check. |

Headless is the default software acceptance path. Release CI and physical devices do not gate independent migration; batch native window/tray, platform insets/fold/Duo, IME, accessibility, production VPN and install cases separately. Local UI work is not gated on CI. Run asset drift, Slint checks and the fixture matrix continuously; group CI platform builds/release checks rather than running each visual edit. Headless A/A is reproducibility only, not a comparison against P140.

Retire old assets per migrated surface on the migration branch as soon as the
replacement passes the headless build and applicable regression checks and
the source, generated resource, bundler and installer consumers of the old
files have been cleared. List and justify any assets that still have an
active consumer. Recheck after the removal, leave the old main-branch copy
untouched for recovery, and then build and validate the cleaned candidate on
physical devices. Device acceptance gates a release, not this branch cleanup.
An isolated demonstration, a second copy or a reference audit is not itself
retirement.


## dev baseline carry-forward

Rebased the isolated migration onto dev `1964c385b`. Range comparison matched
12/12 existing migration patches. The inherited changes below are not an
assertion that Slint already implements their UI or platform acceptance.

| dev change | Preserve or deliberately reimplement |
| --- | --- |
| `f17796f5` diagnostics test | Inherit the regression test. A diagnostics surface must display observed takeover mode and saved takeover mode separately. |
| `10f08b79` measurement | Inherit today's runtime admission and iOS provider compatibility. The future Nodes/speed-test surface preserves eligible metadata-only refresh, rejects a changed effective route, & attributes results to the same runtime and intent. Do not read a saved generation as the running target. |
| `a809c7fa` Windows Strict DNS | Inherit the bug fix and five source locales. When migrating Settings/TUN, show DNS restriction only under the actual Windows strict-routing predicate. The current Home-generated token subset has no drift. |
| `e0b805d2`, `367ca056` Android minimum | Match the production API 26 / target 37 / NDK r30 contract. APK + native artifact admission must prove the ABI floor and planned ABI/TV coverage; do not use the isolated arm64 smoke as the distribution inventory. Carry forward the service lifecycle and notification behavior, not Tauri bindings. |
| `1964c385` Mesh denied-port test | Inherit the corrected test. No new application UI feature; preserve Mesh port-authorization semantics unchanged when wiring the UI. |

See [adversarial review](ADVERSARIAL-REVIEW.md). No branch push, CI dispatch,
device changes, Flutter resumption or production Tauri retirement in this batch.

### About / Slint attribution

Carry the existing About acknowledgments and add the shared
`design-system/slint-attribution.slint` section when native About is wired on
desktop/mobile. Place the upstream `AboutSlint` widget as a secondary element,
not a banner, in the About screen accessible from the app's top-level menu.
Keep its artwork, version and link intact; verify visibility, the link and
light/dark rendering before distributing a Slint-enabled release. Review the
selected distribution license and third-party notices separately. Under
the [Slint royalty-free license](https://www.slint.dev/legal/royalty-free/),
an arbitrary text credit should not be treated as equivalent to the official
About widget. This is a migration/packaging checkpoint, not a change to the
unchanged Web About or a claim about an existing release's license choice.
