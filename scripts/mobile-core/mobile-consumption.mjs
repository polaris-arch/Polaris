import { createHash } from 'node:crypto';
import { chmodSync, constants, copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readdirSync,
  realpathSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { parseArgs } from 'node:util';
import { pathToFileURL } from 'node:url';

import { APPLE, ROOT, appleVersionRaw, demand, equal, filePin, inspectAar, inspectFramework, inspectionStage,
  openComponentZip, parsePlist, readPinned, readReceipt, receiptDigest, receiptPolicy, verifyNativeInputs,
  within, AppleBuildInfoBatch } from './component-admission.mjs';
import { writeReceipt } from './apple-admission.mjs';
import { pinned, readMobileSource, sourceObservation } from './source-admission.mjs';

const sha = raw => createHash('sha256').update(raw).digest('hex');
const utf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
export const TAILNET_POLICY = 'PolarisTailnetPolicy';
export const TAILNET_INSTALL_NAME = '@rpath/' + TAILNET_POLICY + '.framework/' + TAILNET_POLICY;
export const TAILNET_BRIDGES = ['close', 'free_plan', 'open', 'plan', 'settle']
  .map(name => '_polaris_ios_tailnet_' + name);
function validFingerprint({ fingerprint, ...proof }) {
  return fingerprint === receiptDigest(proof);
}

export async function verifyOriginal({
  component, receiptPath, platform, tools = {}, scratch, run, inspectionProgress,
}) {
  const source = readMobileSource(), receipt = readReceipt(receiptPath);
  demand(receipt.schema === 'polaris-mobile-component-v1' && ['android', 'apple'].includes(platform) &&
    receipt.platform === platform && receipt.sourceOverlay === 0,
  'old/CLI/diagnostic mobile component receipt rejected');
  demand(validFingerprint(receipt), 'component receipt changed');
  const binding = receipt.input;
  demand(equal(binding?.sourceContract, source) && equal(binding.sourceObservation, sourceObservation(source)) &&
    binding.sourceOverlay === 0, 'mobile component source input differs');
  await verifyNativeInputs({ facts: receipt.nativeInputs, log: join(dirname(component), 'original-bind.log'),
    output: receipt.output });
  const expectedId = 'polaris-mobile-' + receiptDigest(binding);
  const graph = binding.moduleGraph;
  let observed;
  if (platform === 'android') {
    for (const name of ['go', 'javap', 'readelf']) demand(tools[name], 'actual verifier tool missing: ' + name);
    observed = await inspectAar({ aar: component, source, graph, tools, run, scratch, expectedId,
      originalOutput: receipt.output });
  } else {
    observed = await inspectFramework({ framework: component, source, graph, expectedId, run, scratch, inspectionProgress });
  }
  if (!equal(observed, receipt.output)) {
    const changed = [...new Set([...Object.keys(observed), ...Object.keys(receipt.output)])]
      .filter(key => !equal(observed[key], receipt.output[key])).sort();
    throw new Error('actual component bytes/API/native identity differ; fields=' + JSON.stringify(changed) +
      (platform === 'apple' ? '; originalRawHeaders={}' : ''));
  }
  return receipt;
}

async function nativeRunner(runner) {
  if (runner) return runner;
  const { createNativeRunner } = await import('./native-runner.mjs');
  return createNativeRunner();
}

export async function appIdentity({ runner, run } = {}) {
  const { gitEnvironment } = await import('./fork-input.mjs');
  if (!run) ({ run } = await nativeRunner(runner));
  const env = gitEnvironment();
  const changes = await run(['git', 'status', '--porcelain=v1', '--untracked-files=all'], { cwd: ROOT, env });
  demand(!changes, 'App consumer source is not frozen:\n' + changes);
  const { consumer, shared } = receiptPolicy.sourceFiles;
  return { candidate: (await run(['git', 'rev-parse', 'HEAD'], { cwd: ROOT, env })).trim(),
    consumerCode: Object.fromEntries([...consumer, ...shared].map(name => [name, filePin(join(ROOT, name))])) };
}

function protectedParents(path) {
  demand(within(ROOT, path), 'App input escaped checkout');
  for (let current = path; ; current = dirname(current)) {
    demand(!lstatSync(current, { throwIfNoEntry: false })?.isSymbolicLink(), 'App input parent redirected');
    if (current === ROOT) break;
  }
}

const androidReceipt = join(ROOT, 'scripts/mobile-core/android-consumption.json');

export async function materializeAndroid({ component, receiptPath, tools, work, cache, runner, run, lease }) {
  runner = await nativeRunner(runner);
  run ??= runner.run;
  lease ??= runner.withLease;
  return lease(work, cache, readMobileSource(), async (ownedWork, ownedCache) => {
    demand(realpathSync(readReceipt(receiptPath).nativeInputs.cache) === ownedCache,
      'consumer must hold the actual producer cache lease');
    const receipt = await verifyOriginal({ component, receiptPath, platform: 'android', tools, scratch: ownedWork, run });
    const identity = await appIdentity({ runner, run });
    const dest = join(ROOT, 'app/mobile/android/app/libs/libbox.aar');
    protectedParents(dirname(dest));
    mkdirSync(dirname(dest), { recursive: true });
    const stage = join(ownedWork, 'app-libbox.aar');
    const stagedReceipt = join(ownedWork, 'stage-app-consumption.json');
    const items = [[stage, dest], [stagedReceipt, androidReceipt]];
    const { recover, install } = await import('./transaction.mjs');
    await recover(items, ownedWork);
    if (existsSync(dest) && existsSync(androidReceipt)) {
      const existing = readReceipt(androidReceipt);
      if (existing.componentFingerprint === receipt.fingerprint && equal(existing.App, identity) &&
        validFingerprint(existing) && equal(existing.output, receipt.output) &&
        existing.sourceOverlay === 0 && equal(filePin(dest), receipt.output.artifact)) return existing;
    }
    demand(!existsSync(stage) && !lstatSync(stage, { throwIfNoEntry: false }), 'unaccepted materialization stage retained');
    copyFileSync(component, stage, constants.COPYFILE_EXCL);
    demand(equal(filePin(stage), receipt.output.artifact), 'materialization copy changed');
    const facts = { schema: 'polaris-mobile-app-input-v1', platform: 'android', App: identity,
      producerCandidate: receipt.input.producer.candidate, componentReceiptSha256: filePin(receiptPath).sha256,
      componentFingerprint: receipt.fingerprint, output: receipt.output, sourceOverlay: 0 };
    facts.fingerprint = receiptDigest(facts);
    writeReceipt(stagedReceipt, facts);
    await install(items, ownedWork, async () => {
      demand(equal(filePin(dest), receipt.output.artifact) && equal(await appIdentity({ runner, run }), identity),
        'installed input or consumer source changed');
      demand(equal(readReceipt(androidReceipt), facts), 'installed consumption receipt changed');
    });
    return facts;
  });
}

const APPLE_GEO_SOURCE = 'resources/data';
const APPLE_NOTICES = ['THIRD-PARTY-LICENSES.md', 'NOTICE', 'LICENSE'];
const APPLE_PROJECT = 'app/mobile/apple';

export function appleReleaseIdentity(project, generatedProject) {
  // Narrow readers for the checked-in XcodeGen project settings and generated
  // XCBuildConfiguration. Do not infer expected identity from the archive.
  const release = [...project.matchAll(/^settings:\r?\n(?:(?: {2}base:| {4}[^\r\n]+)\r?\n)* {2}configs:\r?\n(?:(?: {4}debug:| {6}[^\r\n]+)\r?\n)* {4}release:\r?\n {6}POLARIS_BUNDLE_ID: ([a-z0-9]+(?:\.[a-z0-9]+)+)\r?$/gmu)];
  const prefixes = [...project.matchAll(/^ {2}bundleIdPrefix: ([a-z0-9]+(?:\.[a-z0-9]+)+)\r?$/gmu)];
  const generated = [...generatedProject.matchAll(/^\t{2}[A-F0-9]{24} \/\* release \*\/ = \{\r?\n([\s\S]*?)^\t{2}\};\r?$/gmu)]
    .filter(([, body]) => /^\t{3}isa = XCBuildConfiguration;\r?$/mu.test(body) && /^\t{3}name = release;\r?$/mu.test(body))
    .flatMap(([, body]) => [...body.matchAll(/^\t{4}POLARIS_BUNDLE_ID = ([a-z0-9]+(?:\.[a-z0-9]+)+);\r?$/gmu)]);
  const identifier = release[0]?.[1];
  demand(release.length === 1 && prefixes.length === 1 && identifier === prefixes[0][1]
    && generated.length === 1 && identifier === generated[0][1], 'native iOS release product identity differs');
  return { identifier, group: 'group.' + identifier,
    packetTunnel: identifier + '.PacketTunnel', quickControls: identifier + '.QuickControls' };
}

function readAppleProjectIdentity(identity) {
  const read = name => utf8.decode(pinned(join(ROOT, APPLE_PROJECT, name), 1024 ** 2).bytes);
  return identity(read('project.yml'), read('polaris.xcodeproj/project.pbxproj'));
}

export function readAppleReleaseIdentity() {
  return readAppleProjectIdentity(appleReleaseIdentity);
}

export function appleDevelopmentIdentity(project, generatedProject) {
  const release = appleReleaseIdentity(project, generatedProject);
  const debug = [...project.matchAll(/^settings:\r?\n(?:(?: {2}base:| {4}[^\r\n]+)\r?\n)* {2}configs:\r?\n {4}debug:\r?\n {6}POLARIS_BUNDLE_ID: ([a-z0-9]+(?:\.[a-z0-9]+)+)\r?$/gmu)];
  const generated = [...generatedProject.matchAll(/^\t{2}[A-F0-9]{24} \/\* debug \*\/ = \{\r?\n([\s\S]*?)^\t{2}\};\r?$/gmu)]
    .filter(([, body]) => /^\t{3}isa = XCBuildConfiguration;\r?$/mu.test(body) && /^\t{3}name = debug;\r?$/mu.test(body))
    .flatMap(([, body]) => [...body.matchAll(/^\t{4}POLARIS_BUNDLE_ID = ([a-z0-9]+(?:\.[a-z0-9]+)+);\r?$/gmu)]);
  const identifier = release.identifier + '.debug';
  demand(debug.length === 1 && debug[0][1] === identifier && generated.length === 1
    && generated[0][1] === identifier, 'native iOS development product identity differs');
  return { identifier, group: 'group.' + identifier,
    packetTunnel: identifier + '.PacketTunnel', quickControls: identifier + '.QuickControls' };
}

export function readAppleDevelopmentIdentity() {
  return readAppleProjectIdentity(appleDevelopmentIdentity);
}

export function appleResourceInputs() {
  const data = join(ROOT, APPLE_GEO_SOURCE);
  demand(lstatSync(data).isDirectory(), 'real geo resource directory required');
  const geo = readdirSync(data).sort();
  demand(geo.length > 0 && geo.every(name => name.endsWith('.srs')), 'geo resource inventory required');
  const sources = [...geo.map(name => APPLE_GEO_SOURCE + '/' + name), ...APPLE_NOTICES];
  return Object.fromEntries(sources.map(source => {
    const path = join(ROOT, source);
    protectedParents(path);
    const { bytes, pin } = readPinned(path);
    if (source.endsWith('.srs')) demand(bytes.subarray(0, 3).equals(Buffer.from('SRS')), 'resource geo bytes lack SRS magic');
    // Pin the installed mode independently of the checkout's umask.
    return ['_up_/' + source, { source, ...pin, mode: 0o644 }];
  }));
}

const appleAssets = join(ROOT, 'app/mobile/apple/assets');
const pinFields = ({ bytes, sha256 }) => ({ bytes, sha256 });

export function appleResources() {
  const rows = appleResourceInputs();
  demand(lstatSync(appleAssets).isDirectory(), 'materialized Apple resources required before input freeze');
  const actual = new Set();
  function verify(current) {
    for (const item of readdirSync(current, { withFileTypes: true })) {
      const path = join(current, item.name), name = relative(appleAssets, path).split(sep).join('/');
      if (item.isFile()) {
        const row = rows[name];
        demand(row && equal(filePin(path), pinFields(row)) && (lstatSync(path).mode & 0o7777) === row.mode,
          'materialized Apple resource differs');
        actual.add(name);
      } else {
        demand(item.isDirectory() && Object.keys(rows).some(path => path.startsWith(name + '/')),
          'unbound Apple resource directory or redirected output');
        verify(path);
      }
    }
  }
  verify(appleAssets);
  demand(actual.size === Object.keys(rows).length, 'materialized Apple resource inventory differs');
  return rows;
}

export function materializeAppleResources() {
  const rows = appleResourceInputs();
  protectedParents(appleAssets);
  if (existsSync(appleAssets)) {
    demand(equal(appleResources(), rows), 'retained Apple resource output differs');
    return rows;
  }
  const stage = appleAssets + '.formal-stage';
  mkdirSync(stage, { mode: 0o700 });
  for (const [name, row] of Object.entries(rows)) {
    const dest = join(stage, name);
    mkdirSync(dirname(dest), { recursive: true });
    copyFileSync(join(ROOT, row.source), dest, constants.COPYFILE_EXCL);
    chmodSync(dest, row.mode);
    demand(equal(filePin(dest), pinFields(row)), 'resource copy differs');
  }
  demand(equal(appleResourceInputs(), rows), 'resource source changed during materialization');
  chmodSync(stage, 0o755);
  demand(!lstatSync(appleAssets, { throwIfNoEntry: false }), 'Apple resource output appeared during materialization');
  renameSync(stage, appleAssets);
  demand(equal(appleResources(), rows), 'installed Apple resource output differs');
  return rows;
}

export async function appleLink({ component, receiptPath, output, work, cache, runner, run, lease, inspectionProgress }) {
  runner = await nativeRunner(runner);
  run ??= runner.run;
  lease ??= runner.withLease;
  return lease(work, cache, readMobileSource(), async (ownedWork, ownedCache) => {
    demand(realpathSync(readReceipt(receiptPath).nativeInputs.cache) === ownedCache,
      'consumer must hold the actual producer cache lease');
    const receipt = await verifyOriginal({ component, receiptPath, platform: 'apple', scratch: ownedWork, run, inspectionProgress });
    const facts = { schema: 'polaris-mobile-apple-link-input-v1', App: await appIdentity({ runner, run }),
      framework: realpathSync(component), componentReceipt: realpathSync(receiptPath),
      componentReceiptSha256: filePin(receiptPath).sha256, componentFingerprint: receipt.fingerprint,
      producerInput: receipt.input, componentOutput: receipt.output, resources: appleResources(),
      staticOnly: true };
    facts.fingerprint = receiptDigest(facts);
    demand(!lstatSync(output, { throwIfNoEntry: false }), 'fixed link input already exists; do not overwrite a frozen context');
    writeReceipt(output, facts);
    return facts;
  });
}

function frozenLink(path, expectedSha) {
  demand(filePin(path).sha256 === expectedSha, 'fixed Apple link input changed');
  const link = readReceipt(path);
  demand(link.schema === 'polaris-mobile-apple-link-input-v1' && link.staticOnly === true && validFingerprint(link),
    'Apple link context differs');
  return link;
}

export async function verifyLink({ path, expectedSha, scratch, runner, run, inspectionProgress }) {
  runner = await nativeRunner(runner);
  run ??= runner.run;
  const link = frozenLink(path, expectedSha);
  demand(filePin(link.componentReceipt).sha256 === link.componentReceiptSha256, 'original component receipt changed');
  const receipt = await verifyOriginal({ component: link.framework, receiptPath: link.componentReceipt, platform: 'apple',
    scratch, run, inspectionProgress });
  demand(receipt.fingerprint === link.componentFingerprint && equal(receipt.output, link.componentOutput) &&
    equal(receipt.input.tools, link.producerInput.tools) &&
    equal(await appIdentity({ runner, run }), link.App) && equal(appleResources(), link.resources),
  'actual component/App/resource link context changed');
  return link;
}

export async function inspectAndroidCarrier({ apk, abi, r8, component, receiptPath, tools, scratch, runner, run }) {
  runner = await nativeRunner(runner);
  run ??= runner.run;
  const receipt = await verifyOriginal({ component, receiptPath, platform: 'android', tools, scratch, run });
  const material = readReceipt(androidReceipt), componentReceiptSha256 = filePin(receiptPath).sha256;
  demand(material.schema === 'polaris-mobile-app-input-v1' && material.platform === 'android' &&
    material.componentFingerprint === receipt.fingerprint && material.componentReceiptSha256 === componentReceiptSha256 &&
    equal(material.output, receipt.output) && material.sourceOverlay === 0 &&
    validFingerprint(material), 'actual materialized App input changed');
  const current = await appIdentity({ runner, run });
  demand(equal(current, material.App), 'App candidate changed after SDK materialization');
  const pins = Object.fromEntries(Object.entries(receipt.output.nativeLibraries).map(([name, row]) => [name, pinFields(row)]));
  const verify = join(ROOT, 'scripts/verify-apk.mjs');
  const payload = JSON.parse(await run([process.execPath, verify, '--sdk-payload', apk, abi, JSON.stringify(pins)], { cwd: ROOT }));
  await run([process.execPath, join(ROOT, 'scripts/assert-r8-evidence.mjs'), r8], { cwd: ROOT });
  for (const target of payload.selectedABIs) await run([process.execPath, verify, apk, '--abi', target], { cwd: ROOT });
  // The release asset contract's own object check, so unsigned and signed carriers meet it before a tag.
  // Loaded here so Apple producers, which import this module from a declared file set, do not depend on it.
  const { inspectFormalArtifact } = await import('../lib/formal-package-selection.mjs');
  await inspectFormalArtifact(apk);
  demand(equal(await appIdentity({ runner, run }), current) && equal(readReceipt(androidReceipt), material),
    'consumer input changed during final carrier inspection');
  const r8Files = {};
  function readR8(current) {
    for (const item of readdirSync(current, { withFileTypes: true })) {
      const path = join(current, item.name);
      if (item.isDirectory()) readR8(path);
      else if (statSync(path).isFile()) r8Files[relative(r8, path).split(sep).join('/')] = filePin(path);
    }
  }
  readR8(r8);
  return { schema: 'polaris-mobile-android-carrier-v1', App: current, producerCandidate: receipt.input.producer.candidate,
    componentFingerprint: receipt.fingerprint, componentReceiptSha256, apk: filePin(apk), ...payload, r8Files,
    AppCarrierValidated: true, signatureTrustValidated: false };
}

export async function staticLinkmap(text, framework, selected, derived, inspectionProgress) {
  const reads = {};
  return inspectionStage('static-linkmap', reads, inspectionProgress, () => {
    demand(['# Object files:', '# Sections:', '# Symbols:'].every(marker => text.includes(marker)),
      'actual extension linker map required');
    const original = join(framework, selected.libraryIdentifier, 'Libbox.framework/Libbox');
    const binary = realpathSync(original);
    derived = realpathSync(derived);
    demand(statSync(derived).isDirectory(), 'actual fixed derived-data directory required');
    const members = new Map();
    for (const member of selected.members) {
      if (!members.has(member.name)) members.set(member.name, []);
      members.get(member.name).push(member);
    }
    const consumed = [], pins = new Map(), resolutions = new Map();
    function originalPin(path, resolved) {
      resolutions.set(path, resolved);
      if (!pins.has(resolved)) pins.set(resolved, filePin(resolved, { observations: reads }));
      return pins.get(resolved);
    }
    const body = text.split('# Object files:', 2)[1].split('# Sections:', 1)[0];
    for (const line of body.split(/\r?\n/)) {
      const match = /^\[\s*(\d+)\]\s+(.+)\(([^()]+)\)$/.exec(line.trim());
      if (!match || !match[2].includes('Libbox.framework')) continue;
      const [, ordinal, archive, name] = match;
      const linked = realpathSync(archive);
      demand((linked === binary || within(derived, linked)) && members.has(name),
        'extension link map used a different/unbound static SDK input');
      const pin = originalPin(archive, linked);
      demand(equal(pin, selected.binary), 'extension link map used a different/unbound static SDK input');
      for (const [header, digest] of Object.entries(selected.headerSha256)) {
        const path = join(dirname(archive), 'Headers', header), actual = realpathSync(path);
        demand(within(dirname(linked), actual), 'actual selected framework header escaped');
        demand(originalPin(path, actual).sha256 === digest, 'actual selected framework headers changed');
      }
      const linkOrdinal = Number(ordinal);
      demand(Number.isSafeInteger(linkOrdinal), 'link map object ordinal is unsupported');
      consumed.push({ linkOrdinal, archive: linked, archivePin: pin, memberName: name, originalMembers: members.get(name) });
    }
    demand(consumed.some(row => row.originalMembers.some(member => member.goCarrier)), 'link map lacks original Go carrier member');
    demand(consumed.some(row => row.originalMembers.some(member => !member.goCarrier)), 'link map lacks original generated/native members');
    demand(new Set(consumed.map(row => row.linkOrdinal)).size === consumed.length, 'link map object ordinals duplicate');
    demand(realpathSync(original) === binary, 'selected framework resolution changed');
    for (const [path, resolved] of resolutions) demand(realpathSync(path) === resolved, 'linked framework resolution changed');
    for (const [resolved, pin] of pins) {
      demand(equal(filePin(resolved, { observations: reads }), pin), 'linked framework bytes changed during member inspection');
    }
    return consumed;
  });
}

export function verifyAppleResources(archive, appRoot, expected) {
  const prefix = appRoot + 'assets/';
  const actual = [...archive.entries.keys()]
    .filter(name => name.startsWith(prefix) && !name.endsWith('/')).map(name => name.slice(prefix.length));
  demand(actual.length === Object.keys(expected).length && actual.every(name => Object.hasOwn(expected, name)),
    'final App resource inventory differs');
  return Object.fromEntries(Object.entries(expected).map(([name, row]) => {
    const path = prefix + name, bytes = archive.member(path);
    const pin = { bytes: bytes.length, sha256: sha(bytes), mode: archive.entries.get(path).mode & 0o7777 };
    demand(equal(pin, { ...pinFields(row), mode: row.mode }), 'final App resource bytes/mode differ');
    return [name, pin];
  }));
}

export function verifyAppleBundleIdentities(app, extension, quick, identity) {
  demand(app.CFBundleIdentifier === identity.identifier && extension.CFBundleIdentifier === identity.packetTunnel &&
    extension.NSExtension?.NSExtensionPointIdentifier === 'com.apple.networkextension.packet-tunnel' &&
    app.PolarisAppGroup === identity.group && extension.PolarisAppGroup === identity.group,
  'actual App/extension identities/group differ');
  demand(quick.CFBundleIdentifier === identity.quickControls &&
    quick.NSExtension?.NSExtensionPointIdentifier === 'com.apple.widgetkit-extension' &&
    quick.PolarisAppGroup === identity.group,
  'actual App/QuickControls identities/group differ');
  for (const field of ['CFBundleVersion', 'CFBundleShortVersionString']) {
    const version = app[field];
    demand(typeof version === 'string' && version.trim() && extension[field] === version && quick[field] === version,
      `actual App/PacketTunnel/QuickControls versions differ (${field})`);
  }
}

export function verifyAppleExecutableTarget(name, info, parsed, { cpu, platform, sdk, bundlePlatform, minimum }) {
  const bundleMinimum = appleVersionRaw(info.MinimumOSVersion);
  demand(equal(info.UIDeviceFamily, [1, 2]) && equal(info.CFBundleSupportedPlatforms, [bundlePlatform]) &&
    (minimum === undefined || bundleMinimum === minimum), 'actual ' + name + ' device carrier scope differs');
  demand(parsed.kind === 'Mach-O64' && parsed.cpu === cpu && parsed.filetype === 2,
    'actual ' + name + ' binary target must be the selected thin MH_EXECUTE');
  const [command] = parsed.platformCommands;
  demand(parsed.platformCommands.length === 1 && command.platform === platform && command.minOSRaw === bundleMinimum &&
    command.sdkRaw === sdk, 'actual ' + name + ' native platform/deployment/SDK differs');
}

// Check the scene declared by the packaged App. UIKit activity and rendering
// still require an Apple runtime to verify.
export function verifyAppleAppSceneManifest(app) {
  const manifest = app?.UIApplicationSceneManifest;
  const sessions = manifest?.UISceneConfigurations?.UIWindowSceneSessionRoleApplication;
  demand(manifest?.UIApplicationSupportsMultipleScenes === false
    && Array.isArray(sessions) && sessions.length === 1
    && sessions[0]?.UISceneDelegateClassName === 'PolarisSceneDelegate',
  'actual iOS App scene declaration differs');
}

export { appleVersionRaw };

export async function tailnetNativeIdentity(path, simulator, sdkVersion, run) {
  const header = await run(['xcrun', 'otool', '-hv', path]);
  const build = await run(['xcrun', 'vtool', '-show-build', path]);
  const installName = (await run(['xcrun', 'otool', '-D', path])).trim().split('\n').at(-1);
  const bridges = (await run(['xcrun', 'nm', '-gUj', path])).trim().split('\n').sort();
  const uuid = /^UUID: ([A-F0-9-]{36}) \(arm64\) /u.exec(await run(['xcrun', 'dwarfdump', '--uuid', path]))?.[1];
  const observedSDK = /^\s*sdk\s+([0-9.]+)$/mu.exec(build)?.[1];
  demand(/^\s*MH_MAGIC_64\s+ARM64\s+ALL\s+\S+\s+DYLIB\s+.*\bAPP_EXTENSION_SAFE\b/mu.test(header)
    && /^\s*platform\s+(\S+)$/mu.exec(build)?.[1] === (simulator ? 'IOSSIMULATOR' : 'IOS')
    && /^\s*minos\s+18\.5$/mu.test(build) && observedSDK && appleVersionRaw(observedSDK) === appleVersionRaw(sdkVersion)
    && installName === TAILNET_INSTALL_NAME && equal(bridges, TAILNET_BRIDGES) && uuid,
  'actual PacketTunnel policy dylib identity differs');
  return { installName, uuid, bridges };
}

export async function inspectAppleCarrier({
  ipa, linkPath, linkSha, linkmap, receiptPath, scratch, derived, simulatorArch, developmentSigning, runner, run, inspectionProgress,
}) {
  demand(!developmentSigning || !simulatorArch, 'iOS development signing requires a device carrier');
  demand(simulatorArch === undefined || simulatorArch === null || simulatorArch === 'arm64',
    'formal Apple supports only device-arm64 and sim-arm64');
  runner = await nativeRunner(runner);
  run ??= runner.run;
  const link = frozenLink(linkPath, linkSha);
  demand(filePin(receiptPath).sha256 === link.componentReceiptSha256, 'original Apple component receipt changed');
  const receipt = await inspectionStage('verify-original', null, inspectionProgress, () => verifyOriginal({
    component: link.framework, receiptPath, platform: 'apple', scratch, run, inspectionProgress,
  }));
  demand(receipt.fingerprint === link.componentFingerprint && equal(receipt.output, link.componentOutput),
    'actual link component differs');
  const current = await appIdentity({ runner, run });
  demand(equal(current, link.App) && equal(appleResources(), link.resources),
    'App source/resources changed after link context was frozen');
  const identity = developmentSigning ? readAppleDevelopmentIdentity() : readAppleReleaseIdentity();
  const source = readMobileSource();
  const selectedTarget = simulatorArch ? 'ios-arm64-simulator' : 'ios-arm64';
  const [cpu, platform] = APPLE[selectedTarget];
  const minimum = appleVersionRaw(source.apple.appMinimumOS);
  const toolchain = receipt.input.tools;
  const sdkVersion = toolchain.sdk[simulatorArch ? 'iphonesimulator' : 'iphoneos'].version;
  const sdk = appleVersionRaw(sdkVersion);
  const { container } = await import('../apple-carrier.mjs');
  const batch = new AppleBuildInfoBatch();
  const { binaries, resources, artifactPin, tailnetPolicy } = await inspectionStage('ipa-parse', null,
    inspectionProgress, async () => {
    const artifactPin = filePin(ipa);
    const archive = openComponentZip(ipa);
    try {
      const names = [...archive.entries.keys()];
      const apps = names.filter(name => /^Payload\/[^/]+\.app\/Info\.plist$/.test(name));
      demand(apps.length === 1, 'one actual host App required');
      const appRoot = apps[0].slice(0, -'Info.plist'.length);
      const extensions = names.filter(name => name.startsWith(appRoot + 'PlugIns/') && name.endsWith('.appex/Info.plist'));
      const quickRoot = appRoot + 'PlugIns/PolarisQuickControls.appex/';
      demand(extensions.length === 2 && extensions.includes(quickRoot + 'Info.plist'),
        'one actual PacketTunnel and one QuickControls required');
      extensions.splice(extensions.indexOf(quickRoot + 'Info.plist'), 1);
      demand(!names.some(name => name.startsWith(appRoot) && (name.endsWith('.a') || name.includes('Libbox.framework/'))),
        'build-only static SDK must not be copied into the installed App');
      const extensionRoot = extensions[0].slice(0, -'Info.plist'.length);
      const resources = verifyAppleResources(archive, appRoot, link.resources);
      const app = await parsePlist(archive.member(apps[0]), { run, scratch });
      const extension = await parsePlist(archive.member(extensions[0]), { run, scratch });
      const quick = await parsePlist(archive.member(quickRoot + 'Info.plist'), { run, scratch });
      verifyAppleBundleIdentities(app, extension, quick, identity);
      verifyAppleAppSceneManifest(app);
      const framework = appRoot + 'Frameworks/' + TAILNET_POLICY + '.framework/';
      const members = names.filter(name => name.includes('/' + TAILNET_POLICY + '.framework/') && !name.endsWith('/'));
      demand(members.every(name => [framework + 'Info.plist', framework + TAILNET_POLICY,
        framework + '_CodeSignature/CodeResources'].includes(name)), 'unexpected PacketTunnel policy framework member');
      const policyInfo = archive.member(framework + 'Info.plist');
      const plist = await parsePlist(policyInfo, { run, scratch });
      demand(plist.CFBundleExecutable === TAILNET_POLICY && plist.CFBundlePackageType === 'FMWK'
        && equal(plist.CFBundleSupportedPlatforms, [simulatorArch ? 'iPhoneSimulator' : 'iPhoneOS'])
        && appleVersionRaw(plist.MinimumOSVersion) === minimum, 'PacketTunnel policy framework platform differs');
      const embeddedPolicy = archive.member(framework + TAILNET_POLICY);
      const memberPin = bytes => ({ bytes: bytes.length, sha256: sha(bytes) });
      const policyScratch = mkdtempSync(join(scratch, 'policy-'));
      let policyIdentity;
      try {
        const binary = join(policyScratch, TAILNET_POLICY);
        writeFileSync(binary, embeddedPolicy, { flag: 'wx', mode: 0o600 });
        policyIdentity = await tailnetNativeIdentity(binary, Boolean(simulatorArch), sdkVersion, run);
      } finally {
        rmSync(policyScratch, { recursive: true, force: true });
      }
      const tailnetPolicy = { binary: memberPin(embeddedPolicy), info: memberPin(policyInfo), ...policyIdentity };
      const binaries = {};
      const bundlePlatform = simulatorArch ? 'iPhoneSimulator' : 'iPhoneOS';
      for (const [name, path, info, expectedMinimum] of [
        ['app', appRoot, app, minimum],
        ['extension', extensionRoot, extension, minimum],
        // The widget's load command must agree with its own bundle deployment target.
        ['quickControls', quickRoot, quick, undefined],
      ]) {
        if (developmentSigning) {
          const profile = archive.member(path + 'embedded.mobileprovision');
          demand(equal(memberPin(profile), developmentSigning[name]?.embeddedProfile), 'development ZIP profile differs: ' + name);
        }
        const raw = archive.member(path + info.CFBundleExecutable);
        const parsed = container(raw, batch.observe, {
          iosDeviceHost: name === 'app' && !simulatorArch, iosQuickControls: name === 'quickControls',
        });
        verifyAppleExecutableTarget(name, info, parsed, { cpu, platform, sdk, bundlePlatform, minimum: expectedMinimum });
        const linkedPolicy = parsed.loadCommands.filter(command => command.command === 12
          && command.name === TAILNET_INSTALL_NAME).length;
        demand(linkedPolicy === (name === 'extension' ? 1 : 0)
          && (name !== 'extension' || parsed.loadCommands.some(command => command.command === 0x8000001c
            && command.name === '@executable_path/../../Frameworks')), 'PacketTunnel policy load path differs');
        const row = { bytes: raw.length, sha256: sha(raw), bundleIdentifier: info.CFBundleIdentifier };
        if (name === 'extension') {
          const infos = parsed.sections.flatMap(section => section.buildInfo ? [section.buildInfo] : []);
          const ids = parsed.sections.flatMap(section => (section.buildIDs ?? []).map(note => note.value));
          demand(infos.length === 1 && ids.length === 1, 'final extension must retain original Go source carrier');
          batch.bind(infos[0], { arch: simulatorArch ?? 'arm64', simulator: Boolean(simulatorArch),
            expectedId: 'polaris-mobile-' + receiptDigest(receipt.input), actualId: ids[0] });
          Object.assign(row, { goBuildInfo: infos[0], buildID: ids[0] });
        }
        binaries[name] = row;
      }
      await batch.verify({ source, graph: receipt.input.moduleGraph });
      return { binaries, resources, artifactPin, tailnetPolicy };
    } finally {
      archive.close();
    }
  });
  const original = readPinned(linkmap);
  const consumed = await staticLinkmap(utf8.decode(original.bytes), link.framework,
    receipt.output.slices[selectedTarget], derived, inspectionProgress);
  demand(equal(await appIdentity({ runner, run }), current) && filePin(linkPath).sha256 === linkSha &&
    equal(filePin(ipa), artifactPin) && equal(filePin(linkmap), original.pin), 'final App/link source context changed');
  return { schema: 'polaris-mobile-apple-carrier-v1', App: current, ipa: artifactPin, binaries,
    producerCandidate: receipt.input.producer.candidate, componentFingerprint: receipt.fingerprint, linkInputSha256: linkSha,
    selectedTarget, xcode: toolchain.xcode, sdkVersion, minimumOS: source.apple.appMinimumOS,
    resources, tailnetPolicy, linkedOriginalStaticMembers: consumed, linkmap: original.pin, AppCarrierValidated: true,
    signatureTrustValidated: false,
    scope: 'App/PacketTunnel compile/static source and original bytes; QuickControls native target; signing permissions/device lifecycle are separate' };
}

async function main() {
  const opts = Object.fromEntries([
    'component', 'receipt', 'work', 'cache', 'link-input', 'scratch', 'link-input-sha256',
    'go', 'javap', 'readelf', 'output', 'artifact', 'r8', 'linkmap', 'derived-data', 'simulator-arch', 'abi',
  ].map(name => [name, { type: 'string' }]));
  const { values: args, positionals } = parseArgs({ args: process.argv.slice(2), options: opts, allowPositionals: true });
  const [action] = positionals;
  demand(positionals.length === 1 && ['verify-android', 'materialize-android', 'apple-link', 'verify-link', 'android', 'apple'].includes(action),
    'mobile consumption action required');
  const file = name => args[name] && resolve(args[name]);
  const component = file('component'), receiptPath = file('receipt'), scratch = file('scratch');
  const output = file('output'), work = file('work'), cache = file('cache');
  const tools = Object.fromEntries(['go', 'javap', 'readelf'].filter(name => args[name]).map(name => [name, file(name)]));
  // The Xcode service supplies no compiler reservation descriptor.
  if (action === 'verify-link') delete process.env.POLARIS_BUILD_RESERVATION_FD;
  const runner = await nativeRunner();
  const { run, withLease } = runner;
  const source = readMobileSource();
  const linkPath = file('link-input'), linkSha = args['link-input-sha256'];
  let result;
  if (action === 'verify-link') {
    demand(linkPath && linkSha && scratch, 'original fixed Apple link context and scratch required');
    result = await verifyLink({ path: linkPath, expectedSha: linkSha, scratch, runner });
  } else if (['verify-android', 'materialize-android', 'apple-link'].includes(action)) {
    demand(component && receiptPath && work && cache, 'original inputs/owned slots required');
    if (action === 'materialize-android') result = await materializeAndroid({ component, receiptPath, tools, work, cache, runner });
    else if (action === 'apple-link') {
      demand(output && !Object.keys(tools).length, 'Apple link consumes static component and fixed link context only');
      result = await appleLink({ component, receiptPath, output, work, cache, runner });
    } else {
      result = await withLease(work, cache, source, async (ownedWork, ownedCache) => {
        demand(realpathSync(readReceipt(receiptPath).nativeInputs.cache) === ownedCache,
          'verifier must hold the actual producer cache lease');
        return verifyOriginal({ component, receiptPath, platform: 'android', tools, run, scratch: ownedWork });
      });
    }
  } else {
    const artifact = file('artifact'), r8 = file('r8'), linkmap = file('linkmap'), derived = file('derived-data');
    const abi = args.abi ?? 'arm64-v8a', simulatorArch = args['simulator-arch'];
    demand(artifact && receiptPath && scratch && output && lstatSync(scratch).isDirectory(), 'fixed owned scratch required');
    const ownedCache = realpathSync(readReceipt(receiptPath).nativeInputs.cache);
    result = await withLease(scratch, ownedCache, source, async ownedWork => {
      if (action === 'android') {
        demand(component && r8 && Object.keys(tools).length === 3 && ['arm64-v8a', 'armeabi-v7a', 'universal'].includes(abi),
          'Android original inputs/tools required');
        return inspectAndroidCarrier({ apk: artifact, abi, r8, component, receiptPath, tools, scratch: ownedWork, runner });
      }
      demand(linkPath && linkSha && linkmap && derived, 'Apple original link context required');
      return inspectAppleCarrier({ ipa: artifact, linkPath, linkSha, linkmap, receiptPath, scratch: ownedWork, derived, simulatorArch, runner });
    });
    result.fingerprint = receiptDigest(result);
    demand(!lstatSync(output, { throwIfNoEntry: false }), 'final carrier receipt already frozen');
    writeReceipt(output, result);
    console.log(JSON.stringify({ fingerprint: result.fingerprint, signatureTrustValidated: false }));
    return;
  }
  console.log(JSON.stringify({ fingerprint: result.fingerprint }));
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main().catch(error => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
