#!/usr/bin/env python3
"""Read-only inventory of legacy Tauri consumers at an exact Git commit."""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
import json
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys


BASELINE = "1964c385bdae9e1d159bddef2051531254289c12"
TEXT_LIMIT = 2 * 1024 * 1024
TEXT_SUFFIXES = {
    ".rs", ".toml", ".lock", ".ts", ".tsx", ".js", ".mjs", ".cjs", ".json",
    ".yaml", ".yml", ".html", ".swift", ".kt", ".java", ".gradle", ".kts",
    ".xml", ".plist", ".pbxproj", ".entitlements", ".sh", ".py", ".nsi",
    ".nsh", ".md", ".txt", ".version",
}
BLOCKING = frozenset({
    "build-release", "dependencies", "rust-host", "ui-runtime",
    "android-bridge", "apple-bridge", "installed-assets", "candidate-integration",
})
REVIEW = "required-independent-review"


@dataclass(frozen=True)
class Rule:
    name: str
    group: str
    path: str
    content: str | None = None


RULES = (
    Rule("legacy-build-config", "build-release",
         r"(^|/)(?:tauri(?:\.[\w-]+)?\.conf\.(?:json5?|toml)|tauri-cli\.version)$"),
    Rule("legacy-build-command", "build-release", r"(^\.github/|^scripts/|(?:^|/)(?:package\.json|Makefile)$)",
         r"(?:@tauri-apps/cli\b|\b(?:cargo|pnpm|yarn|npm(?:\s+run)?)\s+tauri\b|"
         r"\bcargo-tauri\b|\btauri-action\b|tauri[.\w-]*\.conf\.(?:json5?|toml))"),
    Rule("rust-tauri-dependency", "dependencies", r"(?:^|/)(?:Cargo\.toml|Cargo\.lock)$",
         r"(?:^[\s\"']*(?:tauri(?:-[\w-]+)?|wry|tao)[\"']?\s*=|"
         r"\b(?:name|package)\s*=\s*['\"](?:tauri(?:-[\w-]+)?|wry|tao)['\"]|"
         r"tauri(?:-runtime(?:-wry)?|-build|-plugin-[\w-]+)?/[\w-]+)"),
    Rule("legacy-host-path-dependency", "dependencies", r"^(?!src-tauri/)(?:.*/)?Cargo\.toml$",
         r"\bpath\s*=\s*[\x22\x27](?:[^\x27\x22]*/)?src-tauri/?[\x22\x27]"
         r"|(?:^|[\s,\[])[\x22\x27]slint-desktop-host[\x22\x27]"),
    Rule("js-tauri-dependency", "dependencies", r"(?:^|/)(?:package\.json|pnpm-lock\.yaml|package-lock\.json)$",
         r"@tauri-apps/[\w-]+"),
    Rule("legacy-rust-host", "rust-host", r"\.rs$",
         r"(?:\b(?:tauri|tauri_build|tauri_plugin_[a-z0-9_]+)::|"
         r"^\s*use\s+(?:tauri(?:_plugin_[a-z0-9_]+)?|wry|tao)\b|"
         r"\b(?:WebviewWindow(?:Builder)?|generate_handler|generate_context|"
         r"register_asynchronous_uri_scheme_protocol)(?:\b|!))"),
    Rule("legacy-ui-transport", "ui-runtime", r"^ui/src/.*\.(?:tsx?|[cm]?js)$",
         r"(?:@tauri-apps/[\w/-]+|__TAURI(?:_INTERNALS__|__)|"
         r"\b(?:tauriInvoke|tauriListen|getCurrentWebviewWindow|addPluginListener)\b|"
         r"plugin:[\w-]+\|[\w-]+)"),
    Rule("legacy-ui-command-or-event", "ui-runtime", r"^ui/src/.*\.(?:tsx?|[cm]?js)$",
         r"(?:\b(?:ipc\.(?:invoke|listen)|invokeSingleton|tauriInvoke|tauriListen)\s*"
         r"(?:<[\w\s,:|&\[\]<>]+>)?\s*\(|"
         r"\bfrom\s*[\x22\x27](?:@/|(?:\.\.?/)+)ipc(?:[/\x22\x27]))"),
    Rule("legacy-rust-command-event", "rust-host", r"^src-tauri/.*\.rs$",
         r"(?:#\s*\[\s*tauri\s*::\s*command\b|\.invoke_handler\s*\(|"
         r"\b(?:tauri::)?(?:Emitter|AppHandle|WebviewWindow)\b|\b(?:emit_to|emit_filter)\s*\()"),
    Rule("android-host-bridge", "android-bridge", r"(?:/android/|\.android\.)",
         r"(?:app\.tauri\b|org\.(?:tauri|wry)\b|\b(?:TauriActivity|TauriPlugin|"
         r"RustWebView|WryActivity)\b|tauri\.properties|tauri\.build\.gradle)"),
    Rule("apple-host-bridge", "apple-bridge", r"(?:/apple/|(?:^|/)tauri-plugin-polaris-ios/|\.ios\.)",
         r"(?:\b(?:tauri|tauri_plugin_[a-z0-9_]+)::|\bPluginHandle\b|\bimport\s+Tauri\b|"
         r"\bWKWebView\b|(?:tauri|wry)[_ -](?:build|plugin|webview|class)|tauri[.\w-]*\.conf\.)"),
    # These former exclusive leaves must not reappear even without a live
    # reference. Match tracked paths, not SVG text; shared vectors and the
    # still-live raster tray icons intentionally lie outside this rule.
    Rule("retired-authored-brand-path", "installed-assets",
         r"^(?:ui/public/polaris-logo\.svg|src-tauri/icons/(?:polaris-logo|"
         r"tray-star-(?:connecting|error|filled|outline))\.svg)$"),
    # The pinned Tauri CLI merges these locations even without config keys.
    # Keep the CLI inputs visible until the corresponding host is retired.
    Rule("implicit-tauri-plist-input", "installed-assets",
         r"^src-tauri/(?:Info(?:\.ios)?\.plist|gen/apple/ExportOptions\.plist)$"),
    Rule("web-bundle-entry", "installed-assets",
         r"^(?:ui/(?:index|tray|update-popup|mobile)\.html|src-tauri/capabilities/[^/]+\.json)$"),
    Rule("runtime-web-asset-loader", "installed-assets",
         r"(^|/)(?:tauri(?:\.[\w-]+)?\.conf\.[\w]+|vite\.config\.[\w]+|verify-packaging\.mjs|local-package\.mjs)$",
         r'(?:frontendDist|beforeBuildCommand|WebviewInstallMode|libwebkit2gtk|libjavascriptcoregtk|'
         r'WebView2|[\'"](?:index|tray|update-popup|mobile)\.html[\'"]|'
         r'\bcore-manifest\.json\b|resources/(?:data|dashboard)/|installerHooks|'
         r'postInstallScript|preRemoveScript|\.lproj/InfoPlist\.strings)'),
    Rule("installed-native-package-hook", "installed-assets",
         r"^src-tauri/(?:nsis-[\w-]+\.(?:nsi|nsh)|linux/[^/]*(?:postinst|prerm|\.policy|\.appdata\.xml))$"),
)
COMPILED = [(rule, re.compile(rule.path, re.IGNORECASE),
             re.compile(rule.content, re.IGNORECASE) if rule.content else None) for rule in RULES]
