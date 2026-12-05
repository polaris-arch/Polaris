# Formal mobile source and binding input

Input declarations never issue artifact acceptance: `artifactPins` and
`producerReceipt` stay null, and `AppAccepted`, `devicePassed` and
`publicationEligible` stay false even after a build. Real evidence belongs in
the separate original component, consumption and carrier receipts. No formal
public mobile download URL is invented. Raw kernel All libraries do not replace
App-built component receipts.

Mobile source admission is independent of desktop public asset availability.

The formal tools use Go **1.27.4**, with source minimum Go **1.27.0**, and
gomobile/gobind **v0.1.13** on both platforms. This remains the original
`polaris-mobile-fork-input-v1` input schema. Consumption requires its own
`polaris-mobile-component-v1` receipt, exact sourceContract/nativeInputs,
generated API and ABI checks, and the `polaris-mobile-<input digest>` BuildID.
A different source input changes that digest and DirectoryRetirementSourceIdentity;
old component/cache receipts cannot be reused under the new identity.

The source input uses zero App overlay and no historical patch replay.
Verification checks the actual annotated tag object, peel, commit, tree,
go.mod/go.sum, source-owned tag declaration and clean compiler-input inventory.
The existing App producer binds DirectoryRetirementSourceIdentity to the exact
selected sourceCommit; a CLI BuildID or source receipt cannot supply that identity.

Formal binding plans are explicit:

- Android: one API24 AAR, `arm64-v8a, armeabi-v7a, x86, x86_64`, 16KiB PT_LOAD
  requirement, Java17 and pinned stable r30 NDK. The producer uses a private SDK
  view containing only that NDK; ambient installed NDK28 cannot win a fallback
  lookup. It does not invoke the helper that also builds API21/no-Naive legacy.
- Apple: exactly `ios/arm64, iossimulator/arm64`, one static XCFramework
  with exactly two libraries: iOS device (no variant) and iOS simulator
  (`simulator` variant), each containing only arm64. The observation slice keys
  are `ios-arm64` and `ios-arm64-simulator`; each `LibraryIdentifier` must be a
  safe basename, without requiring those exact directory names. The finite App
  slots are `device-arm64` and `sim-arm64`.
  Library deployment minimum15 and App minimum17 remain distinct. Intel
  simulator, macOS and tvOS are outside the formal target set. Xcode **27.1**,
  build **27A9275**, and both iOS/Simulator SDKs **27.1** are mandatory; actual
  selected compiler/SDK identities are checked without version fallback.
- Tags are copied from the actual source-owned libbox declaration, including
  gvisor, Naive, Tailscale and Apple-only DHCP/low-memory flags. The Go module
  remains `github.com/sagernet/sing-box`; the pinned source repository is
  `polaris-arch/sing-box-polaris`. Published core
  assets use `sing-box-polaris-*`; formal mobile output remains Libbox.
- Version is passed through fixed ldflags. `ReadTag`/`git describe`, an upstream
  cache tag, or a reused CLI BuildID cannot provide formal mobile identity.

The formal Android NDK is stable r30, with both `ndkRevision` and
`ndkSourceRevision` exactly `30.0.16248370`. The explicit
`ndk-r30-linux.json` profile binds the official Linux archive size, SHA1/SHA256,
root and exact 107-byte source.properties hash. Admission also checks the full
`Pkg.Revision`, `Pkg.BaseRevision` and `Pkg.ReleaseName`, rejecting duplicate
keys and mixed preview/stable declarations. This profile and the installer enter
the producer source inventory, tool/cache fingerprints and receipt identity.
Older receipts/cache entries cannot be relabeled as this input.

Both formal hosted SDK paths check the already-accepted standard Android SDK
license read-only before SDK installation, with stdin closed for package installs.
The NDK installer repeats that check before any download or extraction. Missing
acceptance stops the build; no license is accepted or written automatically.
The explicitly selected installer uses a separate private versioned stable slot
and refuses retained slots without deleting them.
The hosted entry retains source.properties and its pinned observation even if a
later producer step fails. Rust uses the same r30 release (30.0.16248370), pinned separately in
`scripts/android-rust-ndk.version`.

