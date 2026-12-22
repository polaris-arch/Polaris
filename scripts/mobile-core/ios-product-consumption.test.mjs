import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { test } from 'node:test';
import { verifyAppleRustArchiveDefinitions } from './apple-rust.mjs';
import { verifyAppleArchiveSigningTeam } from './build-apple-app.mjs';
import { appleReleaseIdentity, appleResourceInputs, readAppleReleaseIdentity, verifyAppleAppSceneManifest,
  verifyAppleBundleIdentities, verifyAppleResources, verifyLegacyAppleBuildOverlay } from './mobile-consumption.mjs';

const original = name => readFileSync(new URL('../../' + name, import.meta.url), 'utf8');
const project = 'src-tauri/gen/apple/';
const product = readAppleReleaseIdentity();
const appRoot = 'Payload/Polaris.app/';

test('iOS release identity comes from the checked-in native project and its generated release binding', () => {
  const yml = original(project + 'project.yml');
  const pbx = original(project + 'polaris.xcodeproj/project.pbxproj');
  assert.deepEqual(appleReleaseIdentity(yml, pbx), product);
  assert.equal(product.identifier, 'com.polarisarch.polaris');
  assert.throws(() => appleReleaseIdentity(yml, pbx.replace('POLARIS_BUNDLE_ID = ' + product.identifier + ';',
    'POLARIS_BUNDLE_ID = ' + product.identifier + '.wrong;')), /native iOS release product identity differs/);
  assert.throws(() => appleReleaseIdentity(yml.replace('bundleIdPrefix: ' + product.identifier,
    'bundleIdPrefix: ' + product.identifier + '.wrong'), pbx), /native iOS release product identity differs/);
});

test('actual iOS carrier never accepts a foreign App, PacketTunnel or QuickControls identity', () => {
  const version = { CFBundleVersion: '1.0.2', CFBundleShortVersionString: '1.0.0', PolarisAppGroup: product.group };
  const app = { ...version, CFBundleIdentifier: product.identifier };
  const packetTunnel = { ...version, CFBundleIdentifier: product.packetTunnel,
    NSExtension: { NSExtensionPointIdentifier: 'com.apple.networkextension.packet-tunnel' } };
  const quickControls = { ...version, CFBundleIdentifier: product.quickControls,
    NSExtension: { NSExtensionPointIdentifier: 'com.apple.widgetkit-extension' } };
  const all = [app, packetTunnel, quickControls];
  assert.doesNotThrow(() => verifyAppleBundleIdentities(...all, product));
  for (const index of all.keys()) {
    for (const field of ['CFBundleIdentifier', 'PolarisAppGroup']) {
      const wrong = all.map((row, k) => k === index ? { ...row, [field]: 'wrong.product' } : row);
      assert.throws(() => verifyAppleBundleIdentities(...wrong, product), /identities\/group/);
    }
  }
  assert.throws(() => verifyAppleBundleIdentities(app, packetTunnel, { ...quickControls, CFBundleVersion: '9' }, product),
    /actual App\/QuickControls identities\/group\/version differ/);
});

test('the archived iOS App must declare the single product UIKit scene', () => {
  const applicationRole = 'UIWindowSceneSessionRoleApplication';
  const application = { UISceneConfigurationName: 'Default Configuration', UISceneDelegateClassName: 'TaoSceneDelegate' };
  const manifest = { UIApplicationSupportsMultipleScenes: false,
    UISceneConfigurations: { [applicationRole]: [application] } };
  const verify = value => verifyAppleAppSceneManifest({ UIApplicationSceneManifest: value });
  assert.doesNotThrow(() => verify(manifest));
  assert.doesNotThrow(() => verify({ ...manifest, UISceneConfigurations: {
    [applicationRole]: [{ UISceneDelegateClassName: 'TaoSceneDelegate' }],
    UIWindowSceneSessionRoleExternalDisplay: [],
  } }));
  for (const divergent of [
    undefined,
    { ...manifest, UIApplicationSupportsMultipleScenes: true },
    { ...manifest, UIApplicationSupportsMultipleScenes: 'false' },
    { ...manifest, UISceneConfigurations: {} },
    { ...manifest, UISceneConfigurations: { [applicationRole]: [] } },
    { ...manifest, UISceneConfigurations: { [applicationRole]: [application, application] } },
    { ...manifest, UISceneConfigurations: { [applicationRole]: [{ ...application, UISceneDelegateClassName: 'ProbeSceneDelegate' }] } },
  ]) assert.throws(() => verify(divergent), /actual iOS App scene declaration differs/);
});