COMMENT = re.compile(r"^\s*(?://|/\*|\*|<!--|--\s|#(?!\[|!))")
TEST = re.compile(
    r"(?:^|/)(?:tests?|__tests__|androidTest[^/]*|test-support|fixtures?|test-fixtures|examples|benches|testdata)(?:/|$)"
    r"|(?:\.(?:test|spec|test-support|fixture)(?:\.|$)|(?:^|/)(?:.+_tests?|test_.+)\.rs$)"
)


def disposition(path: str, family: str) -> str:
    """Explicit scope precedence; package-looking fixtures never pass as product."""
    if path.startswith("vendor/"):
        return "third-party-reference"
    if (path.startswith(("docs/", ".agents/", ".codex/", ".claude/", "design/", "archive/"))
            or PurePosixPath(path).suffix == ".md"):
        return "documentation-archive"
    if path == "scripts/capture-screenshots.mjs" or TEST.search(path):
        return "test-fixture"
    if path.startswith("experiments/slint-skia/"):
        if path.startswith(("experiments/slint-skia/tool/", "experiments/slint-skia/mcp-fixture/",
                            "experiments/slint-skia/ui-interaction/", "experiments/slint-skia/retirement-gate/")):
            return "experimental-reference"
        return "candidate-integration"
    if path.startswith("experiments/"):
        return "experimental-reference"
    return family


