#!/usr/bin/env bash
# Compile the production policy sources and plain JVM acceptance suite; no Android SDK or service.
set -euo pipefail
cd -- "$(dirname -- "$0")/.."
compiler=${KOTLINC:-kotlinc}
java=${JAVA:-java}
out=$(mktemp -d "${TMPDIR:-/tmp}/polaris-android-system.XXXXXXXX")
trap 'rm -rf -- "$out"' EXIT
"$compiler" -Werror -jvm-target 17 \
    system-boundary/src/main/kotlin/org/polaris/android/system/*.kt \
    system-boundary/src/test/kotlin/org/polaris/android/system/*.kt \
    -include-runtime -d "$out/system-boundary-tests.jar"
"$java" -jar "$out/system-boundary-tests.jar"
