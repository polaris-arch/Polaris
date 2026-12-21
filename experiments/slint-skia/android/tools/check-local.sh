#!/usr/bin/env bash
# Pure geometry and palette logic + Slint compiler smoke; never deploys.
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
: "${POLARIS_POC_REPO:?set to the Polaris checkout supplying P140 resolved tokens}"
: "${SLINT_VIEWER:?set to a verified slint-viewer 1.19.1 executable}"
rustc="${RUSTC:-rustc}"
out="$PWD/verification"
mkdir -p "$out"
export TMPDIR="$out"
"$rustc" --edition 2021 --crate-name polaris_application_ui --crate-type rlib \
    ../application-ui/src/lib.rs -o "$out/libpolaris_application_ui.rlib"
"$rustc" --edition 2024 --test --crate-name geometry src/lib.rs \
    --extern polaris_application_ui="$out/libpolaris_application_ui.rlib" -o "$out/geometry-tests"
"$out/geometry-tests"
"$rustc" --edition 2024 --test --crate-name palette src/palette.rs -o "$out/palette-tests"
"$out/palette-tests"
# The stand-in only materializes the production palette. The real pinned
# Slint viewer below compiles its result; this script never cross-compiles JNI.
printf '%s\n' 'pub fn compile(_: impl AsRef<std::path::Path>) -> Result<(), std::io::Error> { Ok(()) }' > "$out/slint_build_standin.rs"
"$rustc" --edition 2024 --crate-name slint_build --crate-type rlib "$out/slint_build_standin.rs" -o "$out/libslint_build.rlib"
"$rustc" --edition 2024 build.rs --extern slint_build="$out/libslint_build.rlib" -o "$out/render-palette"
CARGO_CFG_TARGET_OS=android OUT_DIR="$out" "$out/render-palette"
if grep -n '@[LD]:' "$out/fold_probe.slint"; then
    echo "Unresolved P140 palette marker" >&2
    exit 1
fi
XDG_CACHE_HOME="$out" "$SLINT_VIEWER" --edition 1.19 --check "$out/fold_probe.slint"
