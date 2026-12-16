import { createHash } from 'node:crypto';
import { closeSync, constants, fsyncSync, lstatSync, mkdirSync, mkdtempSync, openSync, readdirSync,
  realpathSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { basename, isAbsolute, join, posix, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

import { decode, pinned, readMobileSource, receiptPolicy } from './source-admission.mjs';

const limits = receiptPolicy.receipt;
const SDKS = new Map([['device-arm64', 'iphoneos'], ['sim-arm64', 'iphonesimulator']]);

class AdmissionError extends Error {}

function requireSetting(condition, message) {
  if (!condition) throw new AdmissionError(message);
}

export function writeReceipt(path, facts) {
  const raw = Buffer.from(JSON.stringify(facts, null, 2) + '\n');
  requireSetting(raw.length <= limits.receiptBytes, 'receipt exceeds its byte budget');
  const temporary = path + '.tmp';
  const fd = openSync(temporary, 'wx', 0o600);
  try {
    try {
      writeFileSync(fd, raw);
      fsyncSync(fd);
    } finally { closeSync(fd); }
    renameSync(temporary, path);
  } catch (error) {
    rmSync(temporary, { force: true });
    throw error;
  }
}

function isObject(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function pin(raw) {
  return { bytes: raw.length, sha256: createHash('sha256').update(raw).digest('hex') };
}

const NATIVE_TUN_ARGS = 'PolarisNativeTunCompiler.args';
const NATIVE_TUN_CONTRACT = 'polaris-native-tun-v1';
const NATIVE_TUN_DEFINE = Buffer.from('-D\nPOLARIS_NATIVE_TUN_V1\n');
const HEADER_BYTES = 2 * 1024 ** 2;
const ARG_BYTES = 128;

// Match the Python parser's whitespace, word boundaries, and LF-only multiline anchors.
const TUN_SPACE = '\\u0009-\\u000d\\u001c-\\u0020\\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000';
const TUN_WS = `[${TUN_SPACE}]`;
const TUN_WORD = '[\\p{L}\\p{N}_]';
const TUN_WORD_END = `(?!${TUN_WORD})`;
const TUN_LINE_START = '(?:^|(?<=\\n))';
const TUN_TRIM = new RegExp(`^${TUN_WS}+|${TUN_WS}+$`, 'g');
const TUN_NAMES = new RegExp(`(?<!${TUN_WORD})(?:LibboxRuntimeTun(?:Platform|Session|Receipt)|setRuntimeTunPlatform|newTunSession)${TUN_WORD_END}`, 'u');
const trimTunSpace = text => text.replace(TUN_TRIM, '');
const stripHeaderComments = text => text.replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*/g, ' ');
const stripHeaderDirectives = text => text.replaceAll('\\\n', '').replace(/(?:^|(?<=\n))[ \t]*#[^\n]*/g, '');

// Exact selectors from the pinned sagernet/gomobile v0.1.13 generator.
const TUN_PLATFORM = {
  runtimeTunVersion: '- (int32_t)runtimeTunVersion;',
  newTunSession: '- (id<LibboxRuntimeTunSession> _Nullable)newTunSession:'
    + '(id<LibboxTunOptions> _Nullable)options previous:'
    + '(id<LibboxRuntimeTunSession> _Nullable)previous receipt:'
    + '(LibboxRuntimeTunReceipt* _Nullable)receipt error:'
    + '(NSError* _Nullable* _Nullable)error;',
};
const OWNER_ID = '- (NSString* _Nonnull)ownerID;';
const TUN_SESSION = {
  ownerID: OWNER_ID,
  fileDescriptor: '- (int32_t)fileDescriptor;',
  ...Object.fromEntries(['prepare', 'validate', 'abort', 'retire'].map(name =>
    [name, '- (BOOL)' + name + ':(NSError* _Nullable* _Nullable)error;'])),
};

function tunDeclaration(text, kind, name, protocols) {
  const bodies = [];
  const declaration = new RegExp(`@${kind}${TUN_WS}+${name}${TUN_WORD_END}([^\\n]*)`, 'gu');
  for (const match of text.matchAll(declaration)) {
    const tail = trimTunSpace(match[1]);
    if (tail.startsWith(';')) continue; // A forward declaration supplies no methods.
    const remainder = text.slice(match.index + match[0].length);
    const end = remainder.search(new RegExp(`@end${TUN_WORD_END}`, 'u'));
    requireSetting(end >= 0, 'native TUN declaration is unterminated: ' + name);
    const body = remainder.slice(0, end);
    requireSetting(!new RegExp(`@(?:protocol|interface)${TUN_WORD_END}`, 'u').test(body),
      'native TUN declaration overlaps another block: ' + name);
    if (kind === 'protocol') {
      requireSetting(new RegExp(`^<${TUN_WS}*NSObject${TUN_WS}*>$`).test(tail),
        'native TUN protocol inheritance differs: ' + name);
    } else {
      const inheritance = new RegExp(`^:${TUN_WS}*NSObject${TUN_WS}*<([^>]+)>${TUN_WS}*\\{?$`).exec(tail);
      requireSetting(inheritance, 'native TUN class inheritance differs: ' + name);
      const actual = inheritance[1].split(',').map(trimTunSpace);
      requireSetting(new Set(actual).size === actual.length && protocols.every(item => actual.includes(item)),
        'native TUN class protocol identity differs: ' + name);
    }
    bodies.push(body);
  }
  requireSetting(bodies.length === 1, 'native TUN declaration missing or duplicated: ' + name);
  return bodies[0];
}

function tunMethods(body, expected) {
  const declarations = body.match(new RegExp(`[-+]${TUN_WS}*\\([^;]*?;`, 'g')) ?? [];
  const token = new RegExp(`@?[A-Za-z_]${TUN_WORD}*|[^${TUN_SPACE}]`, 'gu');
  const tokens = value => value.match(token).join(' ');
  for (const [name, declaration] of Object.entries(expected)) {
    const selector = new RegExp(`^[-+]${TUN_WS}*\\([^)]*\\)${TUN_WS}*${name}${TUN_WORD_END}`, 'u');
    const candidates = declarations.filter(part => selector.test(part));
    requireSetting(candidates.length === 1 && tokens(candidates[0]) === tokens(declaration),
      'native TUN selector/return ABI differs: ' + name);
  }
}

function nativeTunABI(headers) {
  const texts = headers.map(stripHeaderComments);
  const relevant = texts.filter(text => TUN_NAMES.test(text));
  if (relevant.length === 0) return false;
  const conditional = new RegExp(`${TUN_LINE_START}${TUN_WS}*#${TUN_WS}*(if|ifdef|ifndef|elif|else|endif)${TUN_WORD_END}([^\\n]*)`, 'gu');
  for (const text of relevant) {
    const conditions = [...text.matchAll(conditional)];
    if (!conditions.length) continue;
    const guard = trimTunSpace(conditions[0][2]);
    // Only the generated include guard may condition these declarations.
    requireSetting(conditions.length === 2 && conditions[0][1] === 'ifndef' && /^__[A-Za-z0-9_]+_H__$/.test(guard)
      && conditions[1][1] === 'endif' && !trimTunSpace(conditions[1][2])
      && new RegExp(`${TUN_LINE_START}${TUN_WS}*#${TUN_WS}*define${TUN_WS}+${guard}${TUN_WS}*(?=\\n|$)`).test(text),
    'native TUN declarations use unsupported preprocessor conditions');
  }
  const text = texts.map(stripHeaderDirectives).join('\n');
  for (const [name, methods] of [['LibboxRuntimeTunPlatform', TUN_PLATFORM], ['LibboxRuntimeTunSession', TUN_SESSION]]) {
    tunMethods(tunDeclaration(text, 'protocol', name), methods);
    tunMethods(tunDeclaration(text, 'interface', name, ['goSeqRefInterface', name]), methods);
  }
  tunMethods(tunDeclaration(text, 'interface', 'LibboxRuntimeTunReceipt', ['goSeqRefInterface']),
    { ownerID: OWNER_ID, published: '- (BOOL)published;' });
  tunMethods(tunDeclaration(text, 'interface', 'LibboxCommandServer', ['goSeqRefInterface']),
    { setRuntimeTunPlatform: '- (BOOL)setRuntimeTunPlatform:'
      + '(id<LibboxRuntimeTunPlatform> _Nullable)platform error:(NSError* _Nullable* _Nullable)error;' });
  return true;
}

function checkCompilerOutput(path) {
  const info = lstatSync(path, { throwIfNoEntry: false });
  requireSetting(!info || info.isFile(), 'TLS/native compiler output redirected or is nonregular');
}

function writeCompilerArgs(path, bytes) {
  checkCompilerOutput(path);
  const flag = constants.O_WRONLY | constants.O_CREAT | constants.O_TRUNC | constants.O_NOFOLLOW | constants.O_NONBLOCK;
  writeFileSync(path, bytes, { flag });
}

function readCompilerArgs(path) {
  return pinned(path, ARG_BYTES, { allowEmpty: true });
}

// Receive the exact selected header contents already pinned by the caller.
export function nativeTunCompilerResponse(action, { headers, prepared, derived, receipt }) {
  requireSetting(['prepare', 'verify-parent', 'install', 'verify-installed'].includes(action)
    && typeof prepared === 'string' && prepared.length > 0, 'closed native TUN compiler action required');
  requireSetting(Array.isArray(headers) && headers.length > 0 && headers.length <= 64
    && headers.every(text => typeof text === 'string' && text.isWellFormed())
    && headers.reduce((total, text) => total + Buffer.byteLength(text), 0) <= HEADER_BYTES,
  'libbox generated header inventory exceeds budget');
  const present = nativeTunABI(headers);
  const args = present ? NATIVE_TUN_DEFINE : Buffer.alloc(0);
  const compilerArgs = pin(args);
  const result = { contractVersion: NATIVE_TUN_CONTRACT, present, compilerArgs };
  const original = join(prepared, NATIVE_TUN_ARGS);
  if (action === 'prepare') {
    writeCompilerArgs(original, args);
    requireSetting(readCompilerArgs(original).bytes.equals(args), 'prepared native TUN compiler response file changed');
    return result;
  }
  requireSetting(isObject(receipt) && Object.keys(receipt).length === 3
    && receipt.contractVersion === NATIVE_TUN_CONTRACT && receipt.present === present && Object.hasOwn(receipt, 'compilerArgs'),
  'prepared native TUN ABI decision differs from actual headers');
  const parent = readCompilerArgs(original);
  requireSetting(matchesPin(receipt.compilerArgs, parent.pin), 'parent native TUN compiler response file changed');
  requireSetting(parent.bytes.equals(args), 'unexpected native TUN compiler arguments');
  if (action === 'verify-parent') return result;

  requireSetting(typeof derived === 'string' && derived.length > 0, 'derived native TUN response directory required');
  const output = join(derived, NATIVE_TUN_ARGS);
  if (action === 'install') {
    writeCompilerArgs(output, parent.bytes);
  } else {
    requireSetting(readCompilerArgs(output).bytes.equals(parent.bytes),
      'installed native TUN compiler input changed');
  }
  return result;
}

const TLS_FLAGS = 'PolarisTLSFingerprintLinker.args';
const TLS_RECEIPT = 'PolarisTLSFingerprintLinker.json';
const TLS_RECEIPT_BYTES = 65536;
const TLS_FLAGS_BYTES = 256;
const TLS_FUNCTION = 'LibboxTLSFingerprintCapabilities';
const TLS_FLAG_CONTENT = Buffer.from(`-Xlinker\n-u\n-Xlinker\n_${TLS_FUNCTION}\n`);
const RECEIPT_LIMITS = receiptPolicy.receipt;
const headerDecoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });
const TLS_EXPORTED = new RegExp(`(?<!${TUN_WORD})_${TLS_FUNCTION}${TUN_WORD_END}`, 'u');

export function appleNativeTextDefinition(symbols, name, lowerCase = false) {
  const kind = lowerCase ? '[Tt]' : 'T';
  return new RegExp(`(?<!${TUN_WORD})${kind}${TUN_WS}+${RegExp.escape(name)}${TUN_WS}*(?=\\n|$)`, 'u').test(symbols);
}

// The pinned gomobile v0.1.13 generator maps (string, error) to an
// NSString* return and an NSError** argument. Source-derived declarations
// are checked here; fresh framework and Swift compilation remain separate.
const HOT_HANDLER = {
  runtimePersistenceMode: '- (NSString* _Nonnull)runtimePersistenceMode;',
  persistRuntimeConfiguration: '- (BOOL)persistRuntimeConfiguration:(NSString* _Nullable)incarnation revision:(int64_t)revision effectiveDigest:(NSString* _Nullable)effectiveDigest configContent:(NSString* _Nullable)configContent error:(NSError* _Nullable* _Nullable)error;',
};
const HOT_CONTRACTS = [
  ['interface', 'LibboxCommandServer', 'goSeqRefInterface', {
    runtimeCapabilities: '- (NSString* _Nonnull)runtimeCapabilities:(NSError* _Nullable* _Nullable)error;',
    startOrReloadServiceWithRetryableRuntimePersistence: '- (BOOL)startOrReloadServiceWithRetryableRuntimePersistence:(NSString* _Nullable)configContent options:(LibboxOverrideOptions* _Nullable)options handler:(id<LibboxRuntimePersistenceHandler> _Nullable)handler error:(NSError* _Nullable* _Nullable)error;',
  }],
  ['protocol', 'LibboxRuntimePersistenceHandler', 'NSObject', HOT_HANDLER],
  ['interface', 'LibboxRuntimePersistenceHandler', 'goSeqRefInterface, LibboxRuntimePersistenceHandler', HOT_HANDLER],
  ['interface', 'LibboxOverrideOptions', 'goSeqRefInterface', { init: '- (nonnull instancetype)init;' }],
];
const VALIDATION_RECEIVER = 'LibboxConfigValidationResult';
const VALIDATION_GETTERS = ['getCleanup', 'getCleanupError', 'getConfigDigest', 'getContractVersion', 'getRequestID',
  'getTailscaleStoreMembership', 'getTailscaleStoreRetirement', 'getValidation', 'getValidationError'];
const SDK_SYMBOLS = ['NewManagedStrictCommandServer', 'exportTailscaleDirectoryCapability', 'activateTailscaleDirectoryDomain',
  'exportTailscaleDirectoryRetirement', 'NewTransientCommandServer', 'NewStrictCommandServer', 'InterfaceUpdateListenerIdentity',
  'CheckConfigWithResult', 'ConfigValidationContractVersion', 'exportTailscaleStoreRetirement', 'getTailscaleStoreRetirement',
  'getTailscaleStoreMembership', 'wakeNow', 'recordScreenState'];
const SDK_INTERFACE_BASE = TUN_WS + '*:' + TUN_WS + '*NSObject' + TUN_WS + '*';
const SDK_INTERFACE_BODY = TUN_WS + '*\\{' + TUN_WS + '*\\}';
const SDK_END = '@end' + TUN_WORD_END;
const sdkTokens = value => (value.match(new RegExp('[A-Za-z_]' + TUN_WORD + '*|[^' + TUN_SPACE + ']', 'gu')) ?? []).join(' ');
const sdkReturn = new RegExp('^NSString' + TUN_WS + '*\\*' + TUN_WS + '*_Nonnull$', 'u');

function sdkMethods(body, allowProperties, label) {
  // Same-line duplicate getters and setters enter the same method table.
  const statements = body.split(';');
  requireSetting(!trimTunSpace(statements.pop()), 'unterminated Objective-C ' + label);
  const methods = new Map(), properties = [];
  const methodPattern = new RegExp('^([-+])' + TUN_WS + '*\\(([^()]*)\\)' + TUN_WS
    + '*([A-Za-z_]' + TUN_WORD + '*)' + TUN_WS + '*(.*)$', 'su');
  for (const piece of statements) {
    const statement = trimTunSpace(piece);
    if (!statement) continue;
    if (allowProperties && statement.startsWith('@property')) {
      properties.push(statement);
      continue;
    }
    const method = methodPattern.exec(statement);
    requireSetting(method, 'unexpected Objective-C ' + label);
    const [, sign, returnType, name, args] = method;
    const named = methods.get(name) ?? [];
    named.push({ sign, returnType: trimTunSpace(returnType), args: trimTunSpace(args), statement });
    methods.set(name, named);
  }
  return { methods, properties };
}

function validationGetterContract(code) {
  const prefix = '@interface' + TUN_WS + '+' + VALIDATION_RECEIVER + TUN_WORD_END;
  requireSetting([...code.matchAll(new RegExp(prefix, 'gu'))].length === 1,
    'one generated Objective-C validation result receiver required');
  const receivers = [...code.matchAll(new RegExp(prefix + SDK_INTERFACE_BASE + '<' + TUN_WS + '*goSeqRefInterface'
    + TUN_WS + '*>' + SDK_INTERFACE_BODY + '(.*?)' + SDK_END, 'gsu'))];
  requireSetting(receivers.length === 1, 'generated Objective-C validation result receiver differs');
  const { methods, properties } = sdkMethods(receivers[0][1], true, 'result declaration');
  const getters = {};
  for (const selector of VALIDATION_GETTERS) {
    const named = methods.get(selector) ?? [];
    requireSetting(named.length === 1 && named[0].sign === '-' && !named[0].args && sdkReturn.test(named[0].returnType),
      'generated Objective-C immutable getter differs: ' + selector);
    requireSetting(!methods.has('set' + selector.slice(3)), 'generated Objective-C validation result setter: ' + selector);
    const field = selector[3].toLowerCase() + selector.slice(4);
    const alias = new RegExp('(?<!' + TUN_WORD + ')' + field + TUN_WORD_END, 'u');
    requireSetting(!properties.some(item => alias.test(item)), 'generated Objective-C validation result property alias: ' + field);
    getters[selector] = '- (NSString* _Nonnull)' + selector + ';';
  }
  return { receiver: VALIDATION_RECEIVER, getters };
}

export function sdkHeaderContracts(header) {
  for (const symbol of SDK_SYMBOLS) {
    requireSetting(header.includes(symbol), 'generated Objective-C API missing: ' + symbol);
  }
  // The original SDK checks remove comments in two passes, with no separator.
  const code = header.replace(/\/\*.*?\*\//gs, '').replace(/\/\/[^\n]*/g, '');
  const validationResultGetterContract = validationGetterContract(code);
  const hotObjectiveCContract = {};
  for (const [kind, owner, protocols, declarations] of HOT_CONTRACTS) {
    const prefix = '@' + kind + TUN_WS + '+' + owner + TUN_WORD_END;
    // A forward protocol declaration does not define a callable receiver.
    requireSetting([...code.matchAll(new RegExp(prefix + '(?!' + TUN_WS + '*;)', 'gu'))].length === 1,
      'one generated Objective-C HOT receiver required: ' + kind + ' ' + owner);
    const isInterface = kind === 'interface';
    const base = isInterface ? SDK_INTERFACE_BASE : TUN_WS + '*';
    const body = isInterface ? SDK_INTERFACE_BODY : '';
    const receivers = [...code.matchAll(new RegExp(prefix + base + '<([^<>]+)>' + body + '(.*?)' + SDK_END, 'gsu'))];
    requireSetting(receivers.length === 1 && sdkTokens(receivers[0][1]) === sdkTokens(protocols),
      'generated Objective-C HOT receiver/conformance differs: ' + kind + ' ' + owner);
    const { methods } = sdkMethods(receivers[0][2], isInterface, 'HOT declaration: ' + owner);
    for (const [name, declaration] of Object.entries(declarations)) {
      const named = methods.get(name) ?? [];
      requireSetting(named.length === 1 && sdkTokens(named[0].statement + ';') === sdkTokens(declaration),
        'generated Objective-C HOT method differs: ' + kind + ' ' + owner + '.' + name);
    }
    hotObjectiveCContract['@' + kind + ' ' + owner] = { ...declarations };
  }
  return { validationResultGetterContract, hotObjectiveCContract };
}

function tlsCapabilityPresent(headers, defined) {
  const nullableRegions = new RegExp(`(?<!${TUN_WORD})NS_ASSUME_NONNULL_(?:BEGIN|END)${TUN_WORD_END}`, 'gu');
  const functionMarker = new RegExp(`(?<!${TUN_WORD})${TLS_FUNCTION}${TUN_WORD_END}${TUN_WS}*\\(`, 'u');
  const declarations = headers.flatMap(header => stripHeaderDirectives(stripHeaderComments(header))
    .replace(nullableRegions, '').split(/[;{}]/).filter(part => functionMarker.test(part)).map(trimTunSpace));
  requireSetting((declarations.length > 0) === defined, 'libbox TLS capability declaration/definition mismatch');
  if (defined) {
    const abi = new RegExp(`^(?:FOUNDATION_EXPORT${TUN_WS}+)?NSString${TUN_WS}*\\*${TUN_WS}*_Nonnull${TUN_WS}+${TLS_FUNCTION}`
      + `${TUN_WS}*\\(${TUN_WS}*NSError${TUN_WS}*\\*${TUN_WS}*_Nullable${TUN_WS}*\\*${TUN_WS}*_Nullable${TUN_WS}+${TUN_WORD}+${TUN_WS}*\\)$`, 'u');
    requireSetting(declarations.length === 1, 'libbox TLS capability declaration is not unique');
    requireSetting(abi.test(declarations[0]), 'libbox TLS capability C ABI differs from the optional Swift bridge');
  }
  return defined;
}

export function sdkFrameworkLibraries(libraries) {
  requireSetting(Array.isArray(libraries) && libraries.length === 2 && libraries.every(isObject)
    && new Set(libraries.map(row => row.LibraryIdentifier)).size === 2, 'framework device/simulator library inventory differs');
  const variants = new Set(libraries.map(row => row.SupportedPlatformVariant ?? null));
  requireSetting(variants.has(null) && variants.has('simulator'), 'framework must contain one device and one simulator library');
  const leaf = name => typeof name === 'string' && name.length > 0 && name !== '.' && name !== '..'
    && posix.basename(name) === name;
  return libraries.map(row => {
    requireSetting(row.SupportedPlatform === 'ios' && leaf(row.LibraryIdentifier) && leaf(row.LibraryPath),
      'framework must contain only device/simulator iOS');
    const architectures = row.SupportedArchitectures;
    requireSetting(Array.isArray(architectures) && architectures.length === 1 && architectures[0] === 'arm64',
      'framework declared architecture inventory differs');
    return { identifier: row.LibraryIdentifier, path: row.LibraryPath, architectures,
      target: row.SupportedPlatformVariant === 'simulator' ? 'ios-arm64-simulator' : 'ios-arm64' };
  });
}

function matchesPin(expected, actual) {
  return isObject(expected) && Object.keys(expected).length === 2
    && expected.bytes === actual.bytes && expected.sha256 === actual.sha256;
}

function frameworkInput(boundary, path) {
  let physical;
  try { physical = realpathSync(path); } catch { throw new Error('libbox framework input missing or unresolvable'); }
  const subpath = relative(boundary, physical);
  requireSetting(!isAbsolute(subpath) && subpath !== '..' && !subpath.startsWith(`..${sep}`),
    'libbox input escaped selected framework');
  return physical;
}

function selectedTLSInputs(env) {
  const root = env.POLARIS_MOBILE_LINK_INPUT;
  const context = pinned(root, RECEIPT_LIMITS.receiptBytes);
  requireSetting(context.pin.sha256 === env.POLARIS_MOBILE_LINK_INPUT_SHA256,
    'actual mobile link context changed before TLS capability preparation');
  const link = decode(context.bytes, RECEIPT_LIMITS.receiptBytes);
  const device = env.PLATFORM_NAME === SDKS.get('device-arm64');
  requireSetting((device || env.PLATFORM_NAME === SDKS.get('sim-arm64')) && env.ARCHS === 'arm64',
    'unrequested PacketTunnel TLS capability target');
  const identifier = device ? 'ios-arm64' : 'ios-arm64-simulator';
  const selected = link.componentOutput?.slices?.[identifier];
  requireSetting(selected?.libraryIdentifier === identifier, 'selected libbox slice differs from PacketTunnel target');
  const framework = resolve(link.framework, identifier, 'Libbox.framework');
  requireSetting(lstatSync(framework, { throwIfNoEntry: false })?.isDirectory(), 'libbox framework root redirected/missing');
  const boundary = realpathSync(framework);
  const binaryPath = frameworkInput(boundary, join(framework, 'Libbox'));
  const { pin: binary } = pinned(binaryPath, RECEIPT_LIMITS.artifactBytes);
  requireSetting(matchesPin(selected.binary, binary), 'actual libbox link bytes differ');
  const headerRoot = frameworkInput(boundary, join(framework, 'Headers'));
  const files = readdirSync(headerRoot).filter(name => name.endsWith('.h')).sort();
  requireSetting(files.length > 0 && files.length <= 64, 'libbox generated header inventory exceeds budget');
  let remaining = HEADER_BYTES;
  const headers = Object.create(null);
  for (const name of files) {
    const path = frameworkInput(boundary, join(headerRoot, name));
    requireSetting(statSync(path).size <= remaining, 'libbox generated header inventory exceeds budget');
    const { bytes, pin } = pinned(path, remaining);
    remaining -= bytes.length;
    headers[basename(path)] = { text: headerDecoder.decode(bytes), pin };
  }
  return { binaryPath, binary, headers };
}

function observedTLSOutput(path, maximum = RECEIPT_LIMITS.controlBytes) {
  requireSetting(isAbsolute(path ?? ''), 'absolute original TLS observation required');
  const { bytes } = pinned(path, maximum, { allowEmpty: true });
  return headerDecoder.decode(bytes).replace(/\r\n?/g, '\n');
}

// Xcode consumes only the prepared bytes. The archive parent still uses its
// inherited reservation and registered native runner to obtain nm/exports.
function tlsCompilerResponse(action, env, files) {
  if (action === 'verify-final-nm') {
    requireSetting(files.length === 1, 'one final TLS symbol observation required');
    requireSetting(appleNativeTextDefinition(observedTLSOutput(files[0]), '_' + TLS_FUNCTION),
      'final PacketTunnel stripped the actual TLS capability function');
    return;
  }
  if (action === 'verify-final') {
    const observation = decode(Buffer.from(observedTLSOutput(files[0], TLS_RECEIPT_BYTES)), TLS_RECEIPT_BYTES);
    const { capabilityPresent, nativeTunHeaderABIAvailable } = observation;
    requireSetting(typeof capabilityPresent === 'boolean' && typeof nativeTunHeaderABIAvailable === 'boolean'
      && files.length === (capabilityPresent ? 2 : 1), 'final TLS observation structure differs');
    if (capabilityPresent) requireSetting(TLS_EXPORTED.test(observedTLSOutput(files[1])),
      'final PacketTunnel TLS capability function is not dynamically discoverable');
    const executable = pinned(join(env.TARGET_BUILD_DIR, env.EXECUTABLE_PATH), RECEIPT_LIMITS.artifactBytes).pin;
    return { scope: 'actual-final-PacketTunnel-static-link', capabilityPresent, executable,
      nativeTunHeaderABIAvailable, loadedQueryExecuted: false };
  }
  requireSetting(files.length === (action === 'prepare' ? 2 : 0), 'unexpected TLS observation files');
  if (action === 'select') return selectedTLSInputs(env);
  const derived = env.DERIVED_FILE_DIR;
  requireSetting(typeof derived === 'string' && derived.length > 0, 'TLS compiler response directory required');
  if (action === 'prepare') {
    const maximum = 6 * HEADER_BYTES + TLS_RECEIPT_BYTES;
    const input = decode(Buffer.from(observedTLSOutput(files[0], maximum)), maximum);
    const defined = appleNativeTextDefinition(observedTLSOutput(files[1]), '_' + TLS_FUNCTION);
    const headers = Object.entries(input.headers);
    const texts = headers.map(([, header]) => header.text);
    const capabilityPresent = tlsCapabilityPresent(texts, defined);
    mkdirSync(derived, { recursive: true });
    const flagsPath = join(derived, TLS_FLAGS), receiptPath = join(derived, TLS_RECEIPT);
    checkCompilerOutput(flagsPath);
    checkCompilerOutput(receiptPath);
    const nativeTun = nativeTunCompilerResponse('prepare', { headers: texts, prepared: derived });
    const flags = capabilityPresent ? TLS_FLAG_CONTENT : Buffer.alloc(0);
    const receipt = { capabilityPresent, binary: input.binary, headers: Object.fromEntries(headers.map(([name, row]) => [name, row.pin])),
      flags: pin(flags), nativeTun };
    writeCompilerArgs(flagsPath, flags);
    writeCompilerArgs(receiptPath, `${JSON.stringify(receipt)}\n`);
    return;
  }

  requireSetting(['install', 'verify-installed', 'verify-parent'].includes(action), 'closed TLS compiler response action required');
  const prepared = env.POLARIS_TLS_PREPARED_ROOT;
  const receipt = pinned(join(prepared, TLS_RECEIPT), TLS_RECEIPT_BYTES);
  requireSetting(receipt.pin.sha256 === env.POLARIS_TLS_PREPARED_SHA256, 'parent TLS capability receipt changed');
  const value = decode(receipt.bytes, TLS_RECEIPT_BYTES);
  requireSetting(isObject(value) && Object.keys(value).length === 5
    && ['binary', 'headers', 'flags', 'nativeTun'].every(key => Object.hasOwn(value, key))
    && typeof value.capabilityPresent === 'boolean',
  'prepared TLS capability receipt structure differs');
  const flags = pinned(join(prepared, TLS_FLAGS), TLS_FLAGS_BYTES, { allowEmpty: true });
  requireSetting(matchesPin(value.flags, flags.pin), 'parent TLS capability flags changed');
  const { binary, headers } = selectedTLSInputs(env);
  const headerEntries = Object.entries(headers);
  requireSetting(matchesPin(value.binary, binary) && isObject(value.headers)
    && Object.keys(value.headers).length === headerEntries.length
    && headerEntries.every(([name, row]) => matchesPin(value.headers[name], row.pin)),
  'prepared TLS capability inputs differ from selected framework');
  requireSetting(flags.bytes.equals(value.capabilityPresent ? TLS_FLAG_CONTENT : Buffer.alloc(0)),
    'unexpected TLS capability linker flags');

  if (action !== 'verify-parent') mkdirSync(derived, { recursive: true });
  const derivedFlags = join(derived, TLS_FLAGS), derivedReceipt = join(derived, TLS_RECEIPT);
  if (action === 'install') {
    checkCompilerOutput(derivedFlags);
    checkCompilerOutput(derivedReceipt);
  }
  const nativeTun = nativeTunCompilerResponse(action, {
    headers: headerEntries.map(([, row]) => row.text), prepared, derived, receipt: value.nativeTun,
  });
  if (action === 'install') {
    writeCompilerArgs(derivedFlags, flags.bytes);
    writeCompilerArgs(derivedReceipt, receipt.bytes);
  } else if (action === 'verify-parent') {
    requireSetting(realpathSync(derived) === realpathSync(prepared), 'final TLS verifier must use parent prepared inputs');
    return { capabilityPresent: value.capabilityPresent, nativeTunHeaderABIAvailable: nativeTun.present };
  } else {
    requireSetting(pinned(derivedFlags, TLS_FLAGS_BYTES, { allowEmpty: true }).bytes.equals(flags.bytes)
      && pinned(derivedReceipt, TLS_RECEIPT_BYTES).bytes.equals(receipt.bytes), 'installed TLS linker inputs changed');
    return { scope: 'installed TLS linker input bytes only; final native verification belongs to parent',
      loadedQueryExecuted: false };
  }
}

export async function observeTLS(action, env, log, runner, run = runner.run) {
  // Existing runner validates and registers the inherited original descriptor
  // and owns the native processes; Xcode hooks only read prepared bytes.
  requireSetting((env.POLARIS_BUILD_RESERVATION_FD !== undefined || runner.hasReservation())
    && env.POLARIS_FORMAL_APP_BUILD === '1', 'native TLS inspection must inherit admitted parent reservation');
  const root = env.POLARIS_APP_WORK;
  requireSetting(isAbsolute(root ?? ''), 'absolute TLS observation work required');
  return runner.withReservation(root, readMobileSource(), async () => {
    const command = [process.execPath, fileURLToPath(import.meta.url), '--tls-link'];
    const observations = mkdtempSync(join(root, basename(log, '.log') + '-'));
    const observed = join(observations, 'input.log');
    const nm = join(observations, 'nm.log');
    const exports = join(observations, 'exports.log');
    const stdout = path => path + '.stdout.raw';
    const node = (arguments_, output) => run([...command, ...arguments_], { env, log: output, timeoutSeconds: 30 });
    const symbols = target => run(['xcrun', 'nm', '--no-llvm-bc', '-gU', target], { env, log: nm, capture: 'none' });
    if (action === 'prepare') {
      const selection = decode(Buffer.from(await node(['select'], observed)), 6 * (2 * 1024 ** 2) + 65536);
      await symbols(selection.binaryPath);
      return node(['prepare', stdout(observed), stdout(nm)], log);
    }
    requireSetting(action === 'verify', 'unknown native TLS observation action');
    const observation = decode(Buffer.from(await node(['verify-parent'], observed)), 65536);
    const arguments_ = ['verify-final', stdout(observed)];
    if (observation.capabilityPresent) {
      const executable = join(env.TARGET_BUILD_DIR, env.EXECUTABLE_PATH);
      await symbols(executable);
      await node(['verify-final-nm', stdout(nm)]);
      await run(['xcrun', 'dyld_info', '-exports', executable], { env, log: exports, capture: 'none' });
      arguments_.push(stdout(exports));
    }
    return node(arguments_, log);
  });
}

const entry = process.argv[1];
if (entry && basename(entry) === 'apple-admission.mjs' && realpathSync(entry) === fileURLToPath(import.meta.url)) {
  const [, , mode, action, ...extra] = process.argv;
  try {
    if (mode === '--tls-link') {
      const result = tlsCompilerResponse(action, process.env, extra);
      if (result !== undefined) console.log(JSON.stringify(result));
    } else if (mode === '--sdk-header-contract' || mode === '--sdk-framework-libraries') {
      const header = mode === '--sdk-header-contract';
      const subject = header ? 'Apple SDK header observation' : 'Apple SDK library inventory';
      requireSetting(isAbsolute(action ?? '') && extra.length === 2, 'pinned ' + subject + ' required');
      const maximum = header ? limits.artifactBytes : limits.controlBytes;
      const { bytes, pin } = pinned(action, maximum);
      requireSetting(matchesPin({ bytes: Number(extra[0]), sha256: extra[1] }, pin), subject + ' pin differs');
      const result = header ? sdkHeaderContracts(headerDecoder.decode(bytes))
        : sdkFrameworkLibraries(decode(bytes, maximum));
      console.log(JSON.stringify(result));
    } else {
      throw new AdmissionError('unknown Apple admission mode');
    }
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