`node scripts/mobile-core/fork-input.mjs android` (or `apple`) verifies
the supplied source checkout and prints a bind plan. It takes `--source`,
`--gomobile`, `--output`, and (for Android) `--bootclasspath`. It never executes a build,
copies an SDK into an App, installs tools, creates a tag or publishes assets.
Plan fingerprints bind source and target declarations; actual tool identities
must be added by the producer before compiling. `prepare-ndk-linux.mjs` prepares
the scoped SDK view only under a fixed private work slot held by the caller's
exclusive producer lease. The pure source suites exercise admission without running a native producer;
those tests are distinct from actual component and App acceptance.

The formal producer entry is `node scripts/mobile-core/producer.mjs android`
or `apple`, with required `--source`, `--go`, `--gomobile`, `--gobind`, `--work`
and `--cache`. Android also requires `--sdk --ndk --jdk`; Apple requires
`--developer`. Use Node 26 and the repository-pinned Rust toolchain, which builds
the Unix file-descriptor helper for the shared reservation. The entry verifies
the supplied source and uses one fixed `work/build-view`
shared-object Git clone at that exact commit. The generator writes/deletes its
own `source/build/<arch>` paths there; the supplied checkout stays untouched.
This build view shares the work/cache filesystem budget and inherited lease,
so separate producers cannot mutate one another's generator paths. It uses
scoped Go/module/GOPATH caches and directly binds `staging/Libbox.xcframework`
on Apple, preserving the generator's actual `Libbox` framework/module name.
Android selects the verified Java17 `java` and `javac` paths and records both
binary hashes/versions, regardless of an ambient Java21 PATH. The
pinned generator's marker directory is created inside that GOPATH: `gomobile
init` is never invoked because v0.1.13 would install gobind@latest.

`component-admission.mjs` verifies fresh and cached components against four Android ABIs,
API24 ident notes, 16KiB PT_LOAD, actual dynamic runtime/JNI exports, generated
Java API, original Go BuildInfo/module/replacement/BuildID; Apple has exactly
two arm64 platform slices, bounded ar/Mach-O parsing, safe framework
internal links, generated Objective-C API and real deployment/platform facts.
`-x -work` preserves actual compiler objects and logs. The same admission code records
those byte identities plus original external static archives, and maps every
non-Go Apple archive member to actual compiler/runtime origins with multiplicity.
Cache hits reread original native inputs, original log and the complete output.
A changed producer commit can reuse identical producer code/tools while keeping
the original component receipt's candidate and BuildID unchanged.
Apple cache identity includes the exact arm64-only target set in the source/tool
fingerprints and cache namespace. A historical three-target cache is not a
fallback or migration source for this contract. Its receipt and native-input
bytes remain original; formal consumption requires the exact current two-target
inventory, including rejection of an extra Intel simulator entry or member.
Device arm64 and simulator arm64 are separate platform identities even though
the CPU is the same.

Rust download and compiled-dependency keys are independent. Download identity
retains exact Cargo format/tool bytes and lock/manifests/source configuration.
Compiled identity excludes the Android-only NDK installer and SDK view, including
the historical implementation. It retains the shared producer and
`source-admission.mjs`, unknown producer files, the Apple workflow, tools, SDK,
configuration and flags. The full provenance records all producer files. The
cache excludes final App outputs.
New key versions initially miss. These cache changes do not measure or promise
a speedup for a genuinely cold build or the final App crate.

Before that input is frozen, exact remote module versions already covered by
the source `go.sum` are admitted into the same module cache if their directories
are missing. The pinned Go toolchain's `go list -m -json` reports those directories according to
cache availability; a cold graph must not be frozen and then change merely
because the original bind populated the cache. Download admission uses one
fixed `module-cache-admission/admission.mod` plus `.sum` copy (each at most 1MiB,
at most 1024 exact arguments), never the frozen checkout's module files.
Returned module/version/h1 inventories and unchanged source bytes are checked,
then the full graph and `go mod verify` are read again. No graph identity or
location is discarded. This uses the existing lease, 20GiB cache and reserve;
retained admission inputs refuse instead of being overwritten or deleted.
Only the added download invocation uses a separate bounded collector: 1MiB
stdout, 4KiB discarded stderr (one overflow sentinel each), 8KiB lines,
32768 lines, 4KiB JSON strings, depth8/65536 structural tokens and at most the
requested 1024 objects. Duplicate keys, nonfinite constants, Error objects,
unknown fields or wrong record types refuse with fixed safe reasons. Collection
keeps the original 3600-second limit plus at most two seconds of owned-group
cleanup; a remaining group retains ledger ownership and rejects. No
`original-module-cache-admission.log` is created. The failure/success artifact
gets only `module-cache-admission-observation.json` counters/limits/reason and
cleanup status, never original JSON, stderr, URLs or error bodies. Its `complete`
means pipe/JSON collection only; full checksum/input predicates still follow.
Whole-process RSS is unmeasured. Other established producer/tool calls retain
their original behavior and evidence scope.
An actual unequal cached binding still refuses original generator output reuse.
Its derived `cache-binding-observation.json` records only fixed changed-field
labels, row/directory/sum counts and already validated fingerprints, never input
values or module URLs; the hosted failure evidence retains it. The old failed
attempt did not record its current binding, so its exact differing fields remain
unknown. Cache admission addresses the confirmed availability-dependent graph
mechanism; the next exact-SHA run must establish the actual reuse outcome.

`transaction.mjs` stages output/receipt/log together and journals exact fixed
paths and byte/tree pins. Failure or interrupted commit restores the original
pair and keeps rejected bytes and the original journal in bounded recovery
slots. Identical Android input materialization is a verified cache hit. Occupied
prior/rejected slots block replacement pending owner/reference review; nothing
recursively deletes an unknown or unique input to make a build proceed.

All local entries use the shared native runner's atomic same-filesystem admission ledger and
child-inherited flock reservation, plus fixed work/cache locks. The common
ledger defaults to `~/.cache/polaris-build-budget`; an external volume needs one
explicit `POLARIS_BUILD_BUDGET_ROOT` shared by its concurrent callers. Each
mobile build reserves 16GiB of additional peak growth plus 1GiB system margin;
this conservative ledger subtracts all live reservations, including child-held
reservations after parent loss. Hosted jobs have private filesystems. One cache
slot per platform has a 20GiB limit. Success/failure/cancellation all record
actual inode-deduplicated slot bytes and filesystem free bytes. Original
component/native-input/log/recovery evidence remains retained for the first
unified review; cleanup is not asserted by a successful build. Existing unrelated
build allocators must join the same physical-filesystem reservation protocol
before concurrent local heavy validation; this entry cannot account for an
unregistered external builder.

Android's workflow uses `android-ci.mjs` to prepare pinned tools and source
in empty work and cache slots. Both legs call the shared producer and
consumer to build and materialize the input; hosted CI keeps no component cache,
so it never takes the producer's retained-output revalidation path. The unsigned and signed APK legs verify final
APK ABI/runtime bytes, R8 evidence and the same original AAR/receipt; signed
publication still goes through existing certificate/tag/draft gates. The formal
SDK has four ABIs; published App scope remains the existing two ARM ABIs. SDK,
original receipts/logs and final source-consumption receipts are retained as
Actions evidence, not new public SDK publication.

Apple's Mac entry is `node scripts/mobile-core/build-apple-app.mjs` with the same source/tool/slot arguments.
It builds/revalidates the static SDK, freezes an App-specific link context, runs
the pure measurement-state Swift controls, and compiles/archives App and
PacketTunnel. `--simulator` selects the arm64 simulator link probe
(`--simulator-arch arm64` only); omit it for the unsigned device compile/link
probe, or supply an explicit `--signing-team` for that team's signing observation. Xcode's extension
pre-link hook verifies the exact link-context SHA and original static input.
`mobile-consumption.mjs` checks final Go carrier/module/BuildID, the actual original or
byte-equal DerivedData static archive and generated headers, linker-map member
origins, bundle/App Group/device-family/platform/minimum-OS facts, and absence of
installed static SDK payloads. It does not assert signing permission/trust,
installation, device lifecycle or App acceptance. No Apple CI is dispatched by
these source entries.
The source-owned `.github/workflows/apple.yml` calls `ci-apple.mjs`
prepare/build/evidence from the existing Release Risk graph. Selection reads
actual changed paths through `apple-ci-impact.mjs`; the aggregate refuses a
selected failed/cancelled/skipped Apple leg. The hosted `xcode-27` runner must
actually provide Xcode27.1 build27A9275 and both SDK27.1, explicitly selected via
`/Applications/Xcode_27.1.app` (the installed 27.1 release candidate); admission
fails without fallback on any other build or SDK. This SDK
declares the viewport's iOS27.1 APIs; their runtime availability guards and the
iOS17.0 App deployment target remain. Its one fixed `~/Code/polaris-mobile-apple-ci`
root has one component slot, one cache (20GiB maximum including a shared Rust
target). The default App scope is device-arm64; `include_simulator: true`
(or Release Risk manual `apple_include_simulator: true`) additionally selects
sim-arm64, sequentially under the
existing 16GiB peak/1GiB margin reservation and cache lease. No signing secrets,
simulator boot, device deployment or mobile publication are part of that graph.
The hosted preview advertises 14GiB storage; actual free space must still pass
the unchanged 16GiB peak plus 1GiB margin admission. A smaller/unavailable runner
is an environment failure, never grounds to weaken the reservation or skip a
selected leg. The eventual unified run must establish actual runner resources.

The shared component and all requested carriers run in the same admitted hosted job.
The public Libbox component still contains both device and simulator ARM64
slices. Component two-slice validation does not claim simulator App validation.
Default success proves only the unsigned device-arm64 App + PacketTunnel
compile/link checks; it requires no connected device and proves neither signing
trust nor execution on an iPhone. Simulator App compilation is manual opt-in.
The official selected RC rollout must finish before dispatch; early admission
does not pin a rolling hosted image. The local-import adapter reuses the frozen
component and the existing complete original-source/compiler/SDK byte verifier,
without extracting over files or manufacturing a new receipt. Each carrier has
its own work/derived-data and target triple; execution is initially sequential
because the checkout's arm64 Externals staging is shared. This reduces cross-host
drift, not a claim of faster wall time.

Each slot exports create-new summary files under summaries/<slot>. Its original
linked Rust archive is copied and checked before another arm64 platform can
replace staging; success and failure originals have distinct slot ZIP names.
A failed slot does not suppress the remaining selected slots, and the final
aggregate independently receives the declared scope and requires exactly its
`requiredSlots`, including actual final App/PacketTunnel verification for every
requested platform. Missing, extra, skipped or failed required slots cannot pass.
The upstream host job must succeed, including original and summary uploads.
New component/carrier handoff wrappers use v2 with fingerprint-bound
`carrierScope`/`requiredSlots`; new unsigned-chain v3 reports `validatedSlots`,
`completeSlots`, and `notRequestedSlots`. A default sim-arm64 slot is not
requested, never passed. Original
component/App/Rust receipts are retained byte-for-byte.
Shared component uploads, protobuf setup, cache setup and local verification
must all succeed before any carrier is selected; a carrier failure does not
change that shared readiness for later slots. Slot ZIPs retain the independent
stdout/stderr raw streams even when the combined log is unfinished. Staging
bytes that disagree with a Rust receipt are copied as explicitly unaccepted
evidence with their actual hash. Unsafe or incomplete preservation blocks the
next slot sharing that staging path, while different staging remains eligible.
After an original ZIP uploads, retirement borrows the same work/cache locks,
checks the retained archive's native bytes, then removes only that slot's
rebuildable Rust target triple and derived-data. A surviving child-held lock or
incomplete original preservation prevents retirement. Component inputs, shared
host dependencies, receipts, logs, IPA and original ZIPs remain, with the fixed
20GiB cache bound and existing build reservation unchanged.

Rust registry and dependency caches are reported separately. Each target/profile
uses an explicit restore/save path through a stable ignored cache staging
directory, rather than archiving a run-id-specific absolute Cargo target path.
Dependency directories move on the same filesystem without a second snapshot;
save follows successful carrier/original/summary upload and precedes retirement.
Cache keys bind scope, target, profile, actual Rust toolchain, selected Xcode/SDK
and source-owned build inputs. Cache hits never skip Cargo, link, or original
receipt verification and never substitute an accepted App product. Cache
compression also requires disk headroom; no warm-hit or speedup is claimed until
an actual subsequent run establishes it.

CPU/affinity/quota, load and memory observations guide child Go/Rust/Xcode
concurrency. The 2GiB/compiler plus 1GiB headroom is an unmeasured estimate,
not a memory reservation or compilation admission condition. Low or unknown
memory uses one task; Darwin free/inactive/speculative pages are a reclaimable
subset, not the complete OS available memory. The real OS observation and
cgroup limit/usage/headroom remain separate. Samples are flushed before
explicit child limits are validated, so invalid limits retain the observation.
An actual compiler/OOM failure remains a failure; this policy does not predict
peak RSS or relax the independent filesystem reservation.

Hosted and local entries now share the same protected reservation ledger and
inheritable descriptor; hosted admission never substitutes a space-only yield.
The child's reservation identity includes the actual inode, filesystem, owner,
private mode and held flock. Compiler children receive that descriptor before
any Cargo invocation; the Xcode metadata-only verifier does not reuse it.

Both the direct builder and hosted entry materialize the actual iOS config's
28 `.srs` files and three license/notice texts into the generated
`gen/apple/assets/_up_` tree before the App link context is frozen. Unknown
stages or differing retained bytes are preserved and refused. The context binds
source bytes/modes; the final IPA predicate requires the same complete resource
inventory, bytes and modes in the real App bundle, alongside App/PacketTunnel
static-link/source checks. An empty assets folder cannot satisfy the predicate.

The formal builder compiles through `apple-rust.mjs build` under its inherited
reservation before Xcode starts. The Xcode Rust phase runs `apple-rust.mjs verify`
with the admitted
link context, explicit Cargo target, locked dependencies and iOS config. It
uses `cargo rustc --lib --crate-type staticlib` only for this iOS archive stage;
the shared Cargo manifest retains Android's cdylib and the other library types.
Swift bridge symbols must be native global definitions in this archive before
it is staged, then resolve in the subsequent full Xcode App link. The locked
Tauri 2.11.5 and dialog/notification/shell 2.7.2/2.3.3/2.3.5 Swift packages declare
their C entries with internal access. Their iOS inputs are staged under the
existing Cargo `OUT_DIR/polaris-c-exports` slot (256 entries/4MiB combined cap),
including the plugins' relative `.tauri/tauri-api` dependency. Only the seven
known `@_cdecl` declarations receive `public`; versions, unique declarations,
ordinary paths and byte budgets are checked, while implementations and package
manifests/locks are preserved. Registry sources are untouched, and macOS keeps
its original build path. The source-owned Polaris entry is explicitly public.
The Rust receipt binds all eight observed global definitions and the three
export-policy source hashes; Xcode's verification phase checks that binding.
The subsequent carrier predicate also parses the device outputs' weak system
Swift dylib loads and three observed executable rpaths, retaining exact command
payloads and version fields. These commands are limited to linked executables;
string bounds/UTF-8/zero padding, system Swift paths, rpath inventory/duplicates
and version relationships fail closed. Unknown commands still fail. Parsing a
command does not accept a carrier, signing or device execution; the full
App/extension/source/static-link predicates remain required.
The pure Foundation control executable uses the selected Xcode's explicit Mac
SDK and the actual host architecture with the existing Mac deployment target.
Its environment is a separate copy; the iOS SDK/target used by the subsequent
full App/PacketTunnel link is unchanged. The control is compiled and run, never
skipped to make a selected Apple gate green.
It checks the actual static archive/start_app and saves its byte/source/tool facts;
the native symbol check uses the existing `nm --no-llvm-bc -gU` mode, requires
success plus a defined `_start_app` and all eight global Swift bridge text
symbols, and retains its full output. Local/private names cannot satisfy it.
Rust's compiler-builtins IR is left to the unchanged final Xcode link; this
check does not claim IR compatibility or final carrier acceptance. Original
archives are retained even when no accepted Rust receipt has been written.
The plugin stages its unchanged `Package.swift`/`Sources` and source-owned
`Package.resolved` into the
Cargo-owned `OUT_DIR/polaris-ios-package/ios` (256 entries/4MiB input cap).
Tauri's existing builder receives that absolute path; its local `.tauri` bridge
and SwiftPM's `Package.resolved` are generated in the same build slot. Source
changes invalidate Cargo through the original manifest/lock/source paths.
Restaging removes stale owned Swift sources and restores the frozen resolver
lock; after the original builder returns, its actual complete resolver pin must
match that lock. Known SwiftPM v1/v2/v3 envelopes are checked explicitly,
including v3 origin-hash shape; unknown schemas, extra fields/pins and changed
repository/revision/version are rejected (formatting changes are allowed).
This isolates generated files without ignoring them in the checkout or changing
SwiftPM's upstream Tauri dependency range. `Cargo.lock` does not freeze that
Swift dependency resolution. The new lock pins the verified public SwiftRs
1.0.7 tag commit, matching the Rust bridge's existing version; it is a new
source input, not a reconstruction of the old 323-byte observed lock, whose
dependency pins were not retained. Missing, malformed or changed resolver pins
fail the build without exporting their body.
After formal environment/slot admission, the Rust entry observes source status
before link verification and after archive copying. Earlier admission failures
need not have an observation. Capturing status is capped at 16KiB stdout, 1KiB
stderr, 64 paths of at most 512 bytes, 1MiB total file hashing and a 10-second
collection deadline, with up to two seconds to terminate the owned child.
One sentinel byte beyond each pipe/hash cap detects overflow; capture buffers and
metadata cardinality are bounded, while whole-process RSS remains unmeasured.
The derived JSON is capped at 64KiB; unknown paths have opaque hashes, and only
reviewed exact names are displayed. No stdout/stderr, diff or file bodies are
exported. Overflow or collection failure records incomplete observation and
rejects; every dirty checkout still rejects. These are metadata observations,
not original source snapshots, root-cause confirmation or App acceptance.
It does not require a running Tauri CLI options server or regenerate tracked
PBX/Cargo files. The original CLI development hook remains. The release wire
check consumes a receipt-bound thin archive selected from the fully inspected
original container by the actual Cargo CPU and iOS/device or simulator platform.
The formal consumer requires exactly two Info.plist entries: device arm64 and
simulator arm64, each with one arm64 architecture. The bounded parser can retain
its structural handling of thin archives and supported one-entry fat wrappers;
that capability does not authorize a multi-architecture simulator component.
The target-specific extraction retains the original archive pin plus exact
offset/length and thin bytes, and rechecks them before Xcode link. The Rust
release guard validates every code member's Cargo CPU/subtype and platform
before scanning that selected archive's descriptor; a whole fat input is
rejected at that boundary. Sharing the arm64 CPU never makes device and
simulator archives interchangeable. Earlier two-input simulator merge logs and
three-target receipts remain historical evidence only, without new acceptance.
SDK origins, real Rust input, final carriers, link maps and original
logs are retained in one indexed evidence ZIP; entire caches/checkout/target
copies are excluded. Failed chains retain partial evidence without acceptance,
including actual unaccepted staging frameworks when inspection failed before
a final component/receipt was installed. Parser failures log the actual binary
path, first header bytes, fat count and declared architectures; those observations
are distinct from inferred container properties based on bind commands.


Apple native-input schema v2 stores each complete source-candidate list once
in `originsByDigest`; each static member keeps its ordinal and digest reference.
Equal bytes from distinct source paths/archives/ordinals remain distinct rows.
Producer and consumer reconstruct the table from original pinned files and
check exact references and per-target multiplicities. The observed 57b3
152757078-byte envelope was dominated by repeated origin lists; it is not a
required capacity. Component/link envelopes return to 64MiB, controls/Android
remain 16MiB. Fingerprints and pretty serialization stream bounded tokens;
shape/lexical checks cap depth at 64, nodes at 500000 and strings at 1MiB.
The producer logs exact new serialized bytes and canonical value bytes per
top-level field. These are metadata bounds, not a claimed measured process RSS
or native/carrier acceptance; native archive parsing remains separate.

The actual8795 ARM64 simulator App/PacketTunnel adds `LC_CODE_SIGNATURE`.
The carrier parser bounds its single nonempty MH_EXECUTE payload inside one
`__LINKEDIT` segment and disjoint from sections/other tables, retaining an
opaque payload SHA256 and `trustValidated=false`. It does not interpret the
CodeDirectory, calculate CDHash, validate a signer or assert signature trust.
These structural controls do not substitute for actual device-arm64 final
carrier verification, or sim-arm64 final verification when explicitly requested. Historical Intel simulator observations
are outside the current contract.

Formal output controls run in Release Risk through the shared
`scripts/gate-node-test.mjs` entry. This source-only gate does not compile native
output, sign/install Apps or publish mobile assets. Running it cannot establish
component or App acceptance. Input-contract artifact pins/producer receipt stay
null and AppAccepted/devicePassed/publicationEligible stay false; actual results
belong in separate original receipts rather than these input declarations.
