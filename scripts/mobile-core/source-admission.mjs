// Mobile declaration, exact source checkout, and receipt decoding.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { closeSync, constants, fstatSync, lstatSync, mkdirSync, openSync, readFileSync, readSync, realpathSync, statSync } from 'node:fs';
import { devNull } from 'node:os';
import { dirname, join, posix, resolve, win32 } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const versionPattern = new RegExp(JSON.parse(readFileSync(new URL('../lib/polaris-version.json', import.meta.url))).pattern);
const sourceContractBytes = 65536;
const META_MODULE = 'github.com/metacubex/utls';
const utf8 = new TextDecoder('utf-8', { fatal: true });
const statOptions = { bigint: true };
export const receiptPolicy = JSON.parse(readFileSync(new URL('receipt-policy.json', import.meta.url)));
const limits = receiptPolicy.receipt;
const moduleVersion = /^v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$/;

function demand(condition, reason) {
  if (!condition) throw new Error(reason);
}
const review = (condition, reason) => demand(condition, 'reviewed source policy: ' + reason);
const object = (value) => value != null && typeof value === 'object' && !Array.isArray(value);
const closed = (value, keys) => object(value) && Object.keys(value).length === keys.length &&
  keys.every((key) => Object.hasOwn(value, key));
const exactList = (value, expected) => Array.isArray(value) && value.length === expected.length &&
  expected.every((entry, index) => value[index] === entry);
const hex = (value, width) => typeof value === 'string' && value.length === width && /^[0-9a-f]+$/.test(value);

function validateSourcePolicy(policy, source) {
  const declared = Object.hasOwn(policy ?? {}, 'runtimeCapabilities');
  review(closed(policy, ['schema', 'sourceCommit', 'sourceTree', 'goDirective', 'goVersion', 'toolchain',
    'vendors', ...(declared ? ['runtimeCapabilities'] : [])]) &&
    policy.schema === 'polaris-reviewed-kernel-source-v4', 'complete explicit declaration required');
  if (declared) review(Array.isArray(policy.runtimeCapabilities) && policy.runtimeCapabilities.every(
    (name) => [
      'predefined-neighbor-server-v1', 'tun-proxy-ipv4-only-v1', 'tun-encrypted-dns-fallback-v1',
    ].includes(name)), 'unknown runtime capability');
  for (const key of ['sourceCommit', 'sourceTree']) {
    review(hex(policy[key], 40) && policy[key] === source[key], key + ' differs');
  }
  review(/^1\.[0-9]+(?:\.[0-9]+)?$/.test(policy.goDirective) && /^1\.[0-9]+\.[0-9]+$/.test(policy.goVersion) &&
    policy.toolchain === 'go' + policy.goVersion, 'exact Go directive/toolchain required');
  const { vendors } = policy;
  review(object(vendors) && Object.hasOwn(vendors, META_MODULE), 'Meta vendor declaration required');
  for (const [name, pin] of Object.entries(vendors)) {
    review(closed(pin, ['version', 'replacementPath']) &&
      /^\.\/third_party\/[A-Za-z0-9][A-Za-z0-9._-]*$/.test(pin.replacementPath), 'invalid vendor pin: ' + name);
    review(typeof pin.version === 'string' && moduleVersion.test(pin.version),
      'explicit vendor module version required: ' + name);
  }
}

