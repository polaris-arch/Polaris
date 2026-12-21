#!/usr/bin/env python3
"""Render bounded synthetic topology variants with the pinned Slint viewer."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

BASE = Path(__file__).resolve().parent
# These are app window widths; the chart itself gets the smaller usable pane.
VARIANTS = (
    ("390-inline-reference-zh", 390, 420, 0, False, False, "live"),
    ("390-detail-zh", 390, 420, 0, False, True, "live"),
    ("340-detail-fa-dark", 340, 380, 4, True, True, "live"),
    ("510-short-ru", 510, 245, 3, False, True, "live"),
    ("390-saved-not-ready", 390, 420, 0, False, True, "loading"),
    ("390-confirmed-empty", 390, 420, 0, False, True, "empty"),
    ("390-confirmed-no-match", 390, 420, 0, False, True, "no-match"),
    ("390-stopped", 390, 420, 0, False, True, "stopped"),
    ("390-private-hidden", 390, 420, 0, False, True, "hidden"),
)


def capture(viewer, out, wrapper, name, size):
    dest = out / f"{name}.png"
    cmd = [viewer, "--edition", "1.19", "--size", f"{size[0]}x{size[1]}", "--screenshot"]
    subprocess.run([*cmd, str(dest), str(wrapper)], check=True)
    actual = dest.read_bytes()
    assert actual[:8] == b"\x89PNG\r\n\x1a\n", name
    assert struct.unpack(">II", actual[16:24]) == tuple(size), name
    with tempfile.TemporaryDirectory() as second_dir:
        second = Path(second_dir) / "check.png"
        subprocess.run([*cmd, str(second), str(wrapper)], check=True)
        assert second.read_bytes() == actual, f"A/A mismatch: {name}"
    return hashlib.sha256(actual).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--viewer", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    viewer = str(args.viewer.resolve())
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    assert subprocess.check_output([viewer, "--version"], text=True).strip() == "slint-viewer 1.19.1"
    subprocess.run([viewer, "--edition", "1.19", "--check", str(BASE / "fixture.slint")], check=True)
    samples = []
    with tempfile.TemporaryDirectory(dir=out) as scratch:
        scratch = Path(scratch)
        source = Path(os.path.relpath(BASE / "fixture.slint", scratch)).as_posix()
        for name, width, height, locale, dark, improved, phase in VARIANTS:
            wrap = scratch / "wrapper.slint"
            props = [f"width: {width}px;", f"height: {height}px;"]
            if locale:
                props.append(f"locale: {locale};")
            if dark:
                props.append("dark: true;")
            if not improved:
                props.append("improved: false;")
            if phase != "live":
                props.append(f"phase: {phase};")
            if name == "510-short-ru":
                # Production candidate starts collapsed; separate tests expand.
                props.append('selected-id: "";')
            wrap.write_text(
                'import { TopologyStudy } from ' + json.dumps(source) + ';\n'
                "export component Snapshot inherits TopologyStudy {\n"
                + "\n".join(props) + "\n}\n",
                encoding="utf-8",
            )
            digest = capture(viewer, out, wrap, name, (width, height))
            samples.append(dict(name=name, width=width, height=height, locale=locale, dark=dark,
                                improved=improved, phase=phase, sha256=digest))
    if len({row["sha256"] for row in samples}) != len(samples):
        raise SystemExit("rendered variants should visibly differ")
    result = {"mode": "synthetic_slint_only", "viewer": "1.19.1", "same_engine_aa": True,
              "p140_parity": False, "native_acceptance": False, "samples": samples}
    (out / "receipt.json").write_text(json.dumps(result, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"{len(samples)}/{len(VARIANTS)} renders size-checked, distinct, and byte-identical per A/A")


if __name__ == "__main__":
    main()
