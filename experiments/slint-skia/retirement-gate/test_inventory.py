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