export function validateMobileSource(value) {
  demand(object(value) && value.schema === 'polaris-mobile-fork-input-v1' && value.role === 'mobile',
    'formal mobile source role is required');
  demand(value.repository === 'polaris-arch/sing-box-polaris' && value.repositoryId === 1421657509 &&
    value.sourceURL === 'https://github.com/polaris-arch/sing-box-polaris', 'mobile source repository differs');
  demand(value.goModule === 'github.com/sagernet/sing-box', 'file branding must not rename the Go module');
  for (const key of ['sourceCommit', 'sourceTree']) {
    demand(hex(value[key], 40), 'actual immutable source field required: ' + key);
  }
  const match = typeof value.version === 'string' && versionPattern.exec(value.version);
  if (Object.hasOwn(value, 'sourceKind')) {
    demand(value.sourceKind === 'development', 'unknown mobile source kind');
    demand(match && match[0] === value.version && /\.dev\.[0-9]+$/.test(value.version),
      'development mobile source requires a .dev version');
    demand(!Object.hasOwn(value, 'sourceTag') && !Object.hasOwn(value, 'sourceTagObject'),
      'development mobile source must omit tag fields');
  } else {
    demand(hex(value.sourceTagObject, 40), 'actual immutable source field required: sourceTagObject');
    demand(match && match[0] === value.version && value.sourceTag === 'v' + value.version,
      'mobile source tag/version differs');
  }
  validateSourcePolicy(value.sourcePolicy, value);
  demand(value.sourceOverlay === 0 && exactList(value.patches, []) && exactList(value.dependencyPatches, []),
    'formal mobile source must be zero-overlay');
  demand(value.goVersion === value.sourcePolicy.goVersion && moduleVersion.test(value.gomobileVersion) &&
    value.gobindVersion === value.gomobileVersion, 'formal generator must match the actual source module and API');
  demand(typeof value.linkerFlags === 'string' && /^\S+(?: \S+)*$/.test(value.linkerFlags), 'Core linker flags required');
  const { android, apple } = value;
  demand(object(android) && exactList(android.targets, ['android/arm64', 'android/arm', 'android/386', 'android/amd64']) &&
    exactList(android.abis, ['arm64-v8a', 'armeabi-v7a', 'x86', 'x86_64']) && android.minimumAPI === 26 &&
    android.minimumLoadAlignment === 16384 && android.javaMajor === 17 && android.legacyAPI21Enabled === false,
  'formal Android requires one API26/four-ABI AAR and no legacy variant');
  demand(object(apple) && exactList(apple.targets, ['ios/arm64', 'iossimulator/arm64']) &&
    exactList(apple.slices, ['ios-arm64', 'ios-arm64-simulator']) && apple.minimumOS === apple.appMinimumOS &&
    apple.appMinimumOS === '18.5' && apple.macOSTvOSIncluded === false,
  'formal Apple requires exactly two arm64 iOS platform slices');
  demand(typeof apple.minimumXcodeExclusive === 'string' && /^\d+(?:\.\d+){1,2}$/u.test(apple.minimumXcodeExclusive),
    'explicit Apple Xcode version floor required');
  demand(apple.frameworkName === 'Libbox.xcframework' && android.libname === 'box' && apple.libname === 'box' &&
    android.javaPackage === 'io.nekohasekai', 'existing SDK bindings must be retained');
  for (const { tags, outputName } of [android, apple]) {
    demand(Array.isArray(tags) && tags.length > 0 && new Set(tags).size === tags.length &&
      tags.every((tag) => typeof tag === 'string' && /^[a-z0-9_]+$/.test(tag)) &&
      ['with_naive_outbound', 'with_tailscale', 'with_clash_api'].every((tag) => tags.includes(tag)),
    'formal mobile feature tags differ');
    demand(typeof outputName === 'string' && outputName.startsWith('polaris-box-' + value.version + '-'),
      'mobile asset filename must use the polaris-box prefix');
    demand(posix.basename(outputName) === outputName && win32.basename(outputName) === outputName,
      'asset basename cannot escape output slot');
  }
  return value;
}

const sortKeys = (_, item) => object(item)
  ? Object.fromEntries(Object.keys(item).sort().map(key => [key, item[key]])) : item;

export const canonical = value => Buffer.from(JSON.stringify(value, sortKeys));

export function decode(raw, maximum) {
  demand(raw.length <= maximum, 'JSON input exceeds its byte budget');
  return JSON.parse(utf8.decode(raw));
}

function withPinnedDescriptor(path, maximum, { allowEmpty = false } = {}, inspect) {
  const before = lstatSync(path, { ...statOptions, throwIfNoEntry: false });
  demand(before?.isFile() && (allowEmpty || before.size > 0n) && before.size <= BigInt(maximum), 'bounded regular original receipt or artifact required');
  const fd = openSync(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0));
  try {
    const identity = info => info.isFile() && ['dev', 'ino', 'mode', 'size', 'mtimeNs', 'ctimeNs'].every(key => info[key] === before[key]);
    demand(identity(fstatSync(fd, statOptions)), 'original file changed before bounded read');
    const value = inspect(fd, Number(before.size));
    demand(identity(fstatSync(fd, statOptions)) && identity(lstatSync(path, statOptions)), 'original file changed during bounded read');
    return value;
  } finally { closeSync(fd); }
}

