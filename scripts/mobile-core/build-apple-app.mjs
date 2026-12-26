#!/usr/bin/env node
// Explicit App + PacketTunnel compile/link entry, with original source proof.
import { fstatSync, linkSync, lstatSync, mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { basename, dirname, isAbsolute, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { performance } from 'node:perf_hooks';
import { parseArgs } from 'node:util';
import { canonical, decode, load, require as demand, ROOT } from './fork-input.mjs';
import { filePin, parsePlist, readPinned, readReceipt, receiptDigest } from './component-admission.mjs';
import { appleLink, inspectAppleCarrier, materializeAppleResources, readAppleDevelopmentIdentity,
  TAILNET_POLICY } from './mobile-consumption.mjs';
import { createNativeRunner, nativeCapacity, nativeEnvironment, privateDir, progressWrite } from './native-runner.mjs';
import { resolveAppleDeveloper } from './producer.mjs';
import { pinned } from './source-admission.mjs';
import { verifyBrandSource } from '../brand-source.mjs';
import { observeTLS, writeReceipt } from './apple-admission.mjs';

const SCRIPT_ROOT = join(ROOT, 'scripts/mobile-core');
const TOOLS = ['source', 'go', 'gomobile', 'gobind'];
const REQUIRED = [...TOOLS, 'work', 'cache'];
const SDK_BY_SLOT = new Map([['device-arm64', 'iphoneos'], ['sim-arm64', 'iphonesimulator']]);
const DEVELOPMENT_TARGETS = [
  ['app', 'polaris_iOS', 'development-app-profile', 'identifier'],
  ['extension', 'polaris_PacketTunnel', 'development-tunnel-profile', 'packetTunnel'],
  ['quickControls', 'polaris_QuickControls', 'development-controls-profile', 'quickControls'],
];
const APPLE_PHASES = new Set(['component-build-or-revalidate', 'component-link-input',
  'rust-target-build', 'host-swift-controls', 'app-extension-archive', 'final-carrier-inspection']);
const APP_LINKMAP = 'Polaris-App-LinkMap.txt';
const PACKET_TUNNEL_LINKMAP = 'PolarisPacketTunnel-LinkMap.txt';
const SWIFT_BRIDGES = ['_polaris_ios_initialize_services', '_polaris_ios_dispatch_service'];
const same = (left, right) => Buffer.from(canonical(left)).equals(Buffer.from(canonical(right)));

async function hostSwiftControls(root, appEnv, run) {
  const host = process.arch === 'arm64' ? 'arm64' : process.arch === 'x64' ? 'x86_64' : null;
  demand(host, 'unsupported actual Mac control architecture');
  const cfg = decode(pinned(join(ROOT, 'app/product.json'), 65536).bytes);
  const minimum = cfg.bundle.macOS.minimumSystemVersion;
  demand(typeof minimum === 'string' && /^[0-9]+\.[0-9]+(?:\.[0-9]+)?$/u.test(minimum),
    'explicit Mac control deployment target required');
  const env = { ...appEnv };
  delete env.IPHONEOS_DEPLOYMENT_TARGET;
  const sdk = (await run(['xcrun', '--sdk', 'macosx', '--show-sdk-path'], { env })).trim();
  demand(isAbsolute(sdk) && statSync(sdk).isDirectory(), 'actual host Mac SDK required');
  Object.assign(env, { SDKROOT: sdk, PLATFORM_NAME: 'macosx', ARCHS: host, MACOSX_DEPLOYMENT_TARGET: minimum });
  const unit = join(root, 'measurement-conditions-test');
  const services = join(ROOT, 'crates/ios-services/ios');
  await run(['xcrun', '--sdk', 'macosx', 'swiftc', '-sdk', sdk, '-target', host + '-apple-macosx' + minimum,
    '-parse-as-library', join(services, 'Sources/MeasurementDeviceState.swift'),
    join(services, 'Tests/DeviceConditionsTests.swift'), '-o', unit],
  { env, log: join(root, 'original-swift-control-build.log'), capture: 'none' });
  await run([unit], { env, log: join(root, 'original-swift-control-run.log'), capture: 'none' });
}

const MAX_FILES = 65_536, MAX_BYTES = 4 * 1024 ** 3;

function checkedRelative(name) {
  demand(typeof name === 'string' && name.length && !/[\\\0]/.test(name) && Buffer.byteLength(name) <= 4096
    && name.split('/').every(part => part.length && part !== '.' && part !== '..' && Buffer.byteLength(part) <= 255),
  'unsafe App member');
  return name;
}

// A NUL-delimited list and no recursion keep the native ZIP writer confined to
// the selected names. Keep the temporary archive on the destination filesystem;
// a final hardlink atomically claims the output without replacing earlier bytes.
async function writeArchiveZip(root, output, entries, runner) {
  demand(Array.isArray(entries) && entries.length > 0 && entries.length <= MAX_FILES
    && new Set(entries).size === entries.length,
  'bounded distinct ZIP inventory required');
  for (const entry of entries) checkedRelative(entry);
  const folder = mkdtempSync(join(dirname(output), '.selected-zip-'));
  try {
    const list = join(folder, 'members'), staged = join(folder, 'owned.zip');
    writeFileSync(list, entries.join('\0') + '\0', { flag: 'wx', mode: 0o600 });
    // Darwin tar pads ZIP written to a pipe. Direct output preserves its exact
    // end record, while Darwin Bash's 1024-byte RLIMIT_FSIZE units cap the write.
    const result = await runner.runBounded(['/bin/bash', '-c', 'ulimit -f "$1" || exit; shift; exec /usr/bin/tar "$@"',
      'bounded-apple-zip', String(Math.floor(MAX_BYTES / 1024)), '-c', '--format', 'zip', '--no-recursion',
      '-f', staged, '--null', '-T', list], {
      cwd: root, env: { ...process.env, COPYFILE_DISABLE: '1' }, stdoutLimit: 16 * 1024, stderrLimit: 256 * 1024,
    });
    demand(result.complete, 'native bounded ZIP production did not complete');
    const info = lstatSync(staged);
    demand(info.isFile() && info.size > 0 && info.size <= MAX_BYTES, 'native bounded ZIP production did not complete');
    linkSync(staged, output);
  } finally { rmSync(folder, { recursive: true, force: true }); }
}

async function zipApp(app, root, output, runner) {
  const view = mkdtempSync(join(root, 'ipa-view-'));
  const entries = [];
  const visit = (original, staged) => {
    const info = lstatSync(original);
    demand(!info.isSymbolicLink(), 'archived App contains a redirected entry');
    if (info.isDirectory()) {
      mkdirSync(staged, { recursive: true, mode: 0o700 });
      for (const name of readdirSync(original).sort()) visit(join(original, name), join(staged, name));
    } else {
      demand(info.isFile(), 'archived App contains a non-regular entry');
      // Same-filesystem snapshot: no extra App bytes or archive mutation.
      linkSync(original, staged);
      entries.push(relative(view, staged));
    }
  };
  try {
    visit(app, join(view, 'Payload', basename(app)));
    await writeArchiveZip(view, output, entries.sort(), runner);
  } finally {
    rmSync(view, { recursive: true, force: true });
  }
}

function childrenWithSuffix(root, suffix) {
  return readdirSync(root).filter(name => name.endsWith(suffix)).map(name => join(root, name));
}

// Only the explicitly signed archive can produce this observation; the
// default device/simulator link probes deliberately make no signing claim.
export async function verifyAppleArchiveSigningTeam(app, packetTunnel, quickControls, team, run) {
  demand(typeof team === 'string' && /^[0-9A-Za-z]+$/u.test(team), 'explicit device signing team differs');
  for (const [role, bundle] of [['App', app], ['PacketTunnel', packetTunnel], ['QuickControls', quickControls]]) {
    demand(isAbsolute(bundle), 'absolute archived ' + role + ' required');
    await run(['/usr/bin/codesign', '--verify', '--strict', bundle]);
    // codesign emits display details on stderr; native run() captures stdout.
    const details = await run(['/bin/sh', '-c', 'exec /usr/bin/codesign --display --verbose=4 "$1" 2>&1',
      'polaris-signed-app', bundle]);
    const observed = details.split(/\r?\n/u).filter(line => line.startsWith('TeamIdentifier='));
    demand(observed.length === 1 && observed[0] === 'TeamIdentifier=' + team, 'archived ' + role + ' signing team differs');
  }
}

export function developmentSigningSettings(args) {
  const requested = DEVELOPMENT_TARGETS.map(([, , option]) => args[option]);
  if (!args.development) {
    demand(!args['development-local-managed'] && requested.every(value => value === undefined),
      'development profile options require --development');
    return null;
  }
  demand(!args.simulator && /^[0-9A-Za-z]+$/u.test(args['signing-team'] ?? ''),
    '--development requires a device build and an explicit signing team');
  demand(requested.every(value => /^[A-F0-9]{8}(?:-[A-F0-9]{4}){3}-[A-F0-9]{12}$/iu.test(value ?? ''))
    && new Set(requested.map(value => value.toUpperCase())).size === DEVELOPMENT_TARGETS.length,
  'three distinct development provisioning profile UUIDs required');
  const product = readAppleDevelopmentIdentity();
  const profiles = Object.fromEntries(DEVELOPMENT_TARGETS.map(([role, , option]) => [role, args[option].toUpperCase()]));
  const localManaged = args['development-local-managed'];
  const config = ['CODE_SIGN_STYLE = ' + (localManaged ? 'Automatic' : 'Manual'),
    'CODE_SIGN_IDENTITY = Apple Development', 'POLARIS_BUNDLE_ID = ' + product.identifier];
  if (localManaged) {
    config.push('PROVISIONING_PROFILE_SPECIFIER =', 'PROVISIONING_PROFILE =');
  } else {
    config.push('PROVISIONING_PROFILE_SPECIFIER = $(POLARIS_DEVELOPMENT_PROFILE_$(TARGET_NAME))',
      ...DEVELOPMENT_TARGETS.map(([role, target]) => 'POLARIS_DEVELOPMENT_PROFILE_' + target + ' = ' + profiles[role]));
  }
  return { product, profiles, config: config.join('\n') + '\n' };
}

export async function verifyDevelopmentSigning(bundles, development, team, { run, scratch }) {
  const signing = {};
  for (const [index, [role, , , productKey]] of DEVELOPMENT_TARGETS.entries()) {
    const bundle = bundles[index];
    const profile = join(bundle, 'embedded.mobileprovision');
    const observed = (await run(['/bin/bash', '-o', 'pipefail', '-c',
      '/usr/bin/security cms -D -i "$1" | /usr/bin/plutil -extract UUID raw -o - -',
      'polaris-development-profile', profile])).trim().toUpperCase();
    demand(observed === development.profiles[role], 'embedded development profile differs: ' + role);
    const entitlements = await run(['/usr/bin/codesign', '--display', '--entitlements', '-', '--xml', bundle]);
    const ent = await parsePlist(Buffer.from(entitlements), { run, scratch });
    const bundleId = development.product[productKey];
    const appId = ent['application-identifier'];
    demand(typeof appId === 'string' && appId.slice(appId.indexOf('.') + 1) === bundleId
      && ent['com.apple.developer.team-identifier'] === team
      && ent['get-task-allow'] === true
      && same(ent['com.apple.security.application-groups'] ?? [], [development.product.group])
      && ent['com.apple.developer.networking.networkextension']?.includes('packet-tunnel-provider')
      && (role === 'quickControls' || ent['com.apple.developer.networking.wifi-info'] === true),
    'archived development entitlements differ: ' + role);
    signing[role] = { bundleIdentifier: bundleId, profileUuid: observed, embeddedProfile: filePin(profile) };
  }
  return signing;
}

function linkmaps(root) {
  const result = [];
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    const path = join(root, entry.name);
    if (entry.isDirectory()) result.push(...linkmaps(path));
    else if (entry.name === APP_LINKMAP || entry.name === PACKET_TUNNEL_LINKMAP) result.push(path);
  }
  return result;
}

export function verifyAppleSwiftLinkmapDefinitions(bytes) {
  // ld writes raw literal bytes. Preserve byte boundaries when matching the ASCII symbol rows.
  const text = bytes.toString('latin1');
  const table = /^# Symbols:[ \t]*\r?$/mu.exec(text);
  demand(table, 'actual App link map symbol table required');
  const live = text.slice(table.index + table[0].length).split(/^# Dead Stripped Symbols:[ \t]*\r?$/mu, 1)[0];
  for (const bridge of SWIFT_BRIDGES) {
    const row = new RegExp(
      '^0x0*[1-9a-fA-F][0-9a-fA-F]*[ \t]+0x[0-9a-fA-F]+[ \t]+\\[[ \t]*[0-9]+\\][ \t]+' + bridge + '[ \t]*\r?$', 'mu');
    demand(row.test(live), 'actual linked Swift bridge definition missing: ' + bridge);
  }
  return [...SWIFT_BRIDGES];
}

async function main() {
  const { values: args } = parseArgs({ options: {
    ...Object.fromEntries([...REQUIRED, 'developer', 'simulator-arch', 'signing-team', 'component-work', 'rust-target',
      'slot', 'progress-fd', ...DEVELOPMENT_TARGETS.map(([, , option]) => option)].map(name => [name, { type: 'string' }])),
    simulator: { type: 'boolean' },
    development: { type: 'boolean' },
    'development-local-managed': { type: 'boolean' },
  } });
  demand(REQUIRED.every(name => args[name]), 'explicit source, tools, work and cache are required');
  const development = developmentSigningSettings(args);
  verifyBrandSource(ROOT);
  demand(process.platform === 'darwin', 'Apple App producer requires the selected Mac host');
  demand(args['simulator-arch'] === undefined || args['simulator-arch'] === 'arm64', 'unsupported simulator architecture');
  const slot = args.simulator ? 'sim-arm64' : 'device-arm64';
  demand(args.slot === undefined || args.slot === slot, 'selected carrier slot differs');
  const platform = SDK_BY_SLOT.get(slot);
  let progressFd;
  if (args['progress-fd'] !== undefined) {
    progressFd = Number(args['progress-fd']);
    demand(/^[0-9]+$/u.test(args['progress-fd']) && Number.isSafeInteger(progressFd) && progressFd > 2
      && progressFd !== Number(process.env.POLARIS_BUILD_RESERVATION_FD), 'dedicated Apple progress descriptor required');
    fstatSync(progressFd);
  }
  const runner = createNativeRunner({ borrowedProgressFd: progressFd });
  let phase;
  const run = (argv, options) => runner.run(argv, { observationFd: progressFd,
    observationPhase: phase, observationSlot: slot, ...options });
  const developer = await resolveAppleDeveloper(run, args.developer);
  async function timed(name, action) {
    demand(APPLE_PHASES.has(name), 'unknown Apple progress phase');
    const previous = phase;
    phase = name;
    const opened = performance.now();
    const report = (event, completed = null) => {
      const row = { phase: name, slot, event, pid: process.pid,
        elapsedSeconds: Math.round(performance.now() - opened) / 1000, completed,
        scope: 'phase wait observation only; not compiler liveness or carrier acceptance' };
      if (progressFd === undefined) console.log('APPLE_PHASE_PROGRESS=' + JSON.stringify(row));
      else progressWrite(progressFd, 'APPLE_PHASE_PROGRESS=', row);
    };
    let complete = false, primary, observerError, timer;
    try {
      report('start');
      timer = setInterval(() => {
        try { report('waiting'); } catch (error) { observerError ??= error; }
      }, 30000);
      const result = await action();
      if (observerError) throw new Error('Apple phase observation failed', { cause: observerError });
      complete = true;
      return result;
    } catch (error) {
      primary = error;
      throw error;
    } finally {
      clearInterval(timer);
      phase = previous;
      try { report('end', complete); } catch (error) { if (!primary) throw error; }
    }
  }

  const value = load();
  const root = privateDir(args.work), cache = privateDir(args.cache);
  const component = privateDir(args['component-work'] ?? join(root, 'component'));
  const rustTarget = privateDir(args['rust-target'] ?? join(root, 'rust-target'));
  demand(new Set([root, cache, component, rustTarget].map(path => statSync(path).dev)).size === 1,
    'App/component/Rust/cache slots must share the reserved filesystem');
  const lease = (work, data, action, settings) => runner.withLease(work, data, value, action, settings);
  await lease(root, cache, async () => { await materializeAppleResources(); });
  const argv = [process.execPath, join(SCRIPT_ROOT, 'producer.mjs'), 'apple',
    ...TOOLS.flatMap(name => ['--' + name, args[name]]), '--developer', developer, '--work', component, '--cache', cache];
  await timed('component-build-or-revalidate', () => run(argv,
    { log: join(root, 'original-component-runner.log'), capture: 'none', downstreamCleanupSeconds: 25 }));

  const link = join(root, 'apple-link-input.json'), receiptPath = join(component, 'component-receipt.json');
  const componentCache = readReceipt(receiptPath).nativeInputs.cache;
  if (!lstatSync(link, { throwIfNoEntry: false })) {
    await timed('component-link-input', () => appleLink({
      component: join(component, 'Libbox.xcframework'), receiptPath, work: privateDir(join(root, 'link-work')),
      cache: componentCache, output: link, run, runner,
    }));
  }
  const build = async () => {
    let env = { ...process.env, DEVELOPER_DIR: developer, POLARIS_LIBBOX_GENERATION_ROOT: component,
      POLARIS_MOBILE_LINK_INPUT: link, POLARIS_MOBILE_LINK_INPUT_SHA256: filePin(link).sha256,
      POLARIS_MOBILE_SCRATCH: privateDir(join(root, 'link-check')), POLARIS_FORMAL_APP_BUILD: '1',
      POLARIS_APP_WORK: root, POLARIS_APP_RUST_TARGET: rustTarget, PLATFORM_NAME: platform, CONFIGURATION: 'release',
      ARCHS: 'arm64' };
    env.SDKROOT = (await run(['xcrun', '--sdk', platform, '--show-sdk-path'], { env })).trim();
    const observation = nativeCapacity();
    console.log(JSON.stringify({ phase: 'apple-app-build-capacity-sample', capacity: observation }));
    const applied = nativeEnvironment(env, observation);
    env = applied.env;
    console.log('NATIVE_CAPACITY_OBSERVATION=' + JSON.stringify(applied.observation));
    await timed('rust-target-build', () => run([process.execPath, join(SCRIPT_ROOT, 'apple-rust.mjs'), 'build'], { env,
      log: join(root, 'original-rust-entry.log'), capture: 'none', downstreamCleanupSeconds: 25 }));
    if (!args.simulator) await timed('host-swift-controls', () => hostSwiftControls(root, env, run));
    const tlsRoot = privateDir(join(root, 'tls-link-input'));
    const tlsEnv = { ...env, DERIVED_FILE_DIR: tlsRoot };
    await observeTLS('prepare', tlsEnv, join(root, 'original-tls-prepare.log'), runner, run);
    Object.assign(env, { POLARIS_TLS_PREPARED_ROOT: tlsRoot,
      POLARIS_TLS_PREPARED_SHA256: filePin(join(tlsRoot, 'PolarisTLSFingerprintLinker.json')).sha256 });
    const derived = privateDir(join(root, 'derived-data')), archive = join(root, 'Polaris.xcarchive');
    demand(!lstatSync(archive, { throwIfNoEntry: false }), 'existing actual archive must not be overwritten');
    const command = ['xcodebuild', '-project', join(ROOT, 'app/mobile/apple/polaris.xcodeproj'), '-scheme', 'polaris_iOS',
      '-configuration', 'release', '-derivedDataPath', derived,
      '-jobs', String(applied.observation.appliedEnvironment.CARGO_BUILD_JOBS), '-destination',
      args.simulator ? 'generic/platform=iOS Simulator' : 'generic/platform=iOS',
      '-archivePath', archive, 'archive', 'LD_GENERATE_MAP_FILE=YES'];
    if (args.simulator) command.push('ARCHS=arm64', 'ONLY_ACTIVE_ARCH=YES');
    if (development) {
      const config = join(root, 'development-signing.xcconfig');
      writeFileSync(config, development.config, { flag: 'wx', mode: 0o600 });
      command.splice(1, 0, '-xcconfig', config);
    }
    if (args['signing-team']) {
      demand(!args.simulator && /^[0-9A-Za-z]+$/u.test(args['signing-team']), 'explicit device signing team differs');
      command.push('DEVELOPMENT_TEAM=' + args['signing-team']);
    } else command.push('CODE_SIGNING_ALLOWED=NO', 'CODE_SIGNING_REQUIRED=NO');
    await timed('app-extension-archive', () => run(command,
      { env, log: join(root, 'original-app-extension-link.log'), capture: 'none' }));
    const apps = childrenWithSuffix(join(archive, 'Products/Applications'), '.app');
    demand(apps.length === 1 && lstatSync(apps[0]).isDirectory(), 'actual archived host App required');
    const extensions = childrenWithSuffix(join(apps[0], 'PlugIns'), '.appex')
      .filter(path => basename(path) !== 'PolarisQuickControls.appex');
    demand(extensions.length === 1 && lstatSync(extensions[0]).isDirectory(), 'one actual PacketTunnel archive required');
    let developmentSigning;
    if (args['signing-team']) {
      const quickControls = join(apps[0], 'PlugIns', 'PolarisQuickControls.appex');
      demand(lstatSync(quickControls, { throwIfNoEntry: false })?.isDirectory(), 'actual QuickControls archive required');
      const signingRun = command => run(command, { env });
      await verifyAppleArchiveSigningTeam(apps[0], extensions[0], quickControls, args['signing-team'], signingRun);
      if (development) {
        developmentSigning = await verifyDevelopmentSigning([apps[0], extensions[0], quickControls],
          development, args['signing-team'], { run: signingRun, scratch: privateDir(join(root, 'development-signing')) });
      }
    }
    const info = await parsePlist(pinned(join(extensions[0], 'Info.plist'), 65536).bytes,
      { run, scratch: privateDir(join(root, 'carrier-plist')) });
    const executable = info.CFBundleExecutable;
    demand(typeof executable === 'string' && executable.length > 0 && basename(executable) === executable,
      'PacketTunnel executable name differs');
    await observeTLS('verify', { ...env, DERIVED_FILE_DIR: tlsRoot,
      TARGET_BUILD_DIR: extensions[0], EXECUTABLE_PATH: executable },
    join(root, 'original-tls-final-verify.log'), runner, run);
    const maps = linkmaps(derived);
    const appMaps = maps.filter(path => basename(path) === APP_LINKMAP);
    const tunnelMaps = maps.filter(path => basename(path) === PACKET_TUNNEL_LINKMAP);
    demand(appMaps.length === 1, 'one actual App link map required');
    demand(tunnelMaps.length === 1, 'one actual extension link map required');
    const { bytes: appMapBytes, pin: appMapPin } = readPinned(appMaps[0]);
    const swiftBridgeDefinitions = verifyAppleSwiftLinkmapDefinitions(appMapBytes);
    const suffix = development ? '-development' : '-app-link-probe';
    const ipa = join(root, 'polaris-box-' + value.version + suffix + '.ipa');
    demand(!lstatSync(ipa, { throwIfNoEntry: false }), 'existing carrier must not be overwritten');
    await zipApp(apps[0], root, ipa, runner);
    const final = await timed('final-carrier-inspection', () => inspectAppleCarrier({
      ipa, linkPath: link, linkSha: filePin(link).sha256, linkmap: tunnelMaps[0], receiptPath,
      scratch: privateDir(join(root, 'final-check')), derived, simulatorArch: args.simulator ? 'arm64' : undefined,
      developmentSigning, run: (argv, options) => run(argv, { env, ...options }), runner,
    }));
    const rustReceipts = childrenWithSuffix(root, '.json').filter(path => basename(path).startsWith('rust-'));
    demand(rustReceipts.length === 1, 'one actual Rust target receipt required');
    const rust = readReceipt(rustReceipts[0]);
    const { fingerprint, ...body } = rust;
    demand(same(rust.App, final.App) && fingerprint === receiptDigest(body),
      'actual Rust/App source receipt differs');
    const policyFramework = join(apps[0], 'Frameworks', TAILNET_POLICY + '.framework');
    const policyBinary = join(policyFramework, TAILNET_POLICY);
    const policyPin = ({ bytes, sha256 }) => ({ bytes, sha256 });
    const { framework, installName, uuid, bridges } = rust.tailnetPolicy;
    const { binary, info: policyInfo, ...identity } = final.tailnetPolicy;
    demand((lstatSync(policyBinary).mode & 0o111) !== 0 && same(filePin(policyBinary), binary)
      && same(policyInfo, policyPin(framework.info)) && (args['signing-team'] || same(binary, policyPin(framework.binary)))
      && same(identity, { installName, uuid, bridges }),
    'archived PacketTunnel policy differs from compiled Rust');
    if (args['signing-team']) await run(['codesign', '--verify', '--strict', policyFramework], { env });
    final.rustInput = { receipt: rustReceipts[0], ...filePin(rustReceipts[0]) };
    demand(same(filePin(appMaps[0]), appMapPin), 'actual App link map changed');
    final.appLinkmap = { ...appMapPin, swiftBridgeDefinitions };
    if (developmentSigning) final.developmentSigning = developmentSigning;
    final.fingerprint = receiptDigest(final);
    const output = join(root, 'app-carrier.json');
    demand(!lstatSync(output, { throwIfNoEntry: false }), 'final carrier receipt already frozen');
    writeReceipt(output, final);
    console.log('Actual App/PacketTunnel carrier/source predicate completed; device/signature trust remains separate');
  };
  await lease(root, cache, componentCache === cache ? build
    : () => runner.withSlotLocks(component, componentCache, build));
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  try { await main(); } catch (error) { console.error(error.message); process.exitCode = 1; }
}
