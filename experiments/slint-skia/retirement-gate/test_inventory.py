"""Deterministic fixture and exit-contract checks."""
import contextlib
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

import inventory as gate


class RetirementInventoryTests(unittest.TestCase):
    def build_fixture(self, values):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)

        def git(*args):
            return subprocess.run(
                ["git", "-C", str(root), "-c", "core.hooksPath=/dev/null", *args], check=True, capture_output=True,
                text=True, timeout=20
            ).stdout.strip()

        git("init", "-q")
        for name, content in values.items():
            p = root / name
            p.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(content, bytes):
                p.write_bytes(content)
            else:
                p.write_text(content, encoding="utf-8")
        git("add", ".")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
            "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")
        return root, git("rev-parse", "HEAD")

    def invoke(self, root, *args):
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = gate.main(["--repo", str(root), "--ref", "HEAD", "--json", *args])
        return rc, json.loads(buf.getvalue())

    def test_product_surfaces_block_and_tests_archives_do_not(self):
        root, revision = self.build_fixture({
            ".github/workflows/package.yml": 'steps:\n  - run: pnpm tauri build',
            "src-tauri/tauri.conf.json": '{"frontendDist": "../ui/dist","installerHooks":"nsis-hooks.nsh"}',
            "crates/link/Cargo.toml": 'desktop = { package = "tauri", version = "2" }',
            "src-tauri/src/lib.rs": '#[tauri::command]\nfn ready(_: AppHandle) {}',
            "ui/src/main.ts": 'import {api} from "@/ipc/api-client";\nipc.invoke("example")',
            "ui/tray.html": '<html></html>',
            "src-tauri/gen/android/Main.kt": 'import app.tauri.Activity\nclass App: TauriActivity()',
            "src-tauri/gen/apple/Scene.swift": 'import WebKit\nlet shell: WKWebView;',
            "experiments/slint-skia/native-app/src/lib.rs": 'use tauri::State;',
            "src-tauri/gen/android/app/src/androidTest/Probe.kt": "import app.tauri.Activity",
            "ui/src/main.browser.test.ts": 'import "@tauri-apps/api/mocks"',
            "vendor/tauri/src/lib.rs": 'use tauri::State;',
            "docs/design/tauri.md": 'Retired HTML experiment',
            "tests/copies/ui/tray.html": '<html>legacy fixture</html>',
        })
        status, result = self.invoke(root)
        self.assertEqual(status, 0)
        self.assertEqual(result["commit"], revision)
        self.assertEqual(result["status"], "legacy-consumers-remain")
        self.assertTrue(gate.BLOCKING <= result["scope_file_counts"].keys())
        self.assertEqual(result["scope_file_counts"]["test-fixture"], 2)
        self.assertEqual(result["scope_file_counts"]["third-party-reference"], 1)
        self.assertIn("generated packages", result["not_inspected"])
        self.assertEqual(self.invoke(root, "--retirement-gate")[0], 2)

    def test_candidate_indirect_legacy_path_does_not_disappear(self):
        root, _ = self.build_fixture({
            "experiments/slint-skia/native-app/Cargo.toml":
                'polaris = { path = "../../../src-tauri", features = ["slint-desktop-host"] }',
        })
        rc, result = self.invoke(root, "--retirement-gate")
        self.assertEqual(rc, 2)
        self.assertEqual(result["blocking_references"], 1)
        self.assertEqual(result["references"][0]["rule"], "legacy-host-path-dependency")
        self.assertEqual(result["references"][0]["scope"], "candidate-integration")

    def test_clean_source_never_approves_retirement(self):
        root, _ = self.build_fixture({
            "docs/design/notes.rs": "use tauri::State;",
            "src/main.rs": "fn main() {}",
            "src-tauri/src/lib.rs": "// use tauri::AppHandle;\nfn demo() {}",
        })
        status, result = self.invoke(root, "--retirement-gate")
        self.assertEqual(status, 2)
        self.assertEqual(result["status"], gate.REVIEW)
        self.assertEqual(result["blocking_references"], 0)
        self.assertEqual(result["scope_file_counts"], {"documentation-archive": 1})

    def test_retired_authored_brand_paths_are_tracked_without_content_reads(self):
        retained = {
            "assets/branding/polaris-logo.svg": b"<svg/>",
            "assets/branding/tray/tray-star-filled.svg": b"<svg/>",
            "src-tauri/icons/tray-on-black.png": b"\x89PNG\x00",
            "docs/src-tauri/icons/polaris-logo.svg": b"<svg/>",
        }
        old = {
            "ui/public/polaris-logo.svg",
            "src-tauri/icons/polaris-logo.svg",
            *(f"src-tauri/icons/tray-star-{state}.svg"
              for state in ("connecting", "error", "filled", "outline")),
        }
        clean, _ = self.build_fixture(retained)
        rc, result = self.invoke(clean, "--retirement-gate")
        self.assertEqual((rc, result["status"]), (2, gate.REVIEW))
        self.assertEqual(result["blocking_references"], 0)

        restored, _ = self.build_fixture({
            **retained,
            **dict.fromkeys(old, b"\xff\x00"),
        })
        rc, result = self.invoke(restored, "--retirement-gate")
        self.assertEqual((rc, result["status"]), (2, "legacy-consumers-remain"))
        self.assertEqual(result["blocking_references"], len(old))
        self.assertEqual(result["unresolved"], [])
        self.assertEqual({row["path"] for row in result["references"]}, old)
        for row in result["references"]:
            self.assertEqual(row["rule"], "retired-authored-brand-path")
            self.assertEqual(row["scope"], "installed-assets")
            self.assertEqual(row["lines"], [])

    def test_implicit_tauri_plists_are_not_invisible_to_the_inventory(self):
        implicit = {
            "src-tauri/Info.plist",
            "src-tauri/Info.ios.plist",
            "src-tauri/gen/apple/ExportOptions.plist",
        }
        root, _ = self.build_fixture({
            **dict.fromkeys(implicit, "<plist><dict/></plist>"),
            "packaging/macos-metadata/Info.macos.plist": "<plist><dict/></plist>",
            "src-tauri/gen/apple/polaris_iOS/Info.plist": "<plist><dict/></plist>",
            "tests/snapshots/src-tauri/gen/apple/ExportOptions.plist": "<plist><dict/></plist>",
        })
        rc, result = self.invoke(root, "--retirement-gate")
        self.assertEqual((rc, result["status"]), (2, "legacy-consumers-remain"))
        self.assertEqual(result["blocking_references"], len(implicit))
        self.assertEqual({row["path"] for row in result["references"]}, implicit)
        self.assertEqual(result["unresolved"], [])
        for row in result["references"]:
            self.assertEqual(row["rule"], "implicit-tauri-plist-input")
            self.assertEqual(row["scope"], "installed-assets")
            self.assertEqual(row["lines"], [])

    def test_incomplete_text_is_not_silently_ignored(self):
        root, _ = self.build_fixture({"src-tauri/src/lib.rs": b"\xff\x00\xee"})
        status, result = self.invoke(root)
        self.assertEqual(status, 3)
        self.assertEqual(result["status"], "inventory-incomplete")
        self.assertEqual(result["unresolved"][0]["reason"], "expected-utf8-text")

    def test_checked_commit_not_workspace_and_duplicate_report_stable(self):
        root, _ = self.build_fixture({
            "ui/src/app.ts": 'import "@tauri-apps/api/core";',
            "ui/src/copy.ts": 'import "@tauri-apps/api/core";',
        })
        (root / "ui/src/app.ts").write_text("// uncommitted", encoding="utf-8")
        (root / "ui/src/not-tracked.ts").write_text("import '@tauri-apps/api/core'", encoding="utf-8")
        a = self.invoke(root)[1]
        self.assertEqual(a, self.invoke(root)[1])
        self.assertEqual({r["path"] for r in a["references"]}, {"ui/src/app.ts", "ui/src/copy.ts"})


if __name__ == "__main__":
    unittest.main()