export function pinnedDigest(path, maximum, options) {
  return withPinnedDescriptor(path, maximum, options, (fd, size) => {
    const hash = createHash('sha256'), block = Buffer.allocUnsafe(Math.min(size, 1024 ** 2));
    for (let at = 0; at < size;) {
      const length = readSync(fd, block, 0, Math.min(size - at, block.length), at);
      demand(length > 0, 'original file changed during bounded read');
      hash.update(block.subarray(0, length));
      at += length;
    }
    return { bytes: size, sha256: hash.digest('hex') };
  });
}

export function pinned(path, maximum, options) {
  const bytes = withPinnedDescriptor(path, maximum, options, (fd, size) => {
    const raw = Buffer.allocUnsafe(size);
    for (let at = 0; at < raw.length;) {
      const length = readSync(fd, raw, at, raw.length - at, at);
      demand(length > 0, 'original file changed during bounded read');
      at += length;
    }
    return raw;
  });
  return { bytes, pin: { bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') } };
}

export const validateSourceBytes = raw => validateMobileSource(decode(raw, sourceContractBytes));

export function readMobileSource() {
  const path = fileURLToPath(new URL('source-contract.json', import.meta.url));
  const source = validateSourceBytes(pinned(path, sourceContractBytes).bytes);
  const release = process.env.GITHUB_REF?.startsWith('refs/tags/') || process.env.POLARIS_PUBLISH_RELEASE === '1';
  demand(!release || !source.version.includes('.dev.'), 'tagged mobile source required for release');
  return source;
}

function verifySourceModule(raw, source) {
  const { goDirective, toolchain, vendors } = source.sourcePolicy;
  const text = utf8.decode(raw);
  review(!text.includes('/*') && !text.includes('\0'), 'unsupported source module syntax');
  const directives = new Map(), dependencies = new Map(), replacements = new Map();
  let block, generatorDeclared = false;
  for (const rawLine of text.split(/\r?\n/)) {
    const line = rawLine.split('//', 1)[0].trim();
    if (!line) continue;
    if (line === ')') {
      review(block !== undefined, 'unmatched source module block');
      block = undefined;
      continue;
    }
    const tokens = line.split(/\s+/);
    const directive = block ?? tokens.shift();
    if (exactList(tokens, ['('])) {
      review(block === undefined && ['require', 'replace', 'exclude', 'retract'].includes(directive),
        'unsupported source module block');
      block = directive;
      continue;
    }
    review(!/["`]/.test(line), 'quoted source module declaration refused');
    const [name, version] = tokens;
    if (['module', 'go', 'toolchain'].includes(directive)) {
      review(block === undefined && !directives.has(directive) && tokens.length === 1,
        'duplicate or malformed source module directive');
      if (directive !== 'toolchain') review(line === rawLine.trim(), 'actual Go/module directives differ');
      directives.set(directive, name);
    } else if (directive === 'require') {
      review(tokens.length === 2 && !dependencies.has(name), 'duplicate or malformed source dependency');
      dependencies.set(name, version);
      if (name === 'github.com/sagernet/gomobile') generatorDeclared = block === 'require' && line === rawLine.trim();
    } else if (directive === 'replace') {
      const marker = tokens.indexOf('=>'), right = tokens.length - marker - 1;
      review((marker === 1 || marker === 2) && (right === 1 || right === 2) &&
        marker === tokens.lastIndexOf('=>') && !replacements.has(name),
      'duplicate or malformed source replacement');
      review(right === 2 || marker === 1, 'version-scoped local replacement refused');
      replacements.set(name, right === 1 ? tokens[marker + 1] : null);
    }
  }
  review(block === undefined, 'unterminated source module block');
  review(directives.get('module') === source.goModule && directives.get('go') === goDirective &&
    directives.get('toolchain') === toolchain, 'actual Go/module directives differ');
  review([...replacements.values()].filter(path => path !== null).length === Object.keys(vendors).length,
    'exact reviewed local replacements required');
  for (const [name, pin] of Object.entries(vendors)) {
    review(replacements.get(name) === pin.replacementPath, 'exact reviewed local replacements required');
    review(dependencies.get(name) === pin.version, 'actual vendor dependency version differs: ' + name);
  }
  review(generatorDeclared && dependencies.get('github.com/sagernet/gomobile') === source.gomobileVersion,
    'actual generator dependency version differs');
}

export function gitEnvironment(environment = process.env) {
  const env = Object.fromEntries(Object.entries(environment).filter(([name]) => !name.startsWith('GIT_')));
  return Object.assign(env, { GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: devNull, GIT_NO_REPLACE_OBJECTS: '1', GIT_TERMINAL_PROMPT: '0' });
}

function sourceGit(args, operation, timeout = 30_000) {
  try {
    // Preparation inherits the producer's owned process group. Git never owns
    // a detached group or reads from the declaration/parent's standard input.
    return execFileSync('git', ['--no-replace-objects', ...args], {
      env: gitEnvironment(), timeout, maxBuffer: limits.controlBytes, stdio: ['ignore', 'pipe', 'pipe'],
    });
  } catch {
    throw new Error('mobile source Git ' + operation + ' failed');
  }
}

export function sourceObservation(source, raw = canonical(source)) {
  const origin = source.sourceKind === 'development' ? { sourceKind: source.sourceKind }
    : { sourceTag: source.sourceTag, sourceTagObject: source.sourceTagObject };
  return {
    schema: 'polaris-mobile-source-observation-v1', sourceCommit: source.sourceCommit,
    sourceTree: source.sourceTree, ...origin,
    sourceOverlay: 0, inputContractSha256: createHash('sha256').update(raw).digest('hex'), artifactAcceptance: false,
  };
}

function verifyCheckout(root, source, raw, generatorOutputs) {
  root = realpathSync(root);
  const git = (...args) => sourceGit(['-C', root, ...args], 'verification');
  const text = (...args) => utf8.decode(git(...args)).trim();
  demand(realpathSync(text('rev-parse', '--show-toplevel')) === root, 'Git worktree differs from actual source root');
  if (source.sourceKind !== 'development') {
    demand(text('cat-file', '-t', source.sourceTagObject) === 'tag', 'annotated source tag required');
    demand(text('rev-parse', 'refs/tags/' + source.sourceTag + '^{tag}') === source.sourceTagObject &&
      text('rev-parse', source.sourceTagObject + '^{commit}') === source.sourceCommit, 'mobile source tag/object/commit differs');
  }
  demand(text('rev-parse', 'HEAD') === source.sourceCommit &&
    git('status', '--porcelain=v1', '--untracked-files=no', '-z').length === 0,
    'source checkout must be exact and clean before mobile bind');
  demand(text('rev-parse', 'HEAD^{tree}') === source.sourceTree, 'mobile source commit/tree differs');
  // Zero overlay includes ignored compiler/embed inputs. Only the producer's
  // verified generator output has the existing fixed build/ exception. Use
  // Git's quoted listing, including its local core.quotePath setting, because
  // historically only a rendered path starting with build/ was admitted.
  const inventoryText = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
  for (const args of [['--others', '--ignored', '--exclude-standard'], ['--others', '--exclude-standard']]) {
    const listing = inventoryText.decode(git('ls-files', ...args))
      .replace(/^[\p{White_Space}\x1c-\x1f]+|[\p{White_Space}\x1c-\x1f]+$/gu, '');
    const names = listing ? listing.split(/\r\n|[\r\n\v\f\x1c-\x1e\x85\u2028\u2029]/) : [];
    demand(names.every(name => generatorOutputs && name.startsWith('build/')),
      'untracked ignored compiler/embed input is not a zero-overlay source');
  }
  verifySourceModule(pinned(join(root, 'go.mod'), limits.controlBytes).bytes, source);
  return sourceObservation(source, raw);
}

function sourceCheckout(root, raw, prepare, generatorOutputs = false) {
  const source = validateSourceBytes(raw);
  if (prepare) {
    root = resolve(root);
    // The caller owns the private parent. Never follow an alternate checkout
    // or create the source through a redirected parent or leaf.
    demand(realpathSync(dirname(root)) === dirname(root), 'mobile source slot parent is redirected');
    const slot = lstatSync(root, { throwIfNoEntry: false });
    demand(!slot || slot.isDirectory(), 'mobile source slot is redirected or not a directory');
    if (!slot) {
      // Reserve the leaf exclusively before Git. An EEXIST race refuses here
      // rather than initializing a source directory owned by another producer.
      mkdirSync(root, { mode: 0o700 });
      sourceGit(['init', '--quiet', root], 'initialization', 3_600_000);
      const development = source.sourceKind === 'development';
      const fetchSource = development ? source.sourceCommit : source.sourceTagObject + ':refs/tags/' + source.sourceTag;
      sourceGit(['-C', root, 'fetch', '--depth=1', '--no-tags', source.sourceURL, fetchSource],
        development ? 'immutable commit fetch' : 'immutable tag fetch', 3_600_000);
      sourceGit(['-C', root, 'checkout', '--detach', source.sourceCommit], 'detached checkout', 3_600_000);
    }
    demand(realpathSync(root) === root, 'mobile source slot is redirected');
  }
  return verifyCheckout(root, source, raw, generatorOutputs);
}

function mobileLinkerFlagsPrefix(source) {
  return '-X github.com/sagernet/sing-box/constant.Version=' + source.version +
    ' -X github.com/sagernet/sing-box/constant.DirectoryRetirementSourceIdentity=' + source.sourceCommit +
    ' ' + source.linkerFlags + ' -s -w -buildid=polaris-mobile-';
}

export function bindingPlans(source) {
  const argument = input => ({ input });
  const platforms = Object.fromEntries(['android', 'apple'].map(platform => {
    const profile = source[platform];
    const android = platform === 'android';
    const argv = [argument('gomobile'), 'bind', '-o', argument('output'), '-target', profile.targets.join(','),
      '-libname=' + profile.libname, '-trimpath', '-buildvcs=false', '-work', '-x',
      '-ldflags', argument('ldflags'), '-tags', profile.tags.join(','),
      ...(android ? ['-androidapi', argument('minimumAPI'), '-bootclasspath', argument('bootclasspath'),
        '-javapkg=' + profile.javaPackage] : ['-iosversion', profile.minimumOS]),
      './experimental/libbox'];
    const facts = { schema: 'polaris-mobile-bind-input-v1', platform, targets: profile.targets, tags: profile.tags,
      gomobileVersion: source.gomobileVersion, gobindVersion: source.gobindVersion, artifactAcceptance: false };
    const summary = { sourceOverlay: 0, actualToolIdentityRequiredBeforeExecution: true,
      requiredOutputChecks: android ? ['four exact ABI native ELF', 'API26 Android ident', '16KiB PT_LOAD',
        'complete JNI/Java API', 'actual Go BuildInfo/module/replacement', 'actual BuildID and source/tool input binding',
        'final APK/R8/alignment'] : ['two exact arm64 iOS platform slices', 'static archives and generated Objective-C/Swift API',
        'source/module/runtime inputs', 'actual SDK/compiler identities and BuildID', 'final App/PacketTunnel static-link provenance'] };
    return [platform, { schema: 'polaris-mobile-bind-plan-v1', argv, facts, summary }];
  }));
  return { linkerFlagsPrefix: mobileLinkerFlagsPrefix(source), platforms };
}

// Android Go tool output and text from a validated Apple Mach-O section share
// this projection. The native observers own the original bytes and framing.
export function parseMobileBuildInfo(raw) {
  demand(typeof raw === 'string', 'native BuildInfo observation kind differs');
  const lines = raw.replace(/[\u0009-\u000d\u001c-\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+$/u, '')
    .split(/\r\n|[\n\r\u000b\u000c\u001c-\u001e\u0085\u2028\u2029]/u);
  const version = /: go(\p{Nd}+\.\p{Nd}+\.\p{Nd}+)$/u.exec(lines.shift());
  demand(version, 'Missing Go BuildInfo');
  const modules = new Map(), settings = new Map();
  let path = null, previous;
  for (const line of lines) {
    if (line === '\t') {
      previous = undefined;
      continue;
    }
    const [prefix, kind, value, first, second] = line.split('\t');
    demand(prefix === '' && value !== undefined, 'Malformed Go BuildInfo row');
    if (kind === 'mod' || kind === 'dep') {
      demand(first !== undefined && !modules.has(value), 'Duplicate/malformed module row');
      previous = { kind, version: first };
      if (second) previous.sum = second;
      modules.set(value, previous);
      continue;
    }
    if (kind === '=>') {
      demand(previous && !Object.hasOwn(previous, 'replacement') && value, 'Unbound/duplicate replacement');
      previous.replacement = value;
      if (first) previous.replacementVersion = first;
      if (second) previous.replacementSum = second;
    } else if (kind === 'build') {
      const at = value.indexOf('='), key = value.slice(0, at);
      demand(at > 0 && !settings.has(key), 'Malformed/duplicate build setting');
      const setting = value.slice(at + 1);
      settings.set(key, setting.startsWith('"') ? JSON.parse(setting) : setting);
    } else if (kind === 'path') {
      demand(path === null, 'Duplicate BuildInfo path');
      path = value;
    } else {
      throw new Error('Unsupported Go BuildInfo row');
    }
    previous = undefined;
  }
  return { goVersion: version[1], modules: Object.fromEntries(modules), settings: Object.fromEntries(settings), path };
}

const field = (value, key) => Object.hasOwn(value, key) ? value[key] : '';
const present = (value) => value != null && typeof value === 'object' ? Object.keys(value).length !== 0 : Boolean(value);
function declareNativeGraph(graph, module, vendors) {
  demand(Array.isArray(graph) && graph.every(row => object(row) && typeof row.Path === 'string'),
    'actual source graph module rows differ');
  const declared = new Map(graph.map(row => [row.Path, row]));
  demand(declared.size === graph.length, 'duplicate actual source graph module');
  demand(graph.every(row => !present(row.Replace) || object(row.Replace)), 'invalid graph replacement');
  const local = graph.filter(row => present(row.Replace) && !present(row.Replace.Version));
  demand(local.length === Object.keys(vendors).length && local.every(row => Object.hasOwn(vendors, row.Path)),
    'actual graph replacements differ');
  const source = declared.get(module);
  demand(source?.Main === true && typeof source.Dir === 'string', 'actual main source graph root differs');
  demand(posix.isAbsolute(source.Dir) && !source.Dir.split('/').includes('..'), 'absolute source graph root required');
  demand(!source.Dir.includes('\0'), 'absolute source graph root required');
  const root = realpathSync(source.Dir);
  const doubleSlash = /^\/\/[^/]/.test(source.Dir) || source.Dir === '//';
  for (const row of local) {
    const pin = vendors[row.Path], replacement = row.Replace;
    const expected = (doubleSlash ? '/' : '') + posix.join(source.Dir, pin.replacementPath.slice(2));
    demand(replacement.Path === pin.replacementPath && replacement.Dir === expected
      && statSync(expected, { throwIfNoEntry: false })?.isDirectory(), 'local graph path differs');
    const relative = posix.relative(root, realpathSync(expected));
    demand(relative !== '..' && !relative.startsWith('../') && !posix.isAbsolute(relative), 'local graph path differs');
    demand(!present(row.Main) && field(row, 'Sum') === '' && field(replacement, 'Sum') === ''
      && field(replacement, 'Version') === '', 'local replacement must not invent h1/version');
    demand(row.Version === pin.version, 'actual vendor graph version differs: ' + row.Path);
  }
  return declared;
}

export function checkMobileBuildInfo({ source: declaration, graph, target, expectedId, actualId, raw }) {
  const source = validateMobileSource(declaration);
  const { osName, arch, mode, simulator } = target;
  const android = osName === 'android';
  demand(android
    ? mode === 'c-shared' && ['arm64', 'arm', '386', 'amd64'].includes(arch) && simulator === false
    : osName === 'ios' && mode === 'c-archive' && arch === 'arm64' && typeof simulator === 'boolean',
  'actual mobile BuildInfo target differs');
  const observed = parseMobileBuildInfo(raw);
  demand(observed.goVersion === source.goVersion, 'native Go version differs');
  const { settings, modules } = observed;
  demand(object(settings) && object(modules), 'actual native BuildInfo shape differs');
  for (const [key, expected] of Object.entries({
    GOOS: osName, GOARCH: arch, CGO_ENABLED: '1', '-buildmode': mode, '-trimpath': 'true',
  })) {
    demand(settings[key] === expected, 'actual native setting differs: ' + key);
  }
  const tags = new Set([...source[android ? 'android' : 'apple'].tags,
    ...(android ? [] : ['ios']), ...(simulator ? ['iossimulator'] : [])]);
  const actualTags = typeof settings['-tags'] === 'string' ? new Set(settings['-tags'].split(',')) : new Set();
  demand(tags.size === actualTags.size && [...tags].every(tag => actualTags.has(tag)), 'native feature tags differ');
  demand(typeof expectedId === 'string' && actualId === expectedId, 'actual source/tool/target BuildID input differs');
  // With trimpath Go can omit this setting. The tool/target binding and
  // actual BuildID are still required separately.
  if (Object.hasOwn(settings, '-ldflags')) {
    const fingerprint = expectedId.replace(/^polaris-mobile-/, '');
    demand(hex(fingerprint, 64) && settings['-ldflags'] === mobileLinkerFlagsPrefix(source) + fingerprint,
      'reported native ldflags differ');
  }
  const { vendors } = source.sourcePolicy, meta = vendors[META_MODULE];
  const declared = declareNativeGraph(graph, source.goModule, vendors);
  // Go may prune unlinked vendors, while the complete source graph is required.
  for (const name of [META_MODULE, 'github.com/sagernet/sing-tun']) {
    demand(Object.hasOwn(modules, name), 'required local source module absent from native carrier: ' + name);
  }
  const actualMeta = modules[META_MODULE];
  demand(actualMeta && actualMeta.version === meta.version && field(actualMeta, 'sum') === ''
    && actualMeta.replacement === meta.replacementPath && actualMeta.replacementVersion === '(devel)'
    && field(actualMeta, 'replacementSum') === '', 'actual Meta local replacement identity differs; baseline h1 is not a local sum');
  demand(Object.hasOwn(modules, source.goModule), 'original core source module absent from native carrier');
  for (const [name, linked] of Object.entries(modules)) {
    demand(object(linked), 'actual native module row differs');
    // Generated binding main packages are separate from source dependencies.
    if ((name === 'command-line-arguments' || name === 'gobind') && linked.kind === 'mod') continue;
    const expected = declared.get(name);
    demand(expected, 'native module not in actual source graph: ' + name);
    if (Object.hasOwn(vendors, name)) {
      demand(linked.kind === 'dep' && field(linked, 'sum') === '', 'native local module must not invent h1 or main role: ' + name);
    }
    if (present(expected.Main)) {
      if (linked.kind === 'dep') {
        demand(linked.replacement === expected.Dir && linked.version === 'v0.0.0-00010101000000-000000000000',
          'generated binding must point at the exact verified source module');
        continue;
      }
      demand(linked.version === '(devel)' || linked.version === '', 'main module version differs');
    } else {
      demand(linked.version === expected.Version, 'native module version differs: ' + name);
    }
    const replacement = expected.Replace;
    if (present(replacement)) {
      const diagnostic = 'native replacement differs: ' + name + '; observed=' + JSON.stringify(linked)
        + '; declaredPath=' + JSON.stringify(replacement.Path) + '; declaredDir=' + JSON.stringify(replacement.Dir);
      const versioned = present(replacement.Version);
      demand(typeof replacement.Path === 'string' && (linked.replacement === replacement.Path
        || (!versioned && linked.replacement === replacement.Dir)), diagnostic);
      // Go can emit (devel) for a versionless replacement in a linked binary.
      demand((versioned ? [replacement.Version] : ['', '(devel)']).includes(field(linked, 'replacementVersion')),
        'replacement version differs; ' + diagnostic);
      demand(field(linked, 'replacementSum') === field(replacement, 'Sum'), 'replacement h1 differs; ' + diagnostic);
    } else {
      demand(!Object.hasOwn(linked, 'replacement'), 'undeclared native module replacement');
      if (present(expected.Sum)) demand(linked.sum === expected.Sum, 'native module h1 differs: ' + name);
    }
  }
  return observed;
}

export function aarGoInvocationIdentity(raw, version, basename) {
  demand(typeof raw === 'string' && typeof version === 'string' && /^\p{Nd}+\.\p{Nd}+\.\p{Nd}+$/u.test(version),
    'raw AAR Go BuildInfo observation differs');
  const end = raw.indexOf('\n'), header = raw.slice(0, end), body = raw.slice(end + 1);
  const suffix = ': go' + version;
  demand(end >= 0 && body.startsWith('\t') && header.endsWith(suffix), 'raw AAR Go BuildInfo header/body differs');
  const filename = header.slice(0, -suffix.length);
  // Ignore redundant slash and dot components without resolving parent components.
  demand(filename.startsWith('/') && !filename.includes('\0') &&
    filename.split('/').findLast(part => part && part !== '.') === basename, 'raw AAR Go BuildInfo filename differs');
  return 'go' + version + '\n' + body;
}

function nativeBuildInfoReport(evidence) {
  const androidFields = ['source', 'graph', 'target', 'expectedId', 'actualId', 'raw'];
  const aarReinspection = closed(evidence, [...androidFields, 'originalAarGoBuildInfo']);
  if ((aarReinspection || closed(evidence, androidFields)) && evidence.target?.osName === 'android') {
    const facts = checkMobileBuildInfo(evidence);
    if (aarReinspection) {
      const { targets, abis } = evidence.source.android;
      const abi = abis[targets.indexOf('android/' + evidence.target.arch)];
      const basename = 'jni_' + abi + '_libbox.so';
      demand(aarGoInvocationIdentity(evidence.raw, facts.goVersion, basename) ===
        aarGoInvocationIdentity(evidence.originalAarGoBuildInfo, facts.goVersion, basename),
      'original AAR Go BuildInfo body differs');
    }
    return facts;
  }
  const bound = closed(evidence, ['source', 'graph', 'appleObservations']);
  demand((bound || closed(evidence, ['appleObservations'])) && Array.isArray(evidence.appleObservations)
    && evidence.appleObservations.length > 0, 'invalid Apple BuildInfo observations');
  return evidence.appleObservations.map(row => {
    if (closed(row, ['raw'])) return parseMobileBuildInfo(row.raw);
    demand(bound && closed(row, ['target', 'expectedId', 'actualId', 'raw']) && row.target?.osName === 'ios',
      'invalid bound Apple BuildInfo observation');
    return checkMobileBuildInfo({ ...row, source: evidence.source, graph: evidence.graph });
  });
}

export function readBoundedInput(maximum) {
  const bytes = Buffer.allocUnsafe(maximum + 1);
  let received = 0;
  while (received < bytes.length) {
    const count = readSync(0, bytes, received, bytes.length - received, null);
    if (count === 0) break;
    received += count;
  }
  demand(received <= maximum, 'mobile input contract is too large');
  return bytes.subarray(0, received);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  try {
    const args = process.argv.slice(2);
    if (args.length === 1 && args[0] === '--versions') {
      const source = readMobileSource();
      console.log(`${source.goVersion} ${source.version}`);
    } else if ((args.length === 2 || args.length === 3 && args[2] === '--generator-outputs') && args[0] === '--verify-checkout') {
      console.log(JSON.stringify(sourceCheckout(args[1], readBoundedInput(sourceContractBytes), false, args.length === 3)));
    } else if ((args.length === 3 || args.length === 4 && args[3] === '--generator-outputs') && args[0] === '--verify-checkout-file') {
      console.log(JSON.stringify(sourceCheckout(args[1], pinned(args[2], sourceContractBytes).bytes, false, args.length === 4)));
    } else if (args.length === 3 && args[0] === '--prepare-checkout') {
      console.log(JSON.stringify(sourceCheckout(args[1], pinned(args[2], sourceContractBytes).bytes, true)));
    } else if (args.length === 4 && args[0] === '--native-buildinfo') {
      const [, path, size, digest] = args;
      const { bytes, pin } = pinned(path, limits.controlBytes);
      demand(pin.bytes === Number(size) && pin.sha256 === digest, 'native BuildInfo evidence pin differs');
      const evidence = decode(bytes, limits.controlBytes);
      console.log(JSON.stringify(nativeBuildInfoReport(evidence)));
    } else {
      // The producer sends its full declaration once and reuses these plans.
      demand(args.length === 0, 'usage: source-admission.mjs [--versions | --verify-checkout ROOT [--generator-outputs] | --verify-checkout-file ROOT DECLARATION [--generator-outputs] | --prepare-checkout ROOT DECLARATION | --native-buildinfo PATH BYTES SHA256]');
      console.log(JSON.stringify(bindingPlans(validateSourceBytes(readBoundedInput(sourceContractBytes)))));
    }
  } catch (error) {
    console.error(error instanceof SyntaxError ? 'invalid mobile source declaration JSON' : error.message);
    process.exitCode = 1;
  }
}
