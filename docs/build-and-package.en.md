# Build and Package

<div align="center">

[简体中文](build-and-package.md) · **English**

</div>

Build and packaging guide for maintainers. See the [README](../README.en.md) for installation and everyday use.

## Build

### Toolchain requirements

| Tool | Version | Purpose |
|---|---|---|
| Rust | 1.100.1 ([toolchain configuration](../rust-toolchain.toml)) | Build the backend and Rust workspace |
| Node.js | 24 or later (CI uses Node.js 26) | Frontend builds, download scripts, mobile component builds and receipt verification |
| pnpm | 12.26.0 (pinned by `ui/package.json`) | Frontend package management (`ui/`). The `beforeBuildCommand` of `tauri build` calls `pnpm` directly, so it must be on PATH |
| Go | `goVersion` in the source manifest for the selected build path | Source builds and binary build-information inspection; desktop and mobile inputs are separate |
| [Tauri CLI 2](https://v2.tauri.app/) | Pinned by `scripts/tauri-cli.version` | `tauri build` packaging with the global CLI |

Install the global CLI from the repository root. Desktop and Android CI install the same version.

```bash
npm install -g "@tauri-apps/cli@$(cat scripts/tauri-cli.version)"
tauri --version
```

### System dependencies

**Linux** (Tauri 2 WebKitGTK 4.1 stack, Debian/Ubuntu):

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
  librsvg2-dev libglib2.0-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev \
  libdbus-1-dev pkg-config
```

**macOS**: 13.0+ (Ventura, required by the three-tier BTM "allow in background" probe), plus Xcode Command Line Tools.
**Windows**: MSVC build tools (Visual Studio Build Tools 2022 + Windows 10/11 SDK), CMake and NASM (CI pins NASM 3.02; source and checksum are in `.github/workflows/ci.yml`).

Native Rust builds also need `protoc` for `crates/singbox-grpc/build.rs`. Run `node scripts/fetch-protoc.mjs` to acquire the script-pinned version and checksum. Locally it only prints the `bin` directory; it does not update the current shell PATH. Add that directory to PATH and check `protoc --version` (currently `libprotoc 36.2`) before running `cargo` / `tauri` builds.

### Rust workspace (development gates)

```bash
cargo build --workspace        # compile
cargo clippy --workspace --all-targets -- -D warnings
POLARIS_NO_KERNEL_RUN=1 cargo test --workspace --no-fail-fast
cargo fmt --all -- --check     # formatting
```

Local tests skip cases that start the bundled Core. CI runs those cases. See
[Rust CI](../.github/workflows/ci.yml) for the full checks and cross-compilation flags.

### Frontend toolchain and AST tests

The frontend currently uses React 19, TypeScript 7, Vite 8, Vitest 4, and Tailwind CSS 4.
Install, build, and test with `pnpm@12.26.0`, as specified in `ui/package.json`:

```bash
cd ui
npx pnpm@12.26.0 install --frozen-lockfile
npx pnpm@12.26.0 run build
npx pnpm@12.26.0 test
```

TypeScript 7 no longer uses the legacy
`createSourceFile(..., ScriptTarget, ..., ScriptKind)` test entry point. Structural source tests go
through `ui/src/test/ts-compiler.ts`, backed by the native `typescript/unstable/sync`,
`typescript/unstable/fs`, and `typescript/unstable/ast` APIs. Call sites use only
`parseSourceFile(fileName, text)`; new AST gates must not reintroduce the old compiler call shape or
create a second compatibility layer.

### Fetching assets (sing-box core / cronet / dashboard)

Desktop packaging reads `desktopRelease` from `src-tauri/core-manifest.json` and the pinned contract in `scripts/desktop-core/release-contract.json`. Mobile builds read `scripts/mobile-core/source-contract.json`. Each contract pins the [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris) commit and tree.

For development, use a version ending in `.dev.N` without creating a tag or Release. Sign in to `gh` with read access to Core Actions artifacts and run one of these commands in the App repository.

```bash
# Mobile source only
node scripts/desktop-core/import-release.mjs --development "$version" "$commit"
# Desktop and mobile together. Supply one or more Core build.yml run IDs.
node scripts/desktop-core/import-release.mjs --development "$version" "$commit" "$run_id"
```

Use a full 40-character commit ID. The importer selects four native archives for the same source and version, recording each run, attempt, artifact ID and digest. Mobile checks out the commit and verifies its tree. If an artifact expires, rebuild just the missing input from the same source and refresh the lock.

```bash
# Prepare local Linux resources; other platforms: win, mac-x64, mac-arm64
node scripts/fetch-core.mjs --platform=linux
node scripts/fetch-dashboard.mjs
```

`fetch-core` verifies the pinned inputs and places resources in `resources/<platform>/`. Linux / Windows
Cronet libraries come from the same release archive and must match the contract digests; macOS links Cronet statically. `fetch-dashboard` obtains the
sing-box dashboard from a fixed commit, verifies the archive byte count and SHA256, and checks the
post-prune file inventory digest before reuse or installation. Resources are not committed and must be prepared
before packaging. This build-time fetch is not an in-app online core replacement feature.

#### Release packaging

Each `package.yml` platform leg runs `node scripts/fetch-core.mjs` directly (all four platforms by default); on macOS hosts
it also observes the release core's codesign and records it in the receipt. A local single-platform download does not
replace release acceptance.

`tauri.conf.json` has no `build.beforeBundleCommand`; `tauri build` does not prepare these resources for you.
After fetching, CI runs `node scripts/verify-packaging.mjs confs` to check that resources exist and are nonempty.
Payload / asset checks and native acceptance are still required. A successful download, digest verification, and runtime
acceptance are separate checks.

After the formal freeze, build and publish Core from its reviewed annotated tag. Import the public Release and index using `node scripts/desktop-core/import-release.mjs --tag <core-tag>`. This also pins the matching mobile tag, updates `desktopRelease` and regenerates the Core sections of NOTICE. Run `node scripts/desktop-core/import-release.mjs --check` to check the generated files. Publication rejects development inputs.

### Producing installers

The filenames below describe the packaging convention. See [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) for actual downloads.

Run this complete single-platform local sequence at the root of a clean, committed checkout on the matching OS, after satisfying the toolchain and system prerequisites above. Select the intended `platform`; macOS can explicitly target Intel. On Windows, use Git Bash with the MSVC environment available. These are source-build steps, not a formal release command.

```bash
# Bash; on Windows use Git Bash with the MSVC build environment available.
set -euo pipefail
platform=linux  # linux | win | mac-arm64 | mac-x64
case "$platform" in
  linux) target=x86_64-unknown-linux-gnu; conf=linux; helper=polaris-helper ;;
  win) target=x86_64-pc-windows-msvc; conf=windows; helper=polaris-helper.exe ;;
  mac-arm64) target=aarch64-apple-darwin; conf=macos-arm64; helper=polaris-helper ;;
  mac-x64) target=x86_64-apple-darwin; conf=macos-x64; helper=polaris-helper ;;
  *) echo "Unsupported platform" >&2; exit 1 ;;
