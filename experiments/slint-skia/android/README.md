# Polaris Android Slint + Skia fold probe

Isolated app ID `org.polaris.slintfold`, based on Polaris dev
`1964c385bdae9e1d159bddef2051531254289c12`. Android min API 26, compile/target
API 37. No permissions for networking, VPN, user configuration, or integration
with the installed Polaris app. The existing `PolarisVpnService` is not
replaced or started. This fold/editor surface is unbound to the product Core. Skia is the Android Slint 1.19.1 NativeActivity path.

The NativeActivity subclass reads Jetpack WindowManager folding features and
Android insets from the actual window. A window stamp and observation generation
retire stale features on window, rotation, or display changes. Opaque hinges
avoid overlap; nonopaque, non-separating creases do not split the pane. Insets
are projected from the window into the actual native content frame (captured
before Slint adds its own IME proxy); an already-resized surface does not
subtract the keyboard again. The Activity publishes an immutable, bounded JNI snapshot only when its data
changes and wakes the owning Rust event loop. The Slint 1.19.1 official
`init_with_event_listener` callback reads the current Activity on the native
thread after Slint handles a native surface event. It rejects invalid geometry
and mismatched Skia surface sizes before converting physical to logical units.
There is no repeated JNI timer and no Android access to the Slint handle.
The input uses Slint’s Android IME integration, and stays instantiated while
layout changes. Theme values are generated from the checkout’s existing
P140-resolved token file, not tracked twice. Sample strings are test fixtures;
full localization, keyboard RTL behavior and TalkBack are not claimed.

## Safe scrollport, not a chrome receipt

The synchronized probe now passes its single safe logical scrollport through
the shared `polaris_application_ui::mobile_chrome` geometry contract before
updating its existing Slint properties. It distinguishes a current window
with no usable pane from a missing/mismatched or malformed snapshot. It does
not change fold selection, editor placement, tokens, or create navigation
or a backdrop. Android wire v1 merges system bars, cutout and IME into the
avoidance rectangle. Those offsets are not evidence of a measured upper or
lower cover over this scrollport, which already excludes them. There are
no fade strips to forward.

For the shipped Android App, `MainActivity.kt::publishFoldViewport` and
`safeAreaScript` currently publish native frame/fold and inset facts to the
Web renderer. `ui/src/mobile/MobileShell.tsx` owns the actual laid-out app
scrollport, nav dock, pending region and floating controls; these are not
contained in the native frame or the probe's merged insets. A future real
Slint mobile shell must publish the app-owned measured dock/target bounds
and current scrollport after layout. The native window geometry owner must
provide separate current, surface-relative system-bar coverage for any
verified overlap without confusing an IME resize or crease with chrome.
Until those owners meet in the same coordinate space, keep covers absent;
do not derive them from the safe rectangle.

## Native window observer receipt

The existing Java Activity publishes its real observer generation and
Activity-local publication sequence in the same immutable array as the
measurement (v2 envelope, unchanged v1 geometry payload). The JNI wake still
conveys no state: Rust reads only that Activity's current atomic array. The
existing safe-scrollport consumer rejects older publications even when sizes
match, treats an empty payload as retirement/unavailable, and can retry the
same measurement after Slint updates its size/scale. A replaced observer with
identical geometry is still a separate receipt. This generation identifies the
Activity's window observer, not the identity of an individual renderer
surface that may be recreated without changing observer geometry.

The fold and pane-selection code did not change. This publication is still
not product navigation: FoldProbe has no measured dock, five tab hit boxes,
page action/FAB or system-bar overlap. The product shell needs to report its
actual post-layout positions against a current surface generation before
feeding the shared foreground. In particular the App's narrow trifold
browser receipt has uneven, wrapped tap boxes; no axis/equal-size
reconstruction belongs in the adapter. Insets or IME shrink cannot supply
a chrome rectangle. UIKit retains its own controls and has a separate epoch.

## What has been verified

- Local standalone geometry tests (7), wake ownership tests (2), typed scrollport tests (4), stamped observer receipt tests (4), and palette tests (2).
- Pinned Slint Viewer v1.19.1 compiles the token-materialized UI.
- Any headless screenshots in `verification/` use injected viewport data and
  a desktop renderer; they are not Android/Skia hardware, fold, or IME evidence.
- Android Gradle packaging, JNI target link, launch, actual hinges, system
  IME, TalkBack and power behavior require an Android build and device run;
  they were not verified in this cloud runtime.

Reproduce the pure local checks with Rust 1.100.1 and verified
`slint-viewer` 1.19.1 (no Android dependency downloads or installs):

```sh
POLARIS_POC_REPO=/absolute/path/to/Polaris \
SLINT_VIEWER=/absolute/path/to/slint-viewer tools/check-local.sh
```

## Android build and evidence gate

On an Android-capable builder with JDK 21, standalone Gradle 9.9.3,
SDK 37, NDK r30 `30.0.16248370`, Rust 1.100.1 with `aarch64-linux-android`, and
cargo-ndk supporting `--link-libcxx-shared`:

```sh
export POLARIS_POC_REPO=/absolute/path/to/Polaris
export ANDROID_HOME=/absolute/path/to/Android/Sdk
tools/build-debug.sh
```

This is a separate debug APK; the commands do not sign for release or install
anything, and no host Gradle files or wrappers are consumed from the old App.
Only the existing P140 palette is read from the checkout. Cargo's first build still needs dependency resolution and lockfile
provenance. Before claiming a build pass, inspect the APK for minSdk 26,
the NativeActivity name, and both the ARM64 Slint library and its C++ shared
runtime. Check exported `ANativeActivity_onCreate` and
`Java_org_polaris_slintfold_FoldProbeActivity_viewportChanged` in the Slint
library. Verify the package contains no background services or production
permission declarations. Do not count a debug APK build as native-device acceptance.

With an explicitly selected Android device/emulator, compare these cases:
ordinary phone portrait/landscape and software split without a hinge;
physical fold book/tabletop and continuous crease; gesture versus button
navigation; system keyboard on/off while editing Persian and mixed Latin/IP
text; return from background; dark preview and TalkBack focus order. Compare
both native window/fold bounds and visible surface coordinates. Confirm text
and focus survive same-activity geometry changes and that closed/replaced
activities cannot deliver obsolete fold geometry. Use the native read-only
geometries, not manually injected viewport values, for the acceptance run.

The EventLoop bridge has no periodic wake; Android traversal still observes
window geometry, so power behavior must be measured on-device rather than
inferred. This prototype chooses the largest safe pane, breaking ties on
physical top/left. A full P140 editor still needs trigger-pane placement and
rotation-state acceptance. See [SYSTEM-BOUNDARY.md](SYSTEM-BOUNDARY.md) for
the independent Kotlin system host and migration gates.

References: [Slint Android](https://docs.slint.dev/latest/docs/slint/guide/platforms/mobile/android/),
[Android WindowManager](https://developer.android.com/jetpack/androidx/releases/window),
[cargo-ndk](https://github.com/bbqsrc/cargo-ndk).