test('the formal Rust archive must define the existing App-only Swift routing ABI', () => {
  const priorBridges = ['_init_plugin_dialog', '_init_plugin_notification', '_init_plugin_opener',
    '_init_plugin_polaris_ios', '_log_stdout', '_on_webview_created', '_register_plugin', '_run_plugin_command'];
  const widget = '_polaris_set_routing';
  assert.match(original(project + 'polaris_iOS/QuickRouting.swift'), /@_silgen_name\("polaris_set_routing"\)/);
  assert.match(original('src-tauri/src/ios_quick_routing.rs'), /#\[no_mangle\]\s+unsafe extern "C" fn polaris_set_routing\(/);
  assert.match(original(project + 'polaris.xcodeproj/project.pbxproj'), /QuickRouting\.swift in Sources/);
  const priorSymbols = ['00000000 T _start_app', ...priorBridges.map(bridge => '00000010 T ' + bridge)].join('\n');
  const exact = priorSymbols + '\n00000020 T ' + widget;
  assert.deepEqual(verifyAppleRustArchiveDefinitions(exact), [...priorBridges, widget]);
  for (const wrong of ['', '         U ' + widget, '00000020 t ' + widget, '00000020 D ' + widget,
    '00000020 T ' + widget + '_other']) {
    assert.throws(() => verifyAppleRustArchiveDefinitions(priorSymbols + '\n' + wrong),
      /actual global Swift bridge definition missing: _polaris_set_routing/);
  }
  assert.throws(() => verifyAppleRustArchiveDefinitions(exact.replace('T _init_plugin_dialog', 'U _init_plugin_dialog')),
    /actual global Swift bridge definition missing: _init_plugin_dialog/);
});

test('iOS preserves every source pin including three notices and rejects omitted packaged bytes', () => {
  const rows = appleResourceInputs();
  const archiveEntries = new Map(Object.entries(rows).map(([name, row]) => [appRoot + 'assets/' + name, row]));
  const archive = { entries: archiveEntries, member: path => readFileSync(new URL('../../' +
    archiveEntries.get(path).source, import.meta.url)) };
  const actual = verifyAppleResources(archive, appRoot, rows);
  assert.equal(Object.keys(actual).length, Object.keys(rows).length);
  for (const [name, row] of archiveEntries) {
    const reduced = new Map(archiveEntries);
    reduced.delete(name);
    assert.throws(() => verifyAppleResources({ ...archive, entries: reduced }, appRoot, rows), /resource inventory differs/);
    const badMode = new Map(archiveEntries).set(name, { ...row, mode: 0o600 });
    assert.throws(() => verifyAppleResources({ ...archive, entries: badMode }, appRoot, rows), /resource bytes\/mode differ/);
  }
  const overlay = JSON.parse(original('src-tauri/tauri.ios.conf.json'));
  assert.doesNotThrow(() => verifyLegacyAppleBuildOverlay(overlay, product));
  assert.throws(() => verifyLegacyAppleBuildOverlay({ ...overlay, identifier: 'wrong.product' }, product), /legacy iOS overlay product identity differs/);
  for (const index of overlay.bundle.resources.keys()) {
    const missing = structuredClone(overlay);
    missing.bundle.resources.splice(index, 1);
    assert.throws(() => verifyLegacyAppleBuildOverlay(missing, product), /iOS resource contract changed/);
  }
});

test('explicitly signed iOS App and both extension carriers must report exactly the requested Team', async () => {
  const app = resolve('Polaris with spaces.app');
  const bundles = [app, resolve(app, 'PlugIns/PolarisPacketTunnel.appex'), resolve(app, 'PlugIns/PolarisQuickControls.appex')];
  const expected = 'ABCD123456';
  const report = 'TeamIdentifier=' + expected;
  const observe = async (messages, calls, argv) => {
    calls.push(argv);
    if (argv[0] === '/usr/bin/codesign') return '';
    return messages[bundles.indexOf(argv.at(-1))];
  };
  const calls = [];
  await verifyAppleArchiveSigningTeam(...bundles, expected, argv => observe([report, report, report], calls, argv));
  assert.equal(calls.length, 6);
  for (const [index, bundle] of bundles.entries()) {
    assert.deepEqual(calls[index * 2], ['/usr/bin/codesign', '--verify', '--strict', bundle]);
    assert.equal(calls[index * 2 + 1].at(-1), bundle);
    for (const bad of ['', 'TeamIdentifier=WRONG00000', report + '\n' + report]) {
      const messages = bundles.map((_, i) => i === index ? bad : report);
      await assert.rejects(verifyAppleArchiveSigningTeam(...bundles, expected, argv => observe(messages, [], argv)), /signing team differs/);
    }
  }
});