esac
npm install -g "@tauri-apps/cli@$(cat scripts/tauri-cli.version)"
pnpm --dir ui install --frozen-lockfile
# protoc must already be on PATH as described under system dependencies.
protoc --version
export POLARIS_BUILD_ID="$(git rev-parse HEAD)"
node scripts/fetch-core.mjs --platform="$platform"
node scripts/fetch-dashboard.mjs
args=(--target "$target")
out="target/$target/release"
case "$platform" in
  linux|win)
    test "$(rustc -vV | sed -n 's/^host: //p')" = "$target"
    args=(); out=target/release ;;
  mac-*) rustup target add "$target" ;;
esac
cargo build --release -p polaris-helper --bin polaris-helper "${args[@]}"
mkdir -p "resources/$platform"
cp "$out/$helper" "resources/$platform/$helper"
case "$platform" in
  mac-*)
    if ! codesign --verify --strict "resources/$platform/$helper"; then
      codesign --force --sign - --timestamp=none "resources/$platform/$helper"
    fi
    codesign --verify --strict "resources/$platform/$helper" ;;
  win)
    cargo build --release -p polaris-windows-cleaner --bin polaris-helper-setup
    cp "$out/polaris-helper-setup.exe" resources/win/polaris-helper-setup.exe ;;
esac
node scripts/prepare-core-identity.mjs --platform="$platform"
export POLARIS_CORE_IDENTITY_FILE="$PWD/resources/$platform/core-manifest.json"
tauri build --config "src-tauri/tauri.$conf.conf.json" "${args[@]}"
node scripts/prepare-core-identity.mjs --platform="$platform" --mode=verify
```

The helper, Windows cleaner and App must share one `POLARIS_BUILD_ID`. Seal the macOS helper ad hoc before freezing its identity; this is not Developer ID signing or notarization. `prepare-core-identity.mjs` freezes the actual bundled bytes, and App compilation consumes that same manifest. If helper/core bytes change later, prepare the identity and rebuild the App rather than replacing files alone. With no identity input, analysis builds may produce an unavailable placeholder; successful compilation alone is not a usable installer. Formal publication additionally requires same-candidate native acceptance bundles, payload/assets/inventory checks, signing and the complete release DAG. These local steps do not replace those gates. `verify-packaging.mjs confs` checks resources for all four platforms and requires all four resource sets; it is not part of this single-platform recipe.

#### Quick local acceptance installers

To check a change on test machines without waiting for `package.yml`, run on the matching host:

```bash
node scripts/local-package.mjs --platform=linux      # Linux host, deb
node scripts/local-package.mjs --platform=win        # Linux host, NSIS cross-built via cargo-xwin
node scripts/local-package.mjs --platform=mac-arm64  # Apple silicon macOS host, ad hoc sealed .app
```

The script follows the order above to prepare resources, helper and installation identity, and adds the Windows static-CRT check and the macOS bundle seal. It skips `fetch-core` when existing resources pass the offline receipt and pinned-byte checks, saving the anonymous GitHub API quota of 60 requests per hour. It uses a light build (`lto=off`, `codegen-units=16`): the output is for installing on test machines only, must not be distributed, and replaces neither CI nor the formal release gates. The Windows cross build additionally needs `cargo-xwin`, `nsis`, `lld`, `llvm` and `ninja`; its first run downloads the Microsoft CRT/SDK, which accepts their license. Tauri documents this path as a fallback, and the Windows-only input freeze and first-build evidence still run only in CI.

Artifacts land in `target/release/bundle/` at the **repository root** (this repo is a cargo workspace whose root is the repository root, so **not** `src-tauri/target/`). When `--target <triple>` is passed, they go one level deeper: `target/<triple>/release/bundle/`.

| Platform | Artifact | Form |
|---|---|---|
| Linux | `Polaris_<version>_amd64-linux.deb` / `Polaris_<version>_amd64-linux.AppImage` | deb package + AppImage (single file, no install) |
| macOS | `Polaris_<version>_aarch64-mac.dmg` / `Polaris_<version>_x64-mac.dmg` | Separate downloads by architecture; release filenames shown |
| Windows | `Polaris_<version>_x64-win-setup.exe` | NSIS installer (WebView2 downloadBootstrapper, Runtime not embedded) |
| Windows | `Polaris_<version>_x64-win-Portable.zip` | Portable build (extract and run; ships its own `resources/` plus a `portable.marker` form marker) |

The portable zip is produced by the Windows leg of `package.yml` from `target/release/polaris.exe` plus `resources/`; running the `tauri build` command above locally does not produce it.

Public names follow `Polaris_<version>_<architecture>-<platform>[-<form>].<extension>`.
`package.yml` normalizes macOS, Linux and Windows names before artifact verification. Local `tauri build`
still produces Tauri's default names. Versions come from `src-tauri/tauri.conf.json`, never a CI run label.
The desktop draft requires six assets. The complete release requires those six, the three Android APKs
below, and `SHA256SUMS`. `scripts/release-assets.mjs` defines the names and inventory;
`verify-packaging.mjs assets --label release-all` checks the full set, version, size and every checksum.
Old-name copies and extra files are rejected.

To test the exact files that will be published, create an annotated tag on the frozen App commit with a `Release-Draft: true` trailer. For example, run
`git tag -a v1.0.0 "$app_sha" -m 'Polaris v1.0.0' -m 'Release-Draft: true'`. Pushing that tag builds and verifies the desktop installers and release-signed APKs, then leaves the release as a draft. Ordinary tags publish after verification.

Test the assets from the verified draft. Record the tag object, App SHA, draft ID and SHA-256 of `SHA256SUMS` from the Package summary. After acceptance, use `gh` to verify the remote tag object and commit, the same draft ID, the manifest checksum and the full asset inventory with its checksums. Publish the verified draft in place with `gh api --method PATCH "repos/$repo/releases/$release_id" -F draft=false`.

For each new mobile release, increase Android's `bundle.android.versionCode` and iOS's `CFBundleVersion`
beyond the highest values already distributed for the same app identity. Set Android's code in
`src-tauri/tauri.android.conf.json`. Keep the iOS build number in sync across `src-tauri/tauri.ios.conf.json`,
XcodeGen's `project.yml`, and the main app and PacketTunnel Info.plist files.
The release tag, APK filename and displayed iOS version still use the public version.

### Migrating desktop settings

macOS, Windows and Linux use `com.polarisarch.polaris` as the app identifier and configuration directory name. Disconnect and quit the previous app before replacing it. On Windows, run the new NSIS installer over the existing installation to preserve the Helper service.

Launch Polaris with the same user account. If only `com.polaris.app` has settings, Polaris transfers them and the rules, reads back the new files, then removes the transferred originals and empty directories. If both profiles have settings, Polaris keeps the current settings and both files. Use the startup notice or **Settings → Backup → Import** to preview the previous profile. Select the categories to replace and confirm. You can also import an existing `.polaris-backup` file.

If the previous app still controls system proxy or DNS settings, use it to restore those settings and quit normally before opening the new app. Managed Tailscale sign-in data and received files remain in their original directory. Save files you need in the previous app before switching. Affected nodes may require you to sign in again.

System Proxy and Manual modes can use the bundled Core directly. The new configuration directory may require fresh system authorization the first time you use TUN or another feature that requires Helper. On Windows, check that the current user owns both `%APPDATA%\com.polarisarch.polaris` and its `polaris` subdirectory. Directories owned by the Administrators group can prevent Helper registration even when permissions match. Verify your settings and connection before removing any old portable copy or app data.

### Migrating mobile settings

Release builds for Android and iOS use `com.polarisarch.polaris`. Debug builds use `com.polarisarch.polaris.debug`. To migrate, export the categories you need under **Settings → Backup** in the old app and save the `.polaris-backup` file. Turn off automatic connection and disconnect the old VPN. In the new app, open Backup, import the file, preview it and restore the selected categories. Grant VPN permission when prompted on the first connection. Keep the old app and backup until you have verified the new settings and connection.

### Mobile source-build prerequisites

Build the mobile bindings with the pinned sing-box-polaris source, Go and gomobile/gobind. Verify the component and its original receipt before the App consumes them. See the [source contract](../scripts/mobile-core/source-contract.json) and the [mobile core build guide](../scripts/mobile-core/README.md) for input versions and full arguments.

- **Android bindings**: API 24 AAR, Java 17 (CI pins 17.0.21+100000002), and stable NDK r30 (complete source revision 30.0.16248370). The AAR contains ARM64, ARMv7, x86 and x86_64; this does not widen the two-ARM-ABI signed APK scope.
- **Android App** uses JDK 21, SDK 37 and Build Tools 37.0.0 with a minimum API level of 24. Configure the [NDK pinned for Rust](../scripts/android-rust-ndk.version) separately from the binding NDK.
- For local Android component builds, first run `node scripts/mobile-core/producer.mjs android` with explicit source, Go, gomobile, gobind, SDK, NDK, JDK, work and cache paths. Then run `node scripts/mobile-core/mobile-consumption.mjs materialize-android` to verify the component and receipt and write the App inputs. Hosted CI runs `node scripts/mobile-core/android-ci.mjs` to check source and tools and prepare empty work slots, then invokes the Node producer and consumer directly and rebuilds the component on every run.
- **iOS / iPadOS**: see [iOS source builds](ios-source-build.md) for the source entry, pinned Xcode/SDK, ARM64 device/simulator targets and personal signing requirements.

### Android signed-release builds from current source

To build a debug APK, run `node scripts/build-android-apk.mjs --debug --apk --target aarch64`. For interactive debugging, run `POLARIS_TAURI_CLI="$(command -v tauri)" tauri android dev --open` so Gradle uses the installed, pinned CLI. Deploy from Android Studio, which uses the application ID generated by Gradle. The Tauri CLI derives the package name for direct deployment from the Kotlin/JNI namespace.

| ABI | Current source packaging name (not published inventory) |
|---|---|
| ARMv8 | `Polaris_<version>_arm64-v8a-android.apk` |
| ARMv7 | `Polaris_<version>_armeabi-v7a-android.apk` |
| ARMv8 + ARMv7 (universal; no x86) | `Polaris_<version>_universal-android.apk` |

`android.yml` builds three signed APKs in one Gradle invocation alongside the desktop builds. It waits for the desktop draft before uploading them.

```bash
ORG_GRADLE_PROJECT_polarisSplitApks=true node scripts/build-android-apk.mjs --apk --target aarch64 armv7 --ci
```

Tauri builds the first architecture before starting Gradle. Gradle reuses that library, checks its JNI
entry point and compiles the remaining architectures. `arm64Release`, `armRelease` and `universalRelease`
share the two ARM libraries. Standalone Android Studio builds still use Tauri for each selected architecture. Every flavor uses
the full release profile, R8, resource shrinking and native library compression. Only copies of the
native libraries are stripped. The split APKs each contain one ARM ABI. The universal APK includes
both `arm64-v8a` and `armeabi-v7a`.
Debug development builds retain emulator ABIs. Each APK is checked for manifest versions/application ID,
its exact actual ABI set, each ELF's architecture/symbols/compression, R8 evidence, source AAR bytes and
the pinned official signing certificate. Missing signing credentials fail closed. Unsigned light risk-gate
APKs cannot be released. The combined manifest binds draft downloads to the Android job's fixed verified
SHA values; the full remote digest set is checked again immediately before publication.
GitHub Releases does not distribute iOS packages.

#### Per-platform core filtering (`--config` is not optional)

`bundle.resources` in `src-tauri/tauri.conf.json` **contains no platform core directory at all**; the four platform cores are specified by `tauri.{linux,windows,macos-arm64,macos-x64}.conf.json`. The reasoning and the discipline:

- Bundling all four cores would add roughly 210 MB of dead weight to every package (at runtime only one is selected, by `env::consts::OS/ARCH`).
- Merging follows RFC 7396, where **arrays are replaced wholesale rather than merged**, so any shared resource added to the base config must be mirrored into all four files — otherwise all four packages silently lose it.
- **Do not rely on Tauri's implicit per-platform-name merging**: implicit merging only recognizes fixed file names, so renaming a file silently stops the merge. The package then ships without a core, the bundler still succeeds, and the failure only surfaces on the user's machine as `resolve_core_binary → Err`. With an explicit `--config`, the same rename produces a hard `failed to read configuration file`.
  (The macOS file was originally named `tauri.macos.conf.json`, which would be merged implicitly even though it is arm64-specific — meaning a bare `tauri build` on an Intel Mac would bundle the arm64 core. It has been renamed to `tauri.macos-arm64.conf.json` to remove that implicit default.)

These invariants are enforced mechanically by `node scripts/verify-packaging.mjs confs` (run in CI before every packaging job, reproducible locally). After the build, the `payload` and `assets` modes assert that the artifact contains exactly one core for its own platform and that the artifact name satisfies the updater's package-selection contract.

All of the above ask whether what **should** be there is there. The opposite direction is guarded by a fourth mode, `inventory` — a **package content allow-list**: it enumerates every file in the resource payload tree and reconciles it against an explicitly registered allow-list; **one extra file turns it red**, and every entry must state why it belongs in the package (see `payloadAllowRules()` in `verify-packaging.mjs`).

```bash
node scripts/verify-packaging.mjs inventory --label linux --static                       # no artifact needed: derived from conf x working tree
node scripts/verify-packaging.mjs inventory --label linux --root target/release/bundle   # artifact scope
```

The configuration check rejects unregistered resource entries. The inventory check rejects unregistered files in bundled resources. Keep rule-set documentation in `docs/`, outside the bundled `resources/data/` directory.

The inventory covers `bundle.resources`. It does not cover ELF files or system libraries added by the bundler or linuxdeploy. On Windows it checks the Cargo staging directory, not the NSIS installer.

## Continuous integration

Develop on `dev` and promote the accepted commit to `polaris-main`. Create release tags from accepted `polaris-main` commits.

- **`ci.yml`** — the Rust gate; its job is "is the change correct". Three parallel jobs:
  - `fmt + clippy (<os>)`: formatting and clippy (`-D warnings`); the Linux job also runs rustdoc and resolves the Cronet sources.
  - `cross-target clippy + android face` (Linux only): clippy for the four cross targets (Windows / macOS / Android / iOS), plus `cargo check -p polaris` for the Android target. Packages with C dependencies are exempt on some targets (see `scripts/cross-target-exempt.json`), so this job does not replace native tests.
  - `build + test (<os>)`: `cargo build` and `cargo test`. The macOS job also runs the iOS Swift host tests for VPN lifecycle, monitor sessions and evidence handling.

  Triggers and platforms:
  - Pushes to `dev` and `polaris-main` run Linux native lint and tests plus the cross-target clippy. The separate native DNS workflow still runs on its existing hosts when the commit selects a formal Core. Documentation-only pushes do not trigger CI.
  - Pushes to `work/**`, pull requests targeting `polaris-main`, merge queue checks, and releases run the full three-platform matrix. The release calls this workflow through `package.yml` and requires all three platforms to pass.
  - To verify native changes on a candidate already on `dev`, use `gh workflow run ci.yml --ref dev`. Add `-f os=windows-2025` or `-f os=macos-26` for a targeted check. Reuse completed verification on the same commit.

  Setting `fmt + clippy (<os>)` and `build + test (<os>)` for the three platforms, plus `cross-target clippy + android face`, as required checks is recommended.
- **`ui.yml`** — frontend gate: `pnpm run build` (tsc + vite build), vitest, and Playwright; triggered on pushes to `dev` and `polaris-main`, pull requests targeting `polaris-main`, and merge queue checks.
- **`release-risk.yml`** — release-risk gate: triggered on pull requests targeting `polaris-main`, the merge queue, and pushes to `polaris-main`; it classifies the changed paths inside a job and calls `package.yml` and `android.yml` only for affected platforms. Ordinary desktop and Android risk checks use light builds: installers/APKs are not uploaded or distributable.
  Manual risk checks compare the selected branch with `polaris-main` and run independently of packaging. Use Package’s `platform` input to diagnose a specific desktop installer.
  CI, Package, and Release Risk can run in parallel on the same commit.
  Use direct manual CI when controlled Core lifecycle evidence is required. Pass `preserve_run` to keep a manual run.
- **`package.yml`** runs fetch, `tauri build` and artifact verification for Linux, Windows and both macOS architectures. Tags (`v*`), manual runs and calls from `release-risk.yml` can trigger it. Its built-in CI runs only for tags and `polaris-main`. The release profile produces distributable installers. The light profile checks only the packaging process. Tagged releases build desktop and Android packages in parallel, upload desktop assets to the draft before signed APKs, then verify the complete set before following the tag's publication intent.
- **`android.yml`** — call-only or manual: builds a release-profile APK and runs artifact-level checks; release calls produce three formally signed APKs.

Build the iOS / iPadOS App, PacketTunnel and Libbox component on a local Mac. See [iOS source builds](ios-source-build.md) for device and simulator builds and signing.

## Windows installer and WebView2

Tauri 2 depends on the WebView2 Runtime. Windows ships a single **`Polaris_<version>_x64-win-setup.exe`** using `downloadBootstrapper` from `tauri.conf.json`: ordinary Windows 10/11 usually has it preinstalled, and when it is missing the installer fetches Microsoft's Runtime online. Polaris neither embeds nor mirrors the WebView2 Runtime, and does not maintain a second Windows installer.

Users on stripped-down / LTSC images or portable setups that lack the Runtime need to install [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) from Microsoft first. A fully offline device could not download Polaris or fetch a subscription either, so the release pipeline no longer maintains a second installer and its verification workflow for that case.

The naming is not arbitrary. On Windows the updater (`crates/updater/src/github.rs`) splits package selection into **two disjoint rules by runtime form**:

| Runtime form | Selection criteria | Match |
|---|---|---|
| Installed (via NSIS) | `Polaris_` prefix + `_x64-win-setup.exe` suffix | `Polaris_<version>_x64-win-setup.exe` |
| Portable (run from an extracted zip) | `Polaris_` prefix + `_x64-win-Portable.zip` suffix | `Polaris_<version>_x64-win-Portable.zip` |

The portable build is identified by `portable.marker` next to `polaris.exe`. Packaging checks for this file. Do not delete it.

**Update the portable build**: download the matching ZIP and select **Quit and open folders** on the update card. The app disconnects, stops the core, and opens the archive and program folder. It stays open if it cannot stop the core or open either item. After the app exits, extract all files into the program folder, replace the existing files, and relaunch. Do not overwrite files while the app is running or use the EXE installer to update a portable build.

## Bundled core and privileged helper

Desktop production packages use the selected sing-box-polaris core for this app version. Linux and Windows include Cronet beside the core; macOS uses static inputs. Packaging freezes the actual helper bytes (and Windows cleaner), generates `core-manifest.json` as an App compile input, and verifies the final payload against it. Production builds accept neither uploaded cores nor environment overrides for the core path.

A change to the selected content identity requires an administrator installation transaction before TUN startup. The helper stores immutable versions by CoreID; runtime requests send the ID without uploading files. A newer compatible helper may be retained. Adding another core version does not stop another user's active core. If an old helper retains custody or an empty slot cannot be established, replacement is deferred.

The helper keeps only the currently registered Core and every version with a live native lease; the App bundle restores any other version offline when needed. Flat cores and old user caches are retired only after complete idle observation; unknown use preserves them. Public release asset cleanup follows verified App consumption and migration of active references.

Self-update preserves the published nested helper/core bytes. macOS verifies the staged and final bundle without deep resigning it. macOS and AppImage updates stage the candidate beside the destination, serialize replacement, and preserve the original files when replacement fails; a failed recovery retains its exact transaction directory. Downloaded installers remain available on failure.
