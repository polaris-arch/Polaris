# Mobile source and binding input

The App builds mobile bindings from [pinned Core sources](source-contract.json).
The mobile build records the component, its use by the App and the final
package separately. A desktop Core release or an SDK download alone cannot
establish which library the App used.

## Source selection

`scripts/desktop-core/import-release.mjs --tag <Core tag>` writes every Core-owned
field of `source-contract.json`: Go and gomobile/gobind versions from `go.mod`,
platform tags from `cmd/internal/build_libbox/main.go`, linker flags from
`release/LDFLAGS` and vendor versions. None is copied by hand. This remains the original
`polaris-mobile-fork-input-v1` input schema. Consumption requires its own
`polaris-mobile-component-v1` receipt, exact sourceContract/nativeInputs,
generated API and ABI checks, and the `polaris-mobile-<input digest>` BuildID.
A different source input changes that digest and DirectoryRetirementSourceIdentity;
old component/cache receipts cannot be reused under the new identity.

Both source kinds use zero App overlay and no historical patch replay.
Development locks declare `sourceKind: "development"`, a `.dev.N` version,
the exact commit and tree, and omit both tag fields. Hosted preparation fetches
the pinned commit directly and verifies the detached checkout. An existing
checkout can be verified offline against the same lock.
Tagged locks additionally verify the actual annotated tag object and its peel.
Both paths verify the commit, tree, clean compiler-input inventory, and the
`go.mod` directives and replacements. Component consumption verifies the same
source declaration and observation, including the source kind or tag identity.
Tagged App runs and the Android publication entry require a tagged source lock
without the development suffix.
The existing App producer binds DirectoryRetirementSourceIdentity to the exact
selected sourceCommit; a CLI BuildID or source receipt cannot supply that identity.

## Platform targets

- Android: one API26 AAR, `arm64-v8a, armeabi-v7a, x86, x86_64`, 16KiB PT_LOAD
  requirement, Java17 and pinned stable r30 NDK. The producer uses a private SDK
  view containing only that NDK; ambient installed NDK28 cannot win a fallback
  lookup. It does not invoke the helper that also builds API21/no-Naive legacy.
- Apple: exactly `ios/arm64, iossimulator/arm64`, one static XCFramework
  with exactly two libraries: iOS device (no variant) and iOS simulator
  (`simulator` variant), each containing only arm64. The observation slice keys
  are `ios-arm64` and `ios-arm64-simulator`; each `LibraryIdentifier` must be a
  safe basename, without requiring those exact directory names. The finite App
  slots are `device-arm64` and `sim-arm64`.
  Libbox, the App and PacketTunnel all target iOS 18.5 or later. Intel
  simulator, macOS and tvOS are outside the formal target set. The selected
  Xcode must be newer than **27.1**. Its build and the actual iOS/Simulator
  SDK and compiler identities are recorded and checked through compilation and link.
- Tags are generated from the source-owned libbox build tool at import, including
  gvisor, Naive, Tailscale and Apple-only DHCP/low-memory flags. The Go module
  remains `github.com/sagernet/sing-box`; the pinned source repository is
  `polaris-arch/sing-box-polaris`. Published core
  assets use `sing-box-polaris-*`; formal mobile output remains Libbox.
- Version is passed through ldflags, followed by the Core's own `release/LDFLAGS`. `ReadTag`/`git describe`, an upstream
  cache tag, or a reused CLI BuildID cannot provide formal mobile identity.

## Android toolchain

The formal Android NDK is stable r30. `ndk-r30-linux.json` is the only place that
selects it: the profile binds the revision, the official Linux archive size, SHA1/SHA256,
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

## Building the shared component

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
and `--cache`. Android also requires `--sdk --ndk --jdk`. Apple uses
the active Xcode selected by `xcode-select` or `DEVELOPER_DIR`, with an optional
`--developer` override. Use Node 26 and the repository-pinned Rust toolchain, which builds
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
API26 ident notes, 16KiB PT_LOAD, actual dynamic runtime/JNI exports, generated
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

Before that input is frozen, exact remote module versions already covered by
the source `go.sum` are admitted into the same module cache if their directories
are missing. The pinned Go toolchain's `go list -m -json` reports those directories according to
cache availability; a cold graph must not be frozen and then change merely
because the original bind populated the cache. The download uses a copy of the
module files in `module-cache-admission`, never the frozen checkout's, and Go
checks each archive against `go.sum`. The unchanged source is verified again,
then the full graph and `go mod verify` are read again. No graph identity or
location is discarded. This uses the existing lease, 20GiB cache and reserve.
An actual unequal cached binding still refuses original generator output reuse.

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
actual inode-deduplicated slot bytes and filesystem free bytes. A successful build does not imply that temporary files were removed.
The reservation only covers builders sharing the same budget root.

## Android application

The Android workflow uses `android-ci.mjs` to prepare pinned tools and source
in empty work and cache slots. Both legs call the shared producer and
consumer to build and materialize the input; hosted CI keeps no component cache,
so it never takes the producer's retained-output revalidation path. The unsigned and signed APK legs verify final
APK ABI/runtime bytes, R8 evidence and the same original AAR/receipt; signed
publication still goes through existing certificate/tag/draft gates. The formal
SDK has four ABIs; published App scope remains the existing two ARM ABIs. SDK,
original receipts/logs and final source-consumption receipts are retained as
Actions evidence, not new public SDK publication.

