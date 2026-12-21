"""Reproducible local headless rendering matrix; not a P140 or device gate."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

parser = argparse.ArgumentParser()
parser.add_argument("--viewer", required=True, type=Path)
parser.add_argument("--output", required=True, type=Path)
parser.add_argument("--additional-adaptive", action="store_true",
                    help="Also render 390px phone portrait and short 923px landscape")
args = parser.parse_args()
base = Path(__file__).resolve().parents[1]
out = args.output.resolve()
out.mkdir(parents=True, exist_ok=True)
version = subprocess.check_output([args.viewer, "--version"], text=True).strip()
if version != "slint-viewer 1.19.1":
    raise SystemExit(f"wrong viewer: {version}")
subprocess.run(["python3", base / "tool/prepare-ui.py", "--check"], check=True)
env = dict(os.environ, XDG_CACHE_HOME=str(out / "font-cache"))
(out / "font-cache").mkdir(exist_ok=True)
fixture = json.loads((base / "fixtures/dashboard-light.json").read_text())
languages = ("zh-CN", "en-US", "zh-TW", "ru", "fa")
sizes = [(448, 515), (768, 550), (1060, 630)]
if args.additional_adaptive:
    sizes += [(390, 844), (923, 390)]

def render(source, path, expected):
    subprocess.run([args.viewer, "--edition", "1.19", "--screenshot", path, source],
                   check=True, env=env, timeout=20)
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n" or struct.unpack(">II", data[16:24]) != expected:
        raise ValueError(f"unexpected dimensions: {path.name}")
    return hashlib.sha256(data).hexdigest()

results = []
with tempfile.TemporaryDirectory(prefix=".matrix-", dir=base / "ui") as work:
    source = Path(work) / "capture.slint"
    for idx, lang in enumerate(languages):
        for dark in (False, True):
            for w, h in sizes:
                props = dict(fixture, language=idx, dark=dark)
                head = 'import { Dashboard } from "../dashboard.slint";\nexport component MatrixCapture inherits Dashboard {\n'
                props = "".join(f"    {k}: {json.dumps(v, ensure_ascii=False)};\n" for k, v in props.items()
                                if (k, v) != ("language", 0))
                source.write_text(f"{head}    width: {w}px;\n    height: {h}px;\n{props}}}\n")
                name = f'{lang}-{"dark" if dark else "light"}-{w}x{h}.png'
                path = out / name
                digest = render(source, path, (w, h))
                # Same-engine A/A only. Do not substitute for App-to-P140.
                again = out / "aa-check.png"
                if render(source, again, (w, h)) != digest:
                    raise ValueError(f"headless repeat differed: {name}")
                again.unlink()
                results.append({"locale":lang,"dark":dark,"width":w,"height":h,"sha256":digest,"file":name,"aa":"equal"})

receipt = {
    "engine": version, "mode": "headless_fixture", "p140Parity": False,
    "nativeWindowAcceptance": False, "results": results,
}
(out / "receipt.json").write_text(json.dumps(receipt, ensure_ascii=False, indent=2) + "\n")
print(f"{len(results)}/{len(sizes)*len(languages)*2} renders at expected size and pairwise repeatable")
