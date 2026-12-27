import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { test } from 'node:test';
import { appleRustCommand, stageTailnetSymbols, tailnetRustCommand, targetFor, verifyAppleRustArchiveDefinitions } from './apple-rust.mjs';
import { developmentSigningSettings, verifyAppleArchiveSigningTeam, verifyAppleSwiftLinkmapDefinitions } from './build-apple-app.mjs';
import { appleDevelopmentIdentity, appleReleaseIdentity, appleResourceInputs, readAppleReleaseIdentity, verifyAppleAppSceneManifest,
  verifyAppleBundleIdentities, verifyAppleResources } from './mobile-consumption.mjs';

const original = name => readFileSync(new URL('../../' + name, import.meta.url), 'utf8');
const project = 'app/mobile/apple/';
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

test('development signing opts into the checked-in Debug identity and distinct device profiles', () => {
  const yml = original(project + 'project.yml');
  const pbx = original(project + 'polaris.xcodeproj/project.pbxproj');
  const development = appleDevelopmentIdentity(yml, pbx);
  assert.equal(development.identifier, product.identifier + '.debug');
  assert.throws(() => appleDevelopmentIdentity(yml, pbx.replace('POLARIS_BUNDLE_ID = ' + development.identifier + ';',
    'POLARIS_BUNDLE_ID = ' + development.identifier + '.wrong;')), /development product identity differs/);
  assert.equal(developmentSigningSettings({}), null);
  const app = randomUUID();
  const tunnel = randomUUID();
  const controls = randomUUID();
  const options = { development: true, 'signing-team': 'EXAMPLETEAM',
    'development-app-profile': app, 'development-tunnel-profile': tunnel, 'development-controls-profile': controls };
  const settings = developmentSigningSettings(options);
  assert.deepEqual(settings.product, development);
  assert.deepEqual(settings.profiles, { app: app.toUpperCase(), extension: tunnel.toUpperCase(),
    quickControls: controls.toUpperCase() });
  assert.match(settings.config, /CODE_SIGN_STYLE = Manual/);
  assert.match(settings.config, /\$\(POLARIS_DEVELOPMENT_PROFILE_\$\(TARGET_NAME\)\)/);
  const managed = developmentSigningSettings({ ...options, 'development-local-managed': true });
  assert.deepEqual(managed.profiles, settings.profiles);
  assert.match(managed.config, /^CODE_SIGN_STYLE = Automatic$/mu);
  assert.match(managed.config, /^PROVISIONING_PROFILE_SPECIFIER =$/mu);
  assert.match(managed.config, /^PROVISIONING_PROFILE =$/mu);
  assert.throws(() => developmentSigningSettings({ 'development-local-managed': true }), /require --development/);
  assert.throws(() => developmentSigningSettings({ ...options, development: false }), /require --development/);
  assert.throws(() => developmentSigningSettings({ ...options, simulator: true }), /requires a device build/);
  assert.throws(() => developmentSigningSettings({ ...options, 'signing-team': undefined }), /explicit signing team/);
  assert.throws(() => developmentSigningSettings({ ...options, 'development-app-profile': tunnel }), /distinct/);
  assert.throws(() => developmentSigningSettings({ ...options, 'development-controls-profile': undefined }), /profile UUIDs/);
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
  for (const field of ['CFBundleVersion', 'CFBundleShortVersionString']) {
    for (const index of all.keys()) {
      const wrong = all.map((row, k) => k === index ? { ...row, [field]: '9' } : row);
      assert.throws(() => verifyAppleBundleIdentities(...wrong, product), /versions differ/);
    }
    const empty = all.map(row => ({ ...row, [field]: '' }));
    assert.throws(() => verifyAppleBundleIdentities(...empty, product), /versions differ/);
  }
});

test('the archived iOS App must declare the single product UIKit scene', () => {
  const applicationRole = 'UIWindowSceneSessionRoleApplication';
  const application = { UISceneConfigurationName: 'Default Configuration', UISceneDelegateClassName: 'PolarisSceneDelegate' };
  const manifest = { UIApplicationSupportsMultipleScenes: false,
    UISceneConfigurations: { [applicationRole]: [application] } };
  const verify = value => verifyAppleAppSceneManifest({ UIApplicationSceneManifest: value });
  assert.doesNotThrow(() => verify(manifest));
  assert.doesNotThrow(() => verify({ ...manifest, UISceneConfigurations: {
    [applicationRole]: [{ UISceneDelegateClassName: 'PolarisSceneDelegate' }],
    UIWindowSceneSessionRoleExternalDisplay: [],
  } }));
  for (const divergent of [
    undefined,
    { ...manifest, UIApplicationSupportsMultipleScenes: true },
    { ...manifest, UIApplicationSupportsMultipleScenes: 'false' },
    { ...manifest, UISceneConfigurations: {} },
    { ...manifest, UISceneConfigurations: { [applicationRole]: [] } },
    { ...manifest, UISceneConfigurations: { [applicationRole]: [application, application] } },
    { ...manifest, UISceneConfigurations:
      { [applicationRole]: [{ ...application, UISceneDelegateClassName: 'TaoSceneDelegate' }] } },
    { ...manifest, UISceneConfigurations: { [applicationRole]: [{ ...application, UISceneDelegateClassName: 'ProbeSceneDelegate' }] } },
  ]) assert.throws(() => verify(divergent), /actual iOS App scene declaration differs/);
});

