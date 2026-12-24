# Build and Package

<div align="center">

[简体中文](build-and-package.md) · **English**

</div>

Build and packaging guide for maintainers. See the [README](../README.en.md) for installation and everyday use.

## Build

### Toolchain requirements

| Tool | Version | Purpose |
|---|---|---|
| Rust | 1.100.1 ([toolchain configuration](../rust-toolchain.toml)) | Build the native App and Rust workspace |
| Node.js | [Repository pin](../.nvmrc) | Packaging, resource downloads, mobile component builds and receipt verification |
| pnpm | 12.30.1 (`scripts/package.json`) | Locked desktop packaging and archive verification dependencies |
| Go | `goVersion` in the source manifest for the selected build path | Source builds and binary build-information inspection for desktop and mobile |
| `dpkg-deb` | 1.19 or later (with `--root-owner-group` support) | Linux DEB packaging using the Cargo-built App |

### System dependencies

**Linux** uses GTK for the native file picker and tray. Install the development dependencies on Debian/Ubuntu.

```bash
sudo apt install libgtk-3-dev libayatana-appindicator3-dev \
  librsvg2-dev libglib2.0-dev \
  libdbus-1-dev pkg-config
```

Release AppImage packaging uses upstream linuxdeploy, its GTK and output plugins, AppRun, and the AppImage runtime pinned in `package.yml`. The GTK plugin uses the GIRepository typelibs on the packaging host. Artifact checks use `squashfs-tools`.

**macOS**: 13.0+ (Ventura, required by the three-tier BTM "allow in background" probe), plus Xcode Command Line Tools.
**Windows** uses Visual Studio Build Tools 2022 (MSVC and the Windows 10/11 SDK), CMake and [pinned NASM 3.02](../.github/actions/install-windows-nasm/action.yml).
Release packaging uses NSIS 3.13 pinned in `package.yml`. Artifact checks use 7-Zip 24 or later with the NSIS reader.

Native Rust builds also need `protoc` for `crates/singbox-grpc/build.rs`. Run `node scripts/fetch-protoc.mjs` to acquire the script-pinned version and checksum. Locally it only prints the `bin` directory; it does not update the current shell PATH. Add that directory to PATH and check `protoc --version` (currently `libprotoc 37.1`) before compiling with Cargo.

### Rust workspace (development gates)

```bash
cargo build --workspace        # compile
cargo clippy --workspace --all-targets -- -D warnings
POLARIS_NO_KERNEL_RUN=1 cargo test --workspace --no-fail-fast
cargo fmt --all -- --check     # formatting
```

Local tests skip cases that start the bundled Core. CI runs those cases. See
[Rust CI](../.github/workflows/ci.yml) for the full checks and cross-compilation flags.

### Native interface

All five platforms use [Slint and Skia](../ui/slint/README.md). Translations and flag data come from `ui/src/`. The [Slint design system](../ui/slint/design-system/README.md) defines colors and spacing. Node.js and pnpm support the build and packaging tools. The browser dashboard downloaded during desktop packaging is served separately by Core. Slint renders the in-app Dashboard.

Run these checks from the repository root to verify generated labels and headless component interactions. Check installation and OS integration on the target platform.

```bash
python3 ui/slint/tool/prepare-ui.py --check
cargo test --locked --manifest-path ui/slint/Cargo.toml --workspace --lib --jobs 1 -- --test-threads=1
```

### Fetching assets (sing-box core / cronet / dashboard)

Desktop packaging reads `desktopRelease` from `app/core-manifest.json` and the pinned contract in `scripts/desktop-core/release-contract.json`. Mobile builds read `scripts/mobile-core/source-contract.json`. Each contract pins the [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris) commit and tree.

Install the locked archive reader from the repository root before reading desktop archives or verifying packages. Local packaging also uses it when it fetches missing desktop resources.

```bash
npx --yes "$(node -p "require('./scripts/package.json').packageManager")" --dir scripts install --frozen-lockfile --ignore-scripts
```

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
post-prune file inventory digest before reuse or installation. Prepare these downloaded resources before native compilation
and packaging. The downloaded files are kept outside version control.

#### Release packaging

Each `package.yml` platform leg runs `node scripts/fetch-core.mjs` directly (all four platforms by default); on macOS hosts
it also observes the release core's codesign and records it in the receipt. A local single-platform download does not
replace release acceptance.

