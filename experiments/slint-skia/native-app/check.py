#!/usr/bin/env python3
"""Check the isolated native-app with the production vendor map, not distribution."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib


def check(native: Path, *, offline: bool, resolve_only: bool, test_lifecycle: bool) -> int:
    native = native.resolve()
    repo = native.parents[2]
    patches = tomllib.loads((repo / "Cargo.toml").read_text())["patch"]["crates-io"]
    lock = tomllib.loads((native / "Cargo.lock").read_text())["package"]
    # Slint's build-time compiler enables into/mul/add variants of this proc
    # macro. The production-only Syn3-patched implementation doesn't compile
    # those variants. Use the same released macro version, still on Syn2, only
    # in this isolated workspace. Do not weaken any production crate pin.
    exception = "derive_more-impl"
    exception_path = repo / patches[exception]["path"] / "Cargo.toml"
    exception_version = tomllib.loads(exception_path.read_text())["package"]["version"]
    if not any(
        package["name"] == exception
        and package["version"] == exception_version
        and package.get("source", "").startswith("registry+")
        and "checksum" in package
        for package in lock
    ):
        raise ValueError("native lock must select the same-version registry derive_more-impl")

    # Assert the core desktop app pins before asking Cargo to proceed, so a
    # standalone invocation cannot silently swap to released plugins or Tokio.
    for name in ("tauri", "tauri-plugin-single-instance", "tauri-plugin-notification", "tokio", "zbus"):
        vendor = repo / patches[name]["path"] / "Cargo.toml"
        version = tomllib.loads(vendor.read_text())["package"]["version"]
        if not any(p["name"] == name and p["version"] == version and "source" not in p for p in lock):
            raise ValueError(f"native lock missing {name} {version} from the repo")

    with tempfile.TemporaryDirectory(prefix="polaris-native-patches-") as temporary:
        config = Path(temporary) / "cargo.toml"
        with config.open("w") as text:
            print("[patch.crates-io]", file=text)
            for name, value in patches.items():
                if name == exception:
                    continue
                if set(value) != {"path"}:
                    raise ValueError(f"unexpected root patch syntax for {name}")
                path = (repo / value["path"]).resolve()
                if not path.is_relative_to(repo):
                    raise ValueError(f"root patch for {name} is outside the repo")
                print(f'{json.dumps(name)} = {{ path = {json.dumps(os.fspath(path))} }}', file=text)
        command = [
            "cargo",
            "tree" if resolve_only else "test" if test_lifecycle else "check",
            "--locked",
            "--config", os.fspath(config),
            "--manifest-path", os.fspath(native / "Cargo.toml"),
        ]
        if resolve_only:
            command.extend(("--depth", "0"))
        if offline:
            command.append("--offline")
        if test_lifecycle:
            command.extend(("--bin", "polaris-slint-native-app", "--", "dashboard_window::tests", "--test-threads=1"))
        return subprocess.run(command, cwd=repo, check=False).returncode


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest-dir", type=Path, default=Path(__file__).parent)
    parser.add_argument("--offline", action="store_true")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--resolve-only", action="store_true")
    mode.add_argument("--test-lifecycle", action="store_true")
    opts = parser.parse_args()
    raise SystemExit(
        check(
            opts.manifest_dir,
            offline=opts.offline,
            resolve_only=opts.resolve_only,
            test_lifecycle=opts.test_lifecycle,
        )
    )
