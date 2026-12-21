#!/usr/bin/env bash
# The same local checks can be invoked by CI without a display, app profile or device.
set -euo pipefail
if [[ $# != 2 ]]; then
  printf 'usage: %s SLINT_VIEWER_1_19_1 OUTPUT_DIR\n' "$0" >&2
  exit 2
fi
here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
base="$(dirname "$here")"
out="$2"
mkdir -p -- "$out"
cargo test --locked --manifest-path "$base/application-ui/Cargo.toml" | tee "$out/rust-state.log"
cargo test --locked --manifest-path "$base/ui-interaction/Cargo.toml" -- --test-threads=1 | tee "$out/slint-gestures.log"
python3 "$here/verify-ui.py" --viewer "$1" --output "$out/visuals"
