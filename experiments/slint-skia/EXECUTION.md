# Parallel implementation queue

Production source: Polaris dev `1964c385bdae9e1d159bddef2051531254289c12`.
All work is local on `work/slint-skia-migration`. UI is the only active migration.
Each lane owns its files; shared changes and proof are integrated here. A
synthetic contract, compile check and actual target runtime are separate evidence.

| Lane | First implementation | First useful receipt | Integration handoff |
| --- | --- | --- | --- |
| Rust runtime observations | Type desktop status and measured rate data at the existing AppRuntime and Status-relay seam, then consume it in the Home adapter without any JSON IPC parsing. | Exact observation module tests; app projection + Slint interaction; workspace real cold test is separate. | Define a host-neutral service boundary before enabling write intents. Preserve saved/actual/published receipts and move boot/recovery separately. |
| Desktop owner admission | Profile-scoped startup contention without calling a Core, opening a connection or working with a real profile. | Linux two-process race, pre-ready contender rejection, ordinary exit and strong-kill lease recovery. | A lease only grants the right to begin recovery. Production profile custody and Windows/macOS handoff require separate adapters and evidence. |
| Android system layer | Move route classification and one-shot consent/owner receipt decisions into a pure Kotlin contract. | Headless table and lifecycle tests; production Service/manifest not moved yet. | Retain the sole VPN owner; adapt unbound widget/tile/boot/notification entries and own JNI lifecycle independently of Slint. |
| iOS surface epoch | Invalidate zero-sized or detached geometry; reject stale bridge events; separate submitted frame from system display. | Pure viewport epoch tests; native transport and Swift/Metal build separately. | Bind real reserved regions and native affordances in the single UIKit owner; preserve PacketTunnel. |
| Nodes and measurements | Establish first read-only list projection and trace saved versus actual and measurable eligibility. | Stable ID/phase and no false success; live data not implied by fixture. | Use source-proven target/epoch receipt so the UI never reimplements authorization or starts an independent measurement owner. |
| Retirement inventory | Machine-readable legacy consumer review without deleting shared behavior. | Read-only baseline scan plus missing/remaining reference tests. | Require product capability and artifact/link inventory before marking any Tauri surface retired. |

Early admission and renderer checks do not permit platform installation or changing
an existing network. For the first real integration, use same verified Core owner,
metadata-only refresh vs effective egress change, then close/reopen with delayed
receipts. These are acceptance goals, not existing results.