test('the Rust archive and live App link map define the native iOS ABI', () => {
  const bridges = ['_polaris_ios_surface_create', '_polaris_ios_optional_alerts_enabled', '_polaris_set_routing'];
  const startup = '_polaris_ios_start';
  const exact = [startup, ...bridges].map(symbol => '00000000 T ' + symbol).join('\n');
  assert.deepEqual(verifyAppleRustArchiveDefinitions(exact), bridges);
  assert.throws(() => verifyAppleRustArchiveDefinitions(exact + '\n00000010 T _start_app'),
    /retired App startup definition present/);
  for (const name of [startup, ...bridges]) {
    for (const wrong of ['U ' + name, 't ' + name, 'D ' + name, 'T ' + name + '_other']) {
      assert.throws(() => verifyAppleRustArchiveDefinitions(exact.replace('T ' + name, wrong)),
        name === startup ? /actual global UIKit startup definition missing/
          : new RegExp('actual global Rust bridge definition missing: ' + name));
    }
  }

  const swift = ['_polaris_ios_initialize_services', '_polaris_ios_dispatch_service'];
  const linked = swift.map((name, index) => '0x10000A12' + index + '\t0x00000004\t[  1] ' + name);
  const header = '# Symbols:\n# Address\tSize\tFile\tName\n';
  const liveMap = header + linked.join('\n') + '\n';
  // The linker prints Rust literal bytes verbatim inside the symbol table.
  const mapBytes = Buffer.from(liveMap + '0x100001000\t0x00000018\t[ 22] literal string: \xc0\x05.json\n', 'latin1');
  assert.deepEqual(verifyAppleSwiftLinkmapDefinitions(mapBytes), swift);
  const dead = '# Dead Stripped Symbols:\n# Address\tSize\tFile\tName\n';
  assert.throws(() => verifyAppleSwiftLinkmapDefinitions(Buffer.from(header + linked[0] + '\n' + dead + linked[1])),
    /actual linked Swift bridge definition missing: _polaris_ios_dispatch_service/);
  assert.throws(() => verifyAppleSwiftLinkmapDefinitions(Buffer.from(liveMap.replace(swift[0], swift[0] + '_other'))),
    /actual linked Swift bridge definition missing: _polaris_ios_initialize_services/);
});

test('formal iOS builds use the native Cargo archive for the admitted Xcode destination', () => {
  const cargo = '/toolchain/bin/cargo';
  for (const [platform, triple] of [['iphoneos', 'aarch64-apple-ios'],
    ['iphonesimulator', 'aarch64-apple-ios-sim']]) {
    assert.equal(targetFor(platform, 'arm64', 'release'), triple);
    assert.deepEqual(appleRustCommand(cargo, triple), [cargo, 'rustc', '--locked', '--release',
      '--timings', '--lib', '--package', 'polaris', '--target', triple, '--crate-type', 'staticlib']);
    const policy = tailnetRustCommand(cargo, triple);
    assert.equal(policy.includes('debuginfo=line-tables-only'), platform === 'iphoneos');
    assert.equal(policy.includes('split-debuginfo=packed'), platform === 'iphoneos');
    assert.throws(() => targetFor(platform, 'x86_64', 'release'), /unsupported actual App platform\/architecture/);
    assert.throws(() => targetFor(platform, 'arm64', 'debug'), /requires release configuration/);
  }
  assert.throws(() => targetFor('macosx', 'arm64', 'release'), /unsupported actual App platform\/architecture/);
});

