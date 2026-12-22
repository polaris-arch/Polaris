// Runs exact Foundation statements and WK/TS request functions in isolated
// fixtures. Never runs the iOS app, AppIntents, UI backend, Core or VPN.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createContext, runInContext } from 'node:vm';

const root = fileURLToPath(new URL('../../../../', import.meta.url));
const read = path => readFileSync(resolve(root, path), 'utf8');
function take(source, pattern, anchor) {
  const match = pattern.exec(source);
  assert.ok(match, 'Source changed: ' + anchor);
  return match[1];
}

const swiftDir = 'crates/tauri-plugin-polaris-ios/ios/Sources/';
const bridge = read(swiftDir + 'QuickConnectBridge.swift');
const intent = read('src-tauri/gen/apple/QuickControls/OpenPolarisIntent.swift');
const ts = read('ui/src/mobile/quick-connect.ts');
const installer = read(swiftDir + 'VpnPlugin.swift');
const mobile = read('ui/src/mobile/MobileApp.tsx');
const home = read('ui/src/mobile/home/MobileHomeScreen.tsx');
const apple = read('src-tauri/gen/apple/project.yml');

assert.match(apple, /polaris_iOS:[\s\S]+?path: QuickControls\/OpenPolarisIntent\.swift[\s\S]+?UISceneDelegateClassName: TaoSceneDelegate/);
assert.match(apple, /polaris_QuickControls:/);
assert.match(installer, /if quickConnect == nil \{ quickConnect = MainActor\.assumeIsolated \{ QuickConnectBridge\(webview:/);
assert.match(bridge, /\.atDocumentStart, forMainFrameOnly: true/);
assert.match(mobile, /listenForQuickConnect\(\(\) => \{\s*setActive\(DEFAULT_DESTINATION\);\s*useQuickConnect\.setState\(\{ requested: true \}\);/);

const swiftRequestPath = resolve(root, swiftDir + 'QuickConnectRequest.swift');
assert.match(bridge, /name: QuickConnectRequest\.notification, object: nil/);
assert.match(bridge, /let request = QuickConnectRequest\.take\(\)/);
assert.match(read('crates/tauri-plugin-polaris-ios/ios/Package.swift'), /path: "Sources"/);
const producer = take(intent, /@MainActor func perform[^\n]+\{\n([\s\S]+?)^        return \.result\(\)/m, 'intent producer');
const consumer = take(bridge, /replyHandler: @escaping @MainActor \(Any\?, String\?\) -> Void\) \{\n([\s\S]+?)^    \}/m, 'WK drain');
const nudge = take(bridge, /@objc private func requested\(\) \{\n([\s\S]+?)^    \}/m, 'WK wake');
const injected = take(bridge, /static let script = """\n([\s\S]+?)"""/, 'WK document JS');

const template = readFileSync(new URL('./QuickConnectFoundation.template.swift', import.meta.url), 'utf8');
const solver = template.replace('__POLARIS_PRODUCER__', () => producer.trimEnd())
  .replace('__POLARIS_NUDGE__', () => nudge.trimEnd())
  .replace('__POLARIS_CONSUMER__', () => consumer.trimEnd());

const scratch = mkdtempSync(join(tmpdir(), 'polaris-quick-receipt.'));
let native;
try {
  const swift = join(scratch, 'Fixture.swift');
  const executable = join(scratch, 'fixture');
  writeFileSync(swift, solver);
  execFileSync(process.env.SWIFTC || 'swiftc', ['-parse-as-library', '-warnings-as-errors', '-module-cache-path', join(scratch, 'cache'), swiftRequestPath, swift, '-o', executable],
    { timeout: 30000, stdio: 'inherit' });
  native = JSON.parse(execFileSync(executable, { env: { ...process.env, HOME: scratch, XDG_CONFIG_HOME: scratch },
    timeout: 20000, encoding: 'utf8' }));
} finally {
  rmSync(scratch, { recursive: true, force: true });
}

const transpiled = stripTypeScriptTypes(ts.replace(/^import[^\n]+\n/gm, '').replace(/^export /gm, ''), { mode: 'strip' });
const payloads = [native.cold[0], native.hot[0], native.hot[1], 'foreign', native.coalesced[0]];
const listeners = new Set();
const poll = [];
let handled = 0;
const c = createContext({
  create: () => () => undefined, // unused Zustand store, no App runtime
  addEventListener(type, listener) {
    assert.equal(type, 'polaris-quick-connect');
    listeners.add(listener);
  },
  removeEventListener(type, listener) {
    assert.equal(type, 'polaris-quick-connect');
    listeners.delete(listener);
  },
  webkit: { messageHandlers: { polarisQuickConnect: { postMessage(message) {
    poll.push(message);
    assert.equal(message, 'ask');
    return Promise.resolve(payloads.shift());
  } } } },
});
c.window = c;
runInContext(transpiled + '\nglobalThis.start = listenForQuickConnect;', c);
c.start(() => { throw new Error('Missing bridge must be inert'); })();
runInContext(injected, c);
const bridgeObject = c.polarisQuickConnect;
runInContext(injected, c);
assert.equal(c.polarisQuickConnect, bridgeObject);
const dispose = c.start(() => { handled += 1; });
const drain = () => new Promise(resolve => setImmediate(resolve));
await drain();
assert.deepEqual([poll.length, handled, listeners.size], [1, 1, 1]);
for (const wake of listeners) { wake(); wake(); }
await drain();
assert.deepEqual([poll.length, handled, listeners.size], [3, 2, 1]);
for (const wake of listeners) wake();
await drain();
assert.deepEqual([poll.length, handled], [4, 2]);
for (const wake of listeners) wake();
await drain();
assert.deepEqual([poll.length, handled], [5, 3]);
dispose();
assert.equal(listeners.size, 0);
assert.equal(c.polarisQuickConnect.onmessage, null);

const homeEffect = take(home, /const quickConnect = useQuickConnect[^\n]+\n  useEffect\(\(\) => \{\n([\s\S]+?)^  \}\);/m,
  'Home pending progress gate, not the start implementation');
const pending = createContext({ quickConnect: true, privacyMode: true, proxyStatus: undefined, savedConfig: undefined,
  proxyRunning: false, systemVpn: false, mockedActions: 0 });
pending.useQuickConnect = {setState(s) { pending.quickConnect = s.requested; }};
pending.onToggleConnect = () => { pending.mockedActions += 1; }; // Never a network action.
const effect = () => runInContext('(() => {\n' + homeEffect + '\n})()', pending);
effect(); assert.equal(pending.quickConnect, true);
pending.privacyMode = false; effect(); assert.equal(pending.quickConnect, true);
pending.proxyStatus = {}; effect(); assert.equal(pending.quickConnect, true);
pending.savedConfig = {}; effect();
assert.equal(pending.quickConnect, false); assert.equal(pending.mockedActions, 1);
effect(); assert.equal(pending.mockedActions, 1);
pending.quickConnect = true; pending.systemVpn = true; effect();
assert.equal(pending.quickConnect, false); assert.equal(pending.mockedActions, 1);
pending.quickConnect = true; pending.systemVpn = false; pending.proxyRunning = true; effect();
assert.equal(pending.quickConnect, false); assert.equal(pending.mockedActions, 1);
console.log('QuickConnect receipt: Swift volatile cold/hot/replacement/process checks; real WK + TS poll/cleanup; Home readiness with inert action sink.');