The desktop package workflow prepares these resources before bundling the native App.
After fetching, CI runs `node scripts/verify-packaging.mjs confs` to check that resources exist and are nonempty.
Payload / asset checks and native acceptance are still required. A successful download, digest verification, and runtime
acceptance are separate checks.

After the formal freeze, build and publish Core from its reviewed annotated tag. Import the public Release and index using `node scripts/desktop-core/import-release.mjs --tag <core-tag>`. This also pins the matching mobile tag, updates `desktopRelease` and regenerates the Core sections of NOTICE. Run `node scripts/desktop-core/import-release.mjs --check` to check the generated files. Publication rejects development inputs.

### Producing installers

The filenames below describe the packaging convention. See [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) for actual downloads.

[`package.yml`](../.github/workflows/package.yml) builds the native App with Cargo from the frozen
Core and Helper inputs. It checks the private packaging copy against the Cargo output.
`scripts/build-linux-deb.mjs` builds the DEB with `dpkg-deb`, and `scripts/build-linux-appimage.mjs`
uses linuxdeploy to build the AppImage. `scripts/build-macos-app.mjs` assembles the macOS `.app`.
The workflow then creates the DMG, seals the App and checks the mounted image. The Windows workflow builds
the NSIS installer with `scripts/build-windows-nsis.mjs` through `scripts/windows-package-integrity.mjs`.
The workflow uses the same `POLARIS_BUILD_ID` for the
App, Helper and Windows cleaner. If the Helper or Core changes, regenerate the installation
identity and rebuild the App. The Intel macOS package and the formal Windows installer use
the corresponding workflow targets.

#### Quick local acceptance installers

To check a change on test machines without waiting for `package.yml`, run on the matching host:

```bash
node scripts/local-package.mjs --platform=linux      # Linux host, deb
node scripts/local-package.mjs --platform=win        # Linux host, NSIS cross-built via cargo-xwin
node scripts/local-package.mjs --platform=mac-arm64  # Apple silicon macOS host, ad hoc sealed .app
```

On Apple silicon the local script assembles the `.app` with `scripts/build-macos-app.mjs`. The default path checks nested code and applies an ad hoc seal. With an Apple signing identity or certificate, the same builder signs and verifies the bundle.

The script prepares resources, Helper and installation identity, checks the Windows static CRT and seals the macOS bundle. It skips `fetch-core` when existing resources pass the offline receipt and pinned-byte checks. The light build (`lto=off`, `codegen-units=16`) produces packages for test machines only.
The Windows cross build needs `cargo-xwin`, LLVM/LLD, Ninja and `makensis`. Its first run downloads the Microsoft CRT/SDK, which accepts their license.
On Linux the script finds `makensis` on `PATH`. To select a particular installation, set `NSIS_PATH` to the absolute directory containing `makensis`.
The formal Windows workflow also freezes inputs and checks the first Cargo output.

With Cargo's default output directory, the local script writes the Linux DEB to `target/release/bundle/deb/`,
the Windows installer to `target/x86_64-pc-windows-msvc/release/bundle/nsis/`, and the macOS app to
`target/aarch64-apple-darwin/release/bundle/macos/Polaris.app`.

| Platform | Artifact | Form |
|---|---|---|
| Linux | `Polaris_<version>_amd64-linux.deb` / `Polaris_<version>_amd64-linux.AppImage` | deb package + AppImage (single file, no install) |
| macOS | `Polaris_<version>_aarch64-mac.dmg` / `Polaris_<version>_x64-mac.dmg` | Separate downloads by architecture; release filenames shown |
| Windows | `Polaris_<version>_x64-win-setup.exe` | NSIS installer for the native App |
| Windows | `Polaris_<version>_x64-win-Portable.zip` | Portable build (extract and run; ships its own `resources/` plus a `portable.marker` form marker) |

The Windows leg of `package.yml` also produces the portable ZIP from the Cargo-built executable and `resources/`.

Public names follow `Polaris_<version>_<architecture>-<platform>[-<form>].<extension>`.
`package.yml` normalizes macOS, Linux and Windows names before artifact verification. Local bundles retain the packager's default filenames. The Cargo workspace version must match `version` in [`app/product.json`](../app/product.json).
The desktop draft requires six assets. The complete release requires those six, the three Android APKs
below, and `SHA256SUMS`. `scripts/release-assets.mjs` defines the names and inventory;
`verify-packaging.mjs assets --label release-all` checks the full set, version, size and every checksum.
Old-name copies and extra files are rejected.

