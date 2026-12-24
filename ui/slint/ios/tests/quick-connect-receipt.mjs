import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../../', import.meta.url));
const read = path => readFileSync(resolve(root, path), 'utf8');
function body(source, pattern, anchor) {
  const match = pattern.exec(source);
  assert.ok(match, 'Source changed: ' + anchor);
  return match[1].trimEnd();
}

const app = 'app/mobile/apple/';
const intent = read(app + 'QuickControls/OpenPolarisIntent.swift');
const scene = read(app + 'polaris_iOS/PolarisSceneDelegate.swift');
const request = 'crates/ios-services/ios/Sources/QuickConnectRequest.swift';
const runtime = read('app/src/slint_ios.rs');

assert.match(read(app + 'project.yml'), /polaris_iOS:[\s\S]+?path: QuickControls\/OpenPolarisIntent\.swift[\s\S]+?UISceneDelegateClassName: PolarisSceneDelegate/);
assert.match(read(app + 'polaris.xcodeproj/project.pbxproj'), /OpenPolarisIntent\.swift in Sources/);
assert.match(scene, /forName: QuickConnectRequest\.notification[^\n]+\n[^\n]+deliverQuickConnect\(\)/);
assert.match(scene, /func revealIfReady\([\s\S]+if open \{\s*promptedSystem = false\s*deliverQuickConnect\(\)/);
assert.match(scene, /private var canInteractWithApp: Bool \{\s*active && currentMode == \.open && cover\.isHidden\s*&& protectedDataAvailable && !polaris_ios_privacy_locked\(\)/);
assert.match(runtime, /fn polaris_ios_quick_connect\([\s\S]+let handled = quick_connect\(id, &product\.runtime\)\.await/);
const start = body(runtime, /async fn quick_connect[^\n]+\{\n([\s\S]+?)^\}/m, 'Rust QuickConnect dispatch');
assert.match(start, /ACTIVE_ATTACHMENT\.load.* != id \|\| config::PRIVACY_MODE\.load/);
assert.match(start, /\.ios_runtime_snapshot\(/);
assert.match(start, /if status\.running \|\| status\.starting \|\| status\.lifecycle_busy \|\| status\.ios_system_vpn\.is_some\(\)/);
assert.match(start, /start_runtime_proxy\(\s*owner,\s*RuntimeProxyStartIntent::EXPLICIT/);
assert.match(start, /background_time\(\)\.await;\s*if ACTIVE_ATTACHMENT\.load[\s\S]+?return false;\s*\}/);
assert.match(scene, /if quickConnectFrameRetry, canInteractWithApp, readyFrame \{\s*deliverQuickConnect\(allowFrameRetry: false\)/);


const producer = body(intent, /@MainActor func perform[^\n]+\{\n([\s\S]+?)^        return \.result\(\)/m, 'intent producer');
const consumer = body(scene, /private func deliverQuickConnect\(allowFrameRetry: Bool = true\) \{\n([\s\S]+?)^    \}/m, 'UIKit consumer');

if (process.argv[2] === '--source-only') {
  console.log('QuickConnect source wiring verified. Foundation execution not run.');
} else {
  const template = readFileSync(new URL('./QuickConnectFoundation.template.swift', import.meta.url), 'utf8');
  const fixture = template.replace('__POLARIS_PRODUCER__', () => producer)
    .replace('__POLARIS_CONSUMER__', () => consumer);
  const scratch = mkdtempSync(join(tmpdir(), 'polaris-quick-receipt.'));
  try {
    const swift = join(scratch, 'Fixture.swift');
    const executable = join(scratch, 'fixture');
    writeFileSync(swift, fixture);
    execFileSync(process.env.SWIFTC || 'swiftc', [
      '-parse-as-library', '-warnings-as-errors', '-module-cache-path', join(scratch, 'cache'),
      resolve(root, request), swift, '-o', executable,
    ], { timeout: 30000, stdio: 'inherit' });
    execFileSync(executable, { env: { ...process.env, HOME: scratch, XDG_CONFIG_HOME: scratch },
      timeout: 20000, stdio: 'inherit' });
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}