def is_test_only_path(path: str) -> bool:
    return disposition(path, "") in {
        "third-party-reference", "documentation-archive", "test-fixture", "experimental-reference",
    }


def matches(path: str, text: str | None) -> list[dict]:
    found = []
    source_lines = None
    for rule, path_re, reg in COMPILED:
        if not path_re.search(path):
            continue
        if reg is None:
            lines = []
        elif text is not None:
            if source_lines is None:
                source_lines = [(i, line) for i, line in enumerate(text.splitlines(), 1)
                                if not COMMENT.search(line)]
            lines = [i for i, line in source_lines if reg.search(line)]
            if not lines:
                continue
        else:
            continue
        found.append({"path": path, "rule": rule.name, "scope": disposition(path, rule.group),
                      "lines": lines})
    return found


def git(root: Path, *args: str, data: bytes | None = None) -> bytes:
    return subprocess.run(
        ["git", "-C", str(root), *args], input=data, stdout=subprocess.PIPE,
        stderr=subprocess.PIPE, check=True, timeout=120,
    ).stdout


def tree_entries(root: Path, commit: str) -> list[tuple[str, str, str, str]]:
    entries = []
    for entry in git(root, "ls-tree", "-rz", commit).split(b"\0"):
        if not entry:
            continue
        meta, path = entry.split(b"\t", 1)
        mode, kind, oid = meta.decode("ascii").split()
        entries.append((mode, kind, oid, path.decode("utf-8", errors="surrogateescape")))
    return entries


def blob_batch(root: Path, oids: list[str]) -> dict[str, bytes]:
    """Read immutable blobs in one Git process; never follow symlinks."""
    if not oids:
        return {}
    data = git(root, "cat-file", "--batch", data=("\n".join(oids) + "\n").encode())
    cursor = 0
    result = {}
    for expected in oids:
        eol = data.index(b"\n", cursor)
        oid, kind, size_str = data[cursor:eol].decode("ascii").split()
        if oid != expected or kind != "blob":
            raise ValueError("unexpected Git object in file inventory")
        end = eol + 1 + int(size_str)
        result[oid] = data[eol + 1:end]
        if data[end:end + 1] != b"\n":
            raise ValueError("incomplete Git blob response")
        cursor = end + 1
    if cursor != len(data):
        raise ValueError("unread data in Git blob response")
    return result