test('device archive keeps policy symbols after the linked Cargo cache is removed', async t => {
  const root = mkdtempSync(resolve(tmpdir(), 'policy-dsym-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const triple = 'aarch64-apple-ios', lib = 'libpolaris_ios_tailnet_policy.dylib';
  const cache = resolve(root, 'cache'), out = resolve(root, 'dSYMs'), dwarf = 'Contents/Resources/DWARF';
  const env = { POLARIS_APP_RUST_TARGET: root, DWARF_DSYM_FOLDER_PATH: out, ACTION: 'install', WRAPPER_EXTENSION: 'app' };
  mkdirSync(resolve(cache, dwarf), { recursive: true });
  mkdirSync(resolve(root, triple, 'release'), { recursive: true });
  symlinkSync(cache, resolve(root, triple, 'release', lib + '.dSYM'), 'junction');
  writeFileSync(resolve(cache, dwarf, lib), 'symbols');
  const uuid = randomUUID().toUpperCase();
  const probe = async () => 'UUID: ' + uuid + ' (arm64) PolarisTailnetPolicy';
  await assert.rejects(stageTailnetSymbols(env, triple, randomUUID(), probe), /dSYM UUID differs/);
  await stageTailnetSymbols(env, triple, uuid, probe);
  assert.equal(readFileSync(resolve(cache, dwarf, lib), 'utf8'), 'symbols');
  rmSync(cache, { recursive: true });
  assert.equal(readFileSync(resolve(out, 'PolarisTailnetPolicy.framework.dSYM', dwarf, 'PolarisTailnetPolicy'), 'utf8'), 'symbols');
});

test('the iOS product uses the UIKit entry and native VPN service', () => {
  const service = original('crates/ios-services/ios/Sources/VpnService.swift');
  assert.doesNotMatch(service, /WKWebView|import WebKit|callAsyncJavaScript/);
  assert.match(service, /func authenticateDeviceOwner\(/);
  assert.match(service, /func observeStatusEvents\(/);
  const spec = original(project + 'project.yml');
  const xcode = original(project + 'polaris.xcodeproj/project.pbxproj');
  for (const project of [spec, xcode]) assert.doesNotMatch(project, /WebKit\.framework/);
  const scene = original(project + 'polaris_iOS/PolarisSceneDelegate.swift');
  assert.ok(scene.includes('polaris_ios_optional_alerts_enabled()'));
  assert.ok(original(project + 'polaris_iOS/PolarisMetalContent.swift').includes('polaris_ios_surface_create('));
  assert.match(original(project + 'polaris_iOS/PolarisSlint.h'), /void polaris_set_routing\(/);
  assert.match(original('app/src/ios_quick_routing.rs'), /#\[no_mangle\]\s+unsafe extern "C" fn polaris_set_routing\(/);
  for (const source of [xcode, spec]) {
    assert.match(source, /Verify Native Rust Archive/);
    assert.match(source, /apple-rust\.mjs[^\n]+ verify/);
  }
  assert.match(original(project + 'Sources/polaris/main.mm'), /UIApplicationMain\(argc, argv, nil, @"PolarisAppDelegate"\)/);
  assert.match(scene, /Self\.ready = sandbox\?\.withCString \{ polaris_ios_start\(\$0\) \} \?\? polaris_ios_start\(nil\)/);
  assert.match(scene, /QuickConnectRequest\.claim\(/);
  assert.match(scene, /QuickConnectRequest\.complete\(handled: handled\)/);
  // UIKit selects the destination. The four activity sections live in its content.
  assert.match(scene, /let index = route == 5 \? 3 : route/);
  assert.match(original('ui/slint/screens/dashboard.slint'),
    /if root\.mobile-activity-tabs && !root\.connection-details-open: MobileActivityTabs \{/);
  assert.match(scene, /func revealIfReady\([\s\S]+guard active, protectedDataAvailable, readyFrame/);
  assert.match(scene, /guard let self, active, protectedDataAvailable,\s+generation == receipt/);
});

test('the iOS service preserves the native request and both event channels', () => {
  const sources = 'crates/ios-services/ios/Sources/';
  const service = original(sources + 'VpnService.swift');
  const codec = original(sources + 'NativeServiceRequest.swift');
  assert.match(service, /func dispatch\(_ request: NativeServiceRequest\)[\s\S]+requests\.async/);
  assert.match(service, /ruleCheckEvents: NativeServiceChannel\?/);
  assert.match(service, /struct StatusEventsArgs: Decodable \{ let events: NativeServiceChannel \}/);
  assert.match(codec, /reply\(true, "null"\)/);
  assert.match(codec, /\["message": message\]/);
  const routes = [...service.matchAll(/case "(\w+)": (\w+)\(request\)/g)];
  assert.ok(routes.length > 0);
  for (const [, name, target] of routes) {
    assert.equal(name, target);
    assert.match(service, new RegExp('private func ' + target + '\\(_ invoke: NativeServiceRequest\\)'));
  }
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
