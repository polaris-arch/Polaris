import assert from 'node:assert/strict';
import { lstatSync, readFileSync } from 'node:fs';
import { win32 } from 'node:path';
import { test } from 'node:test';
import { classifyImpact } from './classify-ci-impact.mjs';

test('Windows MSVC still embeds the Windows-owned Common Controls manifest for App and tests', () => {
  const rel = 'packaging/windows/windows-test-manifest.xml';
  const url = new URL('../' + rel, import.meta.url);
  const src = readFileSync(new URL('../src-tauri/build.rs', import.meta.url), 'utf8');
  const embed = /fn embed_windows_manifest_for_msvc\(\) \{([\s\S]*?)^\}/mu.exec(src)[1];
  assert.match(embed, /if !is_windows_msvc\(\) \{\s+return;\s+\}/u);
  assert.ok(embed.includes('.join("' + rel + '")'));
  assert.ok(embed.includes('Path::new(env!("CARGO_MANIFEST_DIR"))\n        .parent()'));
  assert.ok(embed.includes('cargo:rerun-if-changed={}", manifest.display()'));
  assert.ok(embed.includes('cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display()'));
  assert.ok(embed.includes('cargo:rustc-link-arg=/MANIFEST:EMBED'));
  assert.match(src, /tauri_build::WindowsAttributes::new_without_app_manifest\(\)/u);
  const workspace = "C:\\Polaris 工作区 'fixture'";
  assert.equal(win32.join(win32.dirname(win32.join(workspace, 'src-tauri')), rel), win32.join(workspace, rel));
  const info = lstatSync(url);
  assert.ok(info.isFile());
  if (process.platform !== 'win32') assert.equal(info.mode & 0o777, 0o644);
  const xml = readFileSync(url, 'utf8');
  assert.match(xml, /name="Microsoft\.Windows\.Common-Controls"\s+version="6\.0\.0\.0"/u);
  for (const path of [rel, 'src-tauri/windows-test-manifest.xml']) {
    const impact = classifyImpact([path]);
    assert.deepEqual(impact.platforms, ['windows']);
    assert.equal(impact.android, false);
    assert.equal(impact.kernel, false);
    assert.equal(impact.preflight, true);
    assert.deepEqual(impact.unregisteredScopes, []);
  }
});