def inventory(root: Path, requested: str) -> dict:
    commit = git(root, "rev-parse", "--verify", "--end-of-options", f"{requested}^{{commit}}").decode().strip()
    tree = git(root, "rev-parse", "--verify", f"{commit}^{{tree}}").decode().strip()
    references = []
    unresolved = []
    to_scan: list[tuple[str, str]] = []
    paths_by_oid: dict[str, list[str]] = defaultdict(list)
    classified = Counter()
    entries = tree_entries(root, commit)
    for mode, kind, oid, path in entries:
        applicable = [(r, p, c) for r, p, c in COMPILED if p.search(path)]
        references.extend(matches(path, None))
        if mode in {"120000", "160000"}:
            if not is_test_only_path(path):
                unresolved.append({"path": path, "reason": "symlink-or-submodule-not-followed"})
            continue
        if not applicable or kind != "blob" or PurePosixPath(path).suffix.lower() not in TEXT_SUFFIXES:
            continue
        if not any(c for _, _, c in applicable):
            continue
        to_scan.append((oid, path))
        paths_by_oid[oid].append(path)
        classified["eligible-text-files"] += 1
    oids = sorted({oid for oid, _ in to_scan})
    sizes = git(root, "cat-file", "--batch-check=%(objectname) %(objecttype) %(objectsize)",
                data=("\n".join(oids) + "\n").encode()) if oids else b""
    eligible = []
    batch_size = 8 * 1024 * 1024
    batches: list[list[str]] = []
    pending: list[str] = []
    pending_bytes = 0
    reported = sizes.decode("ascii").splitlines()
    if len(reported) != len(oids):
        raise ValueError("incomplete Git inventory sizes")
    for expected, record in zip(oids, reported):
        oid, kind, size_str = record.split()
        if expected != oid or kind != "blob":
            raise ValueError("unexpected object in Git inventory sizes")
        size = int(size_str)
        if size <= TEXT_LIMIT:
            eligible.append(oid)
            if pending_bytes + size > batch_size or len(pending) >= 512:
                batches.append(pending)
                pending, pending_bytes = [], 0
            pending.append(oid)
            pending_bytes += size
    if pending:
        batches.append(pending)
    for group in batches:
        data = blob_batch(root, group)
        for oid, blob in data.items():
            paths = paths_by_oid[oid]
            try:
                body = blob.decode("utf-8")
                if "\0" in body:
                    raise UnicodeError("NUL in text")
            except UnicodeError:
                unresolved.extend({"path": path, "reason": "expected-utf8-text"}
                                  for path in paths if not is_test_only_path(path))
                continue
            for path in paths:
                classified["inspected-text-files"] += 1
                references.extend(x for x in matches(path, body) if x["lines"])
    eligible_set = set(eligible)
    unresolved.extend({"path": path, "reason": "text-size-limit"} for oid, path in to_scan
                      if oid not in eligible_set and not is_test_only_path(path))
    references.sort(key=lambda x: (x["path"], x["scope"], x["rule"]))
    unresolved.sort(key=lambda x: (x["path"], x["reason"]))
    grouped = defaultdict(set)
    for ref in references:
        grouped[ref["scope"]].add(ref["path"])
    remaining = sum(1 for ref in references if ref["scope"] in BLOCKING)
    verdict = "legacy-consumers-remain" if remaining else REVIEW
    if unresolved:
        verdict = "inventory-incomplete"
    return {"schema": 1, "commit": commit, "tree": tree, "status": verdict,
            "tracked_entries": len(entries), "coverage": dict(classified),
            "blocking_references": remaining, "scope_file_counts": {
                scope: len(paths) for scope, paths in sorted(grouped.items())},
            "references": references, "unresolved": unresolved,
            "not_inspected": ["generated packages", "dynamic loading/feature resolution",
                               "functional parity", "device acceptance", "uncommitted file contents"]}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default=".", type=Path)
    parser.add_argument("--ref", default=BASELINE, help="Local commit or ref; does not fetch")
    parser.add_argument("--json", action="store_true", help="Emit the full stable report to stdout")
    parser.add_argument("--retirement-gate", action="store_true",
                        help="Fail closed: static absence never substitutes for package/behavior evidence")
    args = parser.parse_args(argv)
    try:
        report = inventory(args.repo, args.ref)
    except (OSError, subprocess.SubprocessError, UnicodeError, ValueError) as exc:
        print(f"inventory-incomplete: {exc}", file=sys.stderr)
        return 3
    if args.json:
        print(json.dumps(report, ensure_ascii=True, sort_keys=True, indent=2))
    else:
        print(f"{report['commit']} ({report['tree']})")
        print(f"Retirement: {report['status']}; {report['blocking_references']} product/candidate findings")
        for scope, count in report["scope_file_counts"].items():
            print(f"  {scope}: {count} distinct files")
        for item in report["references"]:
            if item["scope"] in BLOCKING:
                lines = ",".join(str(n) for n in item["lines"][:5])
                print(f"  {item['scope']}: {item['path']}{':' + lines if lines else ''} [{item['rule']}]")
        for item in report["unresolved"]:
            print(f"  unresolved: {item['path']} ({item['reason']})")
        print("Not inspected: " + ", ".join(report["not_inspected"]))
    if report["unresolved"]:
        return 3
    return 2 if args.retirement_gate else 0


if __name__ == "__main__":
    sys.exit(main())
