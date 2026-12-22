import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { runInNewContext } from 'node:vm';

// A source-retirement gate, not a native tray or browser launch test.
const paths = {
  lib: 'src-tauri/src/lib.rs',
  policy: 'src-tauri/src/app_tray.rs',
  window: 'src-tauri/src/tray/window.rs',
  cap: 'src-tauri/capabilities/tray.json',
  vite: 'ui/vite.config.ts',
  html: 'ui/tray.html',
  renderer: 'ui/src/tray/main.tsx',
  menu: 'ui/src/tray/TrayMenu.tsx',
};
const load = () => Object.fromEntries(Object.entries(paths).map(([key, path]) =>
  [key, readFileSync(new URL(`../../${path}`, import.meta.url), 'utf8')]));

function section(src, start, end) {
  const begin = src.indexOf(start);
  assert.notEqual(begin, -1, `missing source anchor: ${start}`);
  const next = src.indexOf(end, begin + start.length);
  assert.notEqual(next, -1, `missing source anchor: ${end}`);
  return src.slice(begin, next);
}

const macWin = 'any(target_os = "macos", target_os = "windows")';
const targetRows = [
  ['windows', 'x86_64-pc-windows-msvc', false],
  ['darwin', 'aarch64-apple-darwin', false],
  ['darwin', 'x86_64-apple-darwin', false],
  ['linux', 'x86_64-unknown-linux-gnu', true],
  ['android', 'aarch64-linux-android', true],
  ['ios', 'aarch64-apple-ios', true],
  [undefined, undefined, false], // developer and browser source remains reachable
];

function proveConsumers(source) {
  const policy = section(source.policy, 'pub(crate) const fn tray_interaction_mode(', 'pub(crate) fn tray_click_toggles_overlay(');
  assert.match(policy, /Platform::Mac \| Platform::Win => TrayInteractionMode::DirectClicks/, 'click ownership: macOS and Windows');
  assert.match(policy, /Platform::Linux[^\n]*=> \{\s*TrayInteractionMode::NativeMenu/, 'click ownership: Linux native menu');

  const host = section(source.lib, 'let tray_present = if let Some(tray)', 'fn queue_tray_reconcile(');
  assert.match(host, /TrayInteractionMode::NativeMenu => \{[\s\S]+?reconcile_tray_menu\(handle\);[\s\S]+?tray.on_menu_event/, 'Linux native tray wiring');
  const hook = source.lib.indexOf('tray.on_tray_icon_event(');
  assert.notEqual(hook, -1, 'missing actual tray click hook');
  assert.ok(source.lib.slice(0, hook).trimEnd().endsWith(`#[cfg(${macWin})]`), 'click hook platform scope');
  assert.match(host, /if tray_click_toggles_overlay\([\s\S]+?\{\s*crate::tray::toggle_overlay\(tray.app_handle\(\), Some\(rect\)\);/, 'click hook dispatch');

  const toggle = section(source.window, 'pub fn toggle_overlay(', 'fn invalidate_overlay_reclaim(');
  assert.match(toggle, /OverlayOpenAction::QueueBuild \{ generation \} => \{\s*queue_overlay_build\(app, generation\);/, 'cold tray consumer');
  const queue = section(source.window, 'fn queue_overlay_build(', 'fn schedule_overlay_ready_timeout(');
  assert.match(queue, /\bbuild_overlay\(&[a-z_]+, generation\)/, 'cold tray dispatch to builder');
  const build = section(source.window, 'fn build_overlay(', 'fn notify_screen_change_remeasure(');
  assert.ok(source.window.includes(`#[cfg(${macWin})]\nfn build_overlay(`), 'builder platform scope');
  assert.ok(source.window.includes(`#[cfg(${macWin})]\nconst TRAY_PAGE: &str = "tray.html";`), 'actual tray HTML filename');
  assert.match(build, /WebviewWindowBuilder::new\(app, TRAY_LABEL, WebviewUrl::App\(TRAY_PAGE.into\(\)\)\)/, 'actual tray WebView consumer');

  const cap = JSON.parse(source.cap);
  assert.deepEqual(cap.platforms, ['macOS', 'windows'], 'tray ACL consumer scope');
  assert.deepEqual(cap.windows, ['tray'], 'tray ACL window identity');

  // Execute just the two production Vite target constants in a sandbox. Existing
  // Vite tests cover the full config; here bind that decision to the actual leaf.
  const target = section(source.vite, 'const tauriTargetPlatform', 'export default defineConfig');
  assert.match(source.vite, /Object\.fromEntries\(omitTauriTray \? \[\] : \[\['tray', path.resolve\(import.meta.dirname, 'tray.html'\)\]\]\)/, 'Vite leaf binding');
  for (const [platform, triple, omit] of targetRows) {
    const process = { env: { TAURI_ENV_PLATFORM: platform, TAURI_ENV_TARGET_TRIPLE: triple } };
    assert.equal(runInNewContext(`${target}\nomitTauriTray`, { process }, {
      timeout: 250, contextCodeGeneration: { strings: false, wasm: false },
    }), omit, `Vite decision: ${platform}/${triple}`);
  }

  assert.match(source.html, /id="tray-root"/, 'real tray HTML mount');
  assert.match(source.html, /type="module" src="\/src\/tray\/main\.tsx"/, 'real tray HTML entry');
  assert.match(source.renderer, /getElementById\('tray-root'\)/, 'real tray renderer mount');
  assert.match(source.renderer, /import TrayMenu from '\.\/TrayMenu'/, 'real tray renderer import');
  assert.match(source.renderer, /<TrayMenu\s*\/>/, 'real tray renderer mount');
  assert.match(source.menu, /ResizeObserver/, 'real tray layout producer');
}

test('the old Web tray still has formal Mac and Windows consumers; Linux uses its native menu', () => {
  proveConsumers(load());
});

test('consumer receipt detects detached loader, scope and renderer wiring', () => {
  const base = load();
  for (const [key, before, after, reason] of [
    ['lib', 'crate::tray::toggle_overlay(tray.app_handle(), Some(rect));', 'return;', /click hook dispatch/],
    ['window', 'queue_overlay_build(app, generation);', 'return;', /cold tray consumer/],
    ['window', 'WebviewUrl::App(TRAY_PAGE.into())', 'WebviewUrl::App("index.html".into())', /actual tray WebView consumer/],
    ['cap', '"platforms": ["macOS", "windows"]', '"platforms": ["macOS"]', /tray ACL consumer scope/],
    ['vite', "[['tray', path.resolve(import.meta.dirname, 'tray.html')]]", "[['tray', path.resolve(import.meta.dirname, 'index.html')]]", /Vite leaf binding/],
    ['html', 'src="/src/tray/main.tsx"', 'src="/src/main.tsx"', /real tray HTML entry/],
    ['renderer', '<TrayMenu />', '<div />', /real tray renderer mount/],
  ]) {
    assert.ok(base[key].includes(before), `negative control missing its anchor: ${key}`);
    assert.throws(() => proveConsumers({ ...base, [key]: base[key].replace(before, after) }), reason);
  }
});