To test the exact files that will be published, create an annotated tag on the frozen App commit with a `Release-Draft: true` trailer. For example, run
`git tag -a v1.0.0 "$app_sha" -m 'Polaris v1.0.0' -m 'Release-Draft: true'`. Pushing that tag builds and verifies the desktop installers and release-signed APKs, then leaves the release as a draft. Ordinary tags publish after verification.

Test the assets from the verified draft. Record the tag object, App SHA, draft ID and SHA-256 of `SHA256SUMS` from the Package summary. After acceptance, use `gh` to verify the remote tag object and commit, the same draft ID, the manifest checksum and the full asset inventory with its checksums. Publish the verified draft in place with `gh api --method PATCH "repos/$repo/releases/$release_id" -F draft=false`.

For each new mobile release, increase Android's `versionCode` and iOS's `CFBundleVersion`
beyond the highest values already distributed for the same app identity. Set Android's
`sourceVersionCode` in `app/mobile/android/app/build.gradle.kts`. Keep the iOS build number
in sync across XcodeGen's `project.yml` and the main app, PacketTunnel and QuickControls Info.plist files.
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

- **Android bindings**: API 26 AAR, Java 17 (CI pins 17.0.21+100000002), and stable NDK r30 (complete source revision 30.0.16248370). The AAR contains ARM64, ARMv7, x86 and x86_64; this does not widen the two-ARM-ABI signed APK scope.
- **Android App** uses JDK 21, SDK 37 and Build Tools 37.0.0 with a minimum API level of 26. Configure the [NDK pinned for Rust](../scripts/android-rust-ndk.version) separately from the binding NDK.
- For local Android component builds, first run `node scripts/mobile-core/producer.mjs android` with explicit source, Go, gomobile, gobind, SDK, NDK, JDK, work and cache paths. Then run `node scripts/mobile-core/mobile-consumption.mjs materialize-android` to verify the component and receipt and write the App inputs. Hosted CI runs `node scripts/mobile-core/android-ci.mjs` to check source and tools and prepare empty work slots, then invokes the Node producer and consumer directly and rebuilds the component on every run.
- **iOS / iPadOS**: see [iOS source builds](ios-source-build.md) for the source entry, pinned Xcode/SDK, ARM64 device/simulator targets and personal signing requirements.

### Android signed-release builds from current source

To build a debug APK, run `node scripts/build-android-apk.mjs --debug --apk --target aarch64`. For interactive debugging, run `node scripts/build-android-apk.mjs --open` or open `app/mobile/android` in Android Studio and select the debug variant for your ABI. Gradle builds the native library with Cargo and the pinned NDK. The debug application ID is `com.polarisarch.polaris.debug`.

| ABI | Current source packaging name (not published inventory) |
|---|---|
| ARMv8 | `Polaris_<version>_arm64-v8a-android.apk` |
| ARMv7 | `Polaris_<version>_armeabi-v7a-android.apk` |
| ARMv8 + ARMv7 (universal; no x86) | `Polaris_<version>_universal-android.apk` |

`android.yml` builds three signed APKs in one Gradle invocation alongside the desktop builds. It waits for the desktop draft before uploading them.

```bash
ORG_GRADLE_PROJECT_polarisSplitApks=true node scripts/build-android-apk.mjs --apk --target aarch64 armv7 --ci
```

Gradle uses Cargo and the pinned NDK to compile each selected architecture, checks the JNI entry points and
stages the libraries for the packaging tasks. `arm64Release`, `armRelease` and `universalRelease`
share the two ARM libraries. Android Studio uses the same Gradle tasks. Every flavor uses
the full release profile, R8, resource shrinking and native library compression. Only copies of the
native libraries are stripped. The split APKs each contain one ARM ABI. The universal APK includes
both `arm64-v8a` and `armeabi-v7a`.
Debug development builds retain emulator ABIs. Each APK is checked for manifest versions/application ID,
its exact actual ABI set, each ELF's architecture/symbols/compression, R8 evidence, source AAR bytes and
the pinned official signing certificate. Missing signing credentials fail closed. Unsigned light risk-gate
APKs cannot be released. The combined manifest binds draft downloads to the Android job's fixed verified
SHA values; the full remote digest set is checked again immediately before publication.
GitHub Releases does not distribute iOS packages.

#### Per-platform resources and package verification

The [product configuration](../app/product.json) lists common entries in `bundle.resources`.
The native packagers append the matching `resources/<platform>/` directory so each installer carries its target platform's Core.
After preparing resources for all four platforms, run `node scripts/verify-packaging.mjs confs` to check
the product configuration, packaging matrix, resource mappings and source files.