## Apple application

The [iOS build guide](../../docs/ios-source-build.md) covers prerequisites
and the arguments to [build-apple-app.mjs](build-apple-app.mjs). On a Mac,
the script builds or verifies the shared Libbox component and archives
the UIKit host, PacketTunnel and QuickControls. Slint and Skia render the
application. The component contains separate ARM64 slices for device and
simulator.

The default target is an unsigned device build. Use `--simulator` for
the ARM64 simulator or `--signing-team` with a device build. The extension
pre-link step verifies the link context and static library. The script
checks the App and PacketTunnel link maps, creates a local
`*-app-link-probe.ipa` for package inspection and records the result in
`app-carrier.json`. Installation requires a correctly signed device build.

[mobile-consumption.mjs](mobile-consumption.mjs) checks Go module and build
identity, the linked archive and headers, bundle identifiers, app group,
platform, device family, minimum OS, and the absence of embedded static SDKs.
The macOS job in [CI](../../.github/workflows/ci.yml) runs Swift tests.
The Linux job checks eligible iOS Rust crates. These checks cover different
stages from signing, installation and VPN operation.

## Build capacity

CPU/affinity/quota, load and memory observations guide child Go/Rust/Xcode
concurrency. The 2GiB/compiler plus 1GiB headroom is an unmeasured estimate,
not a memory reservation or compilation admission condition. Low or unknown
memory uses one task; Darwin free/inactive/speculative pages are a reclaimable
subset, not the complete OS available memory. The real OS observation and
cgroup limit/usage/headroom remain separate. Samples are flushed before
explicit child limits are validated, so invalid limits retain the observation.
An actual compiler/OOM failure remains a failure; this policy does not predict
peak RSS or relax the independent filesystem reservation.

The local builder uses a protected reservation ledger and inheritable descriptor.
The child's reservation identity includes the actual inode, filesystem, owner,
private mode and held flock. Compiler children receive that descriptor before
any Cargo invocation; the Xcode metadata-only verifier does not reuse it.

## Apple resources and link checks

The [resource staging code](mobile-consumption.mjs) copies the bundled
`.srs` files and three license and notice files into the generated directory
`app/mobile/apple/assets/_up_/` before freezing the App link inputs.
The final check compares the resource inventory, file contents and modes in
the App bundle with the original inputs.

The formal builder compiles through `apple-rust.mjs build` under its inherited
reservation before Xcode starts. The Xcode Rust phase runs `apple-rust.mjs verify`
with the admitted link context, explicit Cargo target, locked dependencies
and frozen native Xcode project. It
uses `cargo rustc --lib --crate-type staticlib` only for this iOS archive stage;
the shared Cargo manifest retains Android's cdylib and the other library types.
Device builds emit a separate dSYM for the Rust policy framework. The App
archive phase checks its arm64 UUID against the compiled library and stages
`PolarisTailnetPolicy.framework.dSYM` in the archive's `dSYMs` directory.
Keep the matching archive for each uploaded build.
The Rust receipt binds the UIKit startup, Slint surface, notification
preference and QuickControls routing definitions in the Rust archive. The
Xcode verification phase checks the receipt against the frozen source and
link inputs. Xcode compiles the Swift VPN service directly in the App target.
The final carrier receipt binds the App linker map and verifies that its live
symbol table defines both Swift service entry points.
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
The Rust symbol check uses `nm --no-llvm-bc -gU` and retains the full output.
Xcode's final link handles the compiler-builtins IR. Original archives are
retained even when no accepted Rust receipt has been written. The App target
compiles Quick Connect and the VPN service. The App, PacketTunnel and
QuickControls targets each compile the shared VPN evidence source.
The Rust entry checks `git status` before link verification and after archive
copying. Every dirty checkout rejects and lists the changed paths.
Both the XcodeGen specification and the tracked Xcode project run the same
native archive verification phase. The release wire check consumes a
receipt-bound thin archive selected from the fully inspected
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
Parser failures log the actual binary
path, first header bytes, fat count and declared architectures; those observations
are distinct from inferred container properties based on bind commands.


Apple native-input schema v2 stores each complete source-candidate list once
in `originsByDigest`; each static member keeps its ordinal and digest reference.
Equal bytes from distinct source paths/archives/ordinals remain distinct rows.
Producer and consumer reconstruct the table from original pinned files and
check exact references and per-target multiplicities. The 64 MiB JSON
receipt limit applies to metadata. Native archives are
checked separately.

A simulator executable can contain an `LC_CODE_SIGNATURE` load command.
The parser checks that its payload fits within `__LINKEDIT`, verifies
that the ranges are disjoint and records the SHA-256 digest. The receipt
reports `trustValidated=false` because this structural check does not
authenticate a signer.

## Source checks in CI

Formal output controls run in Release Risk through the shared
`scripts/gate-node-test.mjs` entry. This source-only gate does not compile native
output, sign/install Apps or publish mobile assets. Running it cannot establish
component or App acceptance. Actual results belong in separate original receipts
rather than the input declarations.
