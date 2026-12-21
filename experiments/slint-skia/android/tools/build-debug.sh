#!/usr/bin/env bash
# An APK-only target for an isolated Android builder. No install/release step.
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
: "${POLARIS_POC_REPO:=$(cd ../../.. && pwd)}"
: "${ANDROID_HOME:?	set ANDROID_HOME to an SDK with android-37 and side-by-side NDK r30}"
ndk_version=30.0.16248370
export POLARIS_POC_REPO
export ANDROID_NDK_HOME="${ANDROID_HOME}/ndk/$ndk_version"
export ANDROID_NDK_ROOT="$ANDROID_NDK_HOME"
export CARGO_NDK_ANDROID_PLATFORM=26
gradle=${GRADLE:-gradle}
cargo=${CARGO:-cargo}
if [[ ! -f "$ANDROID_HOME/platforms/android-37/android.jar" ||
      ! -f "$ANDROID_NDK_HOME/source.properties" ]]; then
    echo "Android SDK 37 or pinned NDK $ndk_version missing" >&2
    exit 1
fi
command -v "$gradle" >/dev/null || { echo "Standalone Gradle 9.9.3 required" >&2; exit 1; }
command -v "$cargo" >/dev/null || { echo "Rust and cargo-ndk required" >&2; exit 1; }
test -f "$POLARIS_POC_REPO/ui/src/styles/tokens.resolved.css"
"$cargo" ndk -t arm64-v8a -p 26 --link-libcxx-shared \
    -o "$PWD/app/build/generated/native-jni" build --lib --release
"$gradle" -p "$PWD" :app:assembleDebug
apk="$PWD/app/build/outputs/apk/debug/app-debug.apk"
test -f "$apk"
printf 'Isolated APK (not installed): %s\n' "$apk"