`payload` verifies the Core in the relevant resource tree. `assets` checks release filenames and artifact requirements.
`inventory` checks the resource tree against an allow-list and rejects unregistered files. See `payloadAllowRules()` in `verify-packaging.mjs` for the reason behind each entry.

```bash
node scripts/verify-packaging.mjs inventory --label linux --static                      # derive from product config and the working tree
node scripts/verify-packaging.mjs inventory --label linux --root target/release/bundle  # check the staged DEB tree and AppDir
```

Keep rule-set documentation in `docs/` and bundle inputs in `resources/data/`. On Linux and macOS, the inventory
covers the resource payload trees. System libraries added by linuxdeploy fall outside its scope.
On Windows, `payload` and `inventory` check the Cargo staging tree. The formal workflow also runs
`windows-package-integrity.mjs assemble` to verify the file inventories and checksums of the final NSIS installer and portable ZIP.

## Continuous integration

Develop on `dev` and promote the accepted commit to `polaris-main`. Create release tags from accepted `polaris-main` commits.

- **`ci.yml`** checks formatting in both the root and Slint workspaces before running these checks in parallel.
  - `clippy (<os>)` runs with `-D warnings`. The Linux job also runs rustdoc and resolves the Cronet sources.
  - `cross-target clippy + android face` (Linux only): clippy for the four cross targets (Windows / macOS / Android / iOS), plus an NDK check of the Android application library and tests (`-p polaris --lib --tests`). Packages with C dependencies are exempt on some targets (see `scripts/cross-target-exempt.json`), so this job does not replace native tests.
  - `build + test (<os>)`: `cargo build` and `cargo test`. The macOS job also runs the iOS Swift host tests for VPN lifecycle, monitor sessions and QuickConnect receipts.

  Triggers and platforms:
  - Pushes to `dev` and `polaris-main` run Linux native lint and tests plus the cross-target clippy. The native DNS checks use the same App commit for development and released Core inputs. Translation-only pushes run formatting and language checks. Documentation-only pushes do not trigger CI.
  - Pushes to `work/**`, pull requests targeting `polaris-main`, merge queue checks, and releases run the full three-platform matrix. The release calls this workflow through `package.yml` and requires all three platforms to pass.
  - To verify native changes on a candidate already on `dev`, use `gh workflow run ci.yml --ref dev`. Add `-f os=windows-2025` or `-f os=macos-26` for a targeted check. Reuse completed verification on the same commit.

  Setting `clippy (<os>)` and `build + test (<os>)` for the three platforms, plus `cross-target clippy + android face`, as required checks is recommended.
- **`ui.yml`** checks shared brand artwork and third-party licenses, then tests the presentation
  models, desktop surface, update window and component interactions. Translation-only branch pushes check the native translation catalogs.
  The workflow runs on branch pushes, pull requests, merge queue checks, and manual runs. Package can also call it.
- **`release-risk.yml`** — release-risk gate: triggered on pull requests targeting `polaris-main`, the merge queue, and pushes to `polaris-main`; it classifies the changed paths inside a job and calls `package.yml` and `android.yml` only for affected platforms. Ordinary desktop and Android risk checks use light builds: installers/APKs are not uploaded or distributable.
  Manual risk checks compare the selected branch with `polaris-main` and run independently of packaging. Use Package’s `platform` input to diagnose a specific desktop installer.
  CI, Package, and Release Risk can run in parallel on the same commit.
  Use direct manual CI when controlled Core lifecycle evidence is required. Pass `preserve_run` to keep a manual run.
- **`package.yml`** fetches resources, compiles with Cargo, bundles the App and verifies the artifacts for Linux, Windows and both macOS architectures. Tags (`v*`), manual runs and calls from `release-risk.yml` can trigger it. Its built-in CI runs only for tags and `polaris-main`. The release profile produces distributable installers. The light profile checks only the packaging process. Tagged releases build desktop and Android packages in parallel, upload desktop assets to the draft before signed APKs, then verify the complete set before following the tag's publication intent.
- **`android.yml`** — call-only or manual: builds a release-profile APK and runs artifact-level checks; release calls produce three formally signed APKs.

Build the iOS / iPadOS App, PacketTunnel and Libbox component on a local Mac. See [iOS source builds](ios-source-build.md) for device and simulator builds and signing.

## Windows installer and portable build

The NSIS installer and portable ZIP launch the native App.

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
