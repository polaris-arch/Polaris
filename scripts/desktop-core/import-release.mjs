#!/usr/bin/env node
// Import a published Core release or pin private test inputs and regenerate:
// the desktop consumer contract, the Core source fields of the mobile input
// contract, the `desktopRelease` selection and the kernel paragraphs of NOTICE.
//   node scripts/desktop-core/import-release.mjs --tag <Core tag>
//   node scripts/desktop-core/import-release.mjs --development <version> <commit> [<Core run> ...]
//   node scripts/desktop-core/import-release.mjs --check
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';
import { digest, kernelRepositoryIdentity, requireGraph as demand } from './source-graph.mjs';
import { developmentIndex, isDevelopmentSource } from './upstream-release.mjs';
import { developmentRows } from './development-artifacts.mjs';
import { publicBytes, RELEASE_TARGETS, validateReleaseContract } from './release-consumer.mjs';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
export const CONTRACT_PATH = 'scripts/desktop-core/release-contract.json';
const MOBILE_PATH = 'scripts/mobile-core/source-contract.json';
const REPO = 'polaris-arch/sing-box-polaris';
// Maintainer import through the logged-in gh CLI: Actions artifact downloads require a token.
const gh = (path) => execFileSync('gh', ['api', `repos/${REPO}/${path}`], { maxBuffer: 256 * 1024 * 1024 });
const api = (path) => JSON.parse(gh(path));
const json = (value) => JSON.stringify(value, null, 2) + '\n';
const COMPONENTS_START = '  - 桌面 sing-box ';
const COMPONENTS_END = '  - cronet-go ';
const SOURCE_START = '════ 对应源码 / Corresponding Source ════';
const LIBBOX_BUILD_SOURCE = 'cmd/internal/build_libbox/main.go';
const RUNTIME_CAPABILITIES_SOURCE = 'internal/boxruntime/runtime_capabilities.go';

export function coreSourcePolicy(goVersion, runtimeSource) {
  // Read exact declarations from the pinned Core source. One path can declare
  // multiple variants. A Core without these declarations retains its lock shape.
  const declared = /^[ \t]*add\(\s*"([^"]+)"\s*,\s*"([^"]+)"\s*,\s*"LOCAL_REPLACE"\s*,/gm;
  const fields = [...runtimeSource.replace(/\/\*[\s\S]*?\*\//g, '').matchAll(declared)];
  const policy = { goVersion };
  const capabilities = [
    ['dns.rules', 'predefined-neighbor-server-v1'],
    ['dns.proxy_ipv4_only', 'tun-proxy-ipv4-only-v1'],
    ['dns.rules', 'tun-encrypted-dns-fallback-v1'],
  ].filter(([path, variant]) => fields.some(([, declaredPath, declaredVariant]) =>
    path === declaredPath && variant === declaredVariant)).map(([, variant]) => variant);
  if (capabilities.length) policy.runtimeCapabilities = capabilities;
  return policy;
}

// Read one tag group from the Core libbox build tool, in source order.
export function libboxTags(source, name) {
  const calls = [...source.matchAll(new RegExp(`^\\t${name} = append\\(${name}, (.*)\\)$`, 'gm'))];
  demand(calls.length, `Core libbox ${name} missing in ${LIBBOX_BUILD_SOURCE}`);
  return calls.flatMap(([, tags]) => JSON.parse(`[${tags}]`));
}

export const releaseSelection = (contractSha256) => ({
  schema: 'polaris-app-release-selection-v1', contractPath: CONTRACT_PATH, contractSha256 });

// 1.15.0-polaris-alpha.12.22 -> 1.15.0-alpha.12, 1.15.0-polaris-beta.1.dev.1 -> 1.15.0-beta.1
// (the SagerNet baseline tag).
const upstream = (version) => version.replace(/-polaris-([a-z]+\.[0-9]+)(?:\.(?:dev\.)?[0-9]+)?$/, '-$1');

function components(desktop, mobile, contractSha256) {
  const repo = `https://github.com/${desktop.repository}`;
  return [
    `  - 桌面 sing-box v${desktop.version} (GPLv3) — ${repo}`,
    `        上游基线源码：https://github.com/SagerNet/sing-box/tree/v${upstream(desktop.version)}`,
    `        固定源码：${repo}/tree/${desktop.sourceCommit}`,
    ...(isDevelopmentSource(desktop)
      ? [...new Set(Object.values(desktop.platforms).map(row => `        开发构建：${repo}/actions/runs/${row.actionsArtifact.runId}`))]
      : [`        桌面发布：${repo}/releases/tag/${desktop.tag}`]),
    `        消费合同 SHA-256：${contractSha256}`,
    '        Linux SO / Windows DLL 随核同包；macOS 静态链接，无独立 sidecar。',
    `  - 移动端 libbox v${mobile.version} (GPLv3) — ${mobile.sourceURL}`,
    `        上游基线源码：https://github.com/SagerNet/sing-box/tree/v${upstream(mobile.version)}`,
    `        固定源码：${mobile.sourceURL}/tree/${mobile.sourceCommit}`,
    ...(isDevelopmentSource(mobile) ? [] : [`        源码标签：${mobile.sourceURL}/tree/${mobile.sourceTag}`]),
  ];
}

function correspondingSource(desktop, mobile) {
  const repo = `https://github.com/${desktop.repository}`;
  const desktopRef = isDevelopmentSource(desktop) ? desktop.sourceCommit : desktop.tag;
  const mobileRef = mobile.sourceTag ?? mobile.sourceCommit;
  return [
    SOURCE_START,
    '',
    `桌面 sing-box 源码：${repo}/tree/${desktopRef}（commit ${desktop.sourceCommit}）`,
    `桌面 sing-box 源码归档：${desktop.sourceArchive.url}`,
    `移动端 libbox 源码：${mobile.sourceURL}/tree/${mobileRef}（commit ${mobile.sourceCommit}）`,
    '对 Android 产物，完整对应源码还包括 Polaris 自身：https://github.com/polaris-arch/Polaris',
    '安装包不附带内核源码包；以上公开链接即对应源码的获取方式。',
    '',
    `Desktop sing-box source: ${repo}/tree/${desktopRef} (commit ${desktop.sourceCommit})`,
    `Desktop sing-box source archive: ${desktop.sourceArchive.url}`,
    `Mobile libbox source: ${mobile.sourceURL}/tree/${mobileRef} (commit ${mobile.sourceCommit})`,
    'For Android, Corresponding Source also includes Polaris\'s own complete source',
    'at https://github.com/polaris-arch/Polaris. Installers do not bundle the kernel',
    'source archive; the public links above are how to obtain the Corresponding',
    'Source. If a source link stops working, please open a project issue.',
    '',
  ];
}

// Replace only the generated regions; every other NOTICE line is hand-written.
export function renderNotice(notice, desktop, mobile, contractSha256) {
  const lines = notice.split('\n');
  const start = lines.findIndex((line) => line.startsWith(COMPONENTS_START));
  const end = lines.findIndex((line) => line.startsWith(COMPONENTS_END));
  const source = lines.indexOf(SOURCE_START);
  demand(start >= 0 && end > start && source > end, 'NOTICE generated regions missing');
  return [...lines.slice(0, start), ...components(desktop, mobile, contractSha256),
    ...lines.slice(end, source), ...correspondingSource(desktop, mobile)].join('\n');
}

export function generated(root = ROOT) {
  const raw = readFileSync(join(root, CONTRACT_PATH));
  const contract = validateReleaseContract(JSON.parse(raw)), contractSha256 = digest(raw);
  const mobile = JSON.parse(readFileSync(join(root, MOBILE_PATH), 'utf8'));
  demand(mobile.schema === 'polaris-mobile-fork-input-v1', 'Mobile source contract differs');
  const manifest = JSON.stringify({ desktopRelease: releaseSelection(contractSha256) }, null, 2) + '\n';
  const notice = renderNotice(readFileSync(join(root, 'NOTICE'), 'utf8'), contract, mobile, contractSha256);
  return { 'app/core-manifest.json': manifest, NOTICE: notice };
}

const INDEX_NAME = 'polaris-upstream-native-assets.json';
const INDEX_LIMIT = 32 << 20; // Core publisher's native index size limit.

// A formal build uses the durable public index, independent of Actions retention.
export async function readReleaseIndex(release, tag, read = publicBytes) {
  demand(release.draft === false && release.tag_name === tag && !tag.includes('.dev.'),
    'Expected a published Core release for this tag');
  const indexes = release.assets.filter((asset) => asset.name === INDEX_NAME);
  demand(indexes.length === 1, 'Expected one Release native asset index');
  const { state, size, digest: checksum, browser_download_url: url } = indexes[0];
  demand(state === 'uploaded' && Number.isSafeInteger(size) && size > 0 && size <= INDEX_LIMIT
    && /^sha256:[a-f0-9]{64}$/.test(checksum)
    && url === `https://github.com/${REPO}/releases/download/${tag}/${INDEX_NAME}`,
  'Release native asset index metadata differs');
  const raw = await read(url, size, true);
  demand(raw.length === size && `sha256:${digest(raw)}` === checksum, 'Release native asset index bytes differ');
  return raw;
}

async function publishedSource(tag) {
  const release = api(`releases/tags/${tag}`), raw = await readReleaseIndex(release, tag);
  const index = JSON.parse(raw), { version, tagObject, sourceCommit, sourceTree } = index;
  demand(index.schema === 'polaris-upstream-native-assets-v1' && index.repository === REPO && index.tag === tag,
    'Native asset index differs from the release');
  const platforms = Object.fromEntries(Object.entries(RELEASE_TARGETS).map(([key, target]) => {
    const row = index.platforms.find((r) => r.id === `sing-box-${version}-${target.os}-${target.arch}`);
    const assets = release.assets.filter((a) => a.digest === `sha256:${row?.archive.sha256}`);
    demand(assets.length === 1, `Release asset for ${key} missing`);
    const [{ name, size, id, browser_download_url: url }] = assets;
    row.archive.releaseName = name;
    return [key, { ...row, releaseAsset: { name, bytes: size, sha256: row.archive.sha256, assetId: id, releaseId: release.id, url } }];
  }));
  return { version, tag, sourceCommit, sourceTree, platforms, repositoryId: index.repositoryId, tagObject,
    releaseId: release.id, assetIndex: { sha256: digest(raw) }, producer: index.producer, legalFiles: index.legalFiles };
}

async function developmentSource(version, sourceCommit, runs) {
  demand(/^[a-f0-9]{40}$/.test(sourceCommit) && /\.dev\.[0-9]+$/.test(version),
    'Development requires a .dev.N version and full Core commit');
  const commit = api(`git/commits/${sourceCommit}`);
  demand(commit.sha === sourceCommit, 'Core development commit differs');
  const source = { sourceKind: 'development', version, sourceCommit, sourceTree: commit.tree.sha };
  if (!runs.length) return source; // Mobile-only iterations leave the desktop selection alone.
  const platforms = await developmentRows(runs.map(Number), source, RELEASE_TARGETS);
  const repositoryId = kernelRepositoryIdentity(REPO).id;
  return { ...source, repositoryId, tag: 'v' + version, platforms, assetIndex: developmentIndex(platforms),
    producer: { repository: REPO, repositoryId, workflow: '.github/workflows/build.yml', workflowCommit: sourceCommit } };
}

// Use the same legal set as the Core publisher. Read it from the pinned source
// archive in memory, so importing a development build needs no Release index.
function developmentLegalFiles(archive, tree) {
  const { Parser } = createRequire(import.meta.url)('tar');
  const parser = new Parser({ strict: true }), files = new Map();
  parser.push(gunzipSync(archive, { maxOutputLength: 512 * 1024 * 1024 }));
  parser.end();
  let chunks;
  for (let event; (event = parser.next());) {
    if (event.type === 'entry') {
      const path = event.entry.path.replace(/^[^/]+\//, '');
      chunks = undefined;
      if (event.entry.type === 'File' && (path === 'LICENSE' || path.startsWith('release/licenses/'))) {
        chunks = [];
        files.set(path, chunks);
      }
    } else if (event.type === 'body') chunks?.push(event.data);
  }
  const first = ['LICENSE', 'release/licenses/NOTICE'];
  return tree.filter(({ type, path }) => type === 'blob' && (path === 'LICENSE' || path.startsWith('release/licenses/')))
    .sort((a, b) => Number(first.includes(b.path)) - Number(first.includes(a.path)))
    .map(({ path, sha }) => {
      const bytes = Buffer.concat(files.get(path) ?? []);
      demand(createHash('sha1').update(`blob ${bytes.length}\0`).update(bytes).digest('hex') === sha, `Core license differs: ${path}`);
      return { bytes: bytes.length, content: bytes.toString(),
        path: path === 'LICENSE' ? 'licenses/LICENSE' : path.slice('release/'.length), sha256: digest(bytes) };
    });
}

async function importSource(source) {
  const { version, tag, tagObject, sourceCommit, sourceTree, platforms } = source;
  const tree = api(`git/trees/${sourceTree}?recursive=1`);
  demand(tree.sha === sourceTree && !tree.truncated, 'Indexed source tree listing differs or is truncated');
  const blob = (path) => {
    const found = tree.tree.find((entry) => entry.path === path && entry.type === 'blob');
    demand(found, `Source ${path} missing`);
    return Buffer.from(api(`git/blobs/${found.sha}`).content, 'base64');
  };
  let contract;
  const runtimeSource = tree.tree.some((entry) => entry.path === RUNTIME_CAPABILITIES_SOURCE && entry.type === 'blob')
    ? blob(RUNTIME_CAPABILITIES_SOURCE).toString('utf8') : '';
  if (platforms) {
    const url = `https://github.com/${REPO}/archive/${sourceCommit}.tar.gz`, response = await fetch(url);
    demand(response.ok, `Source archive HTTP ${response.status}`);
    const archive = Buffer.from(await response.arrayBuffer());
    contract = validateReleaseContract({ schema: 'polaris-upstream-native-release-consumer-v1',
      providerContract: 'polaris-upstream-native-release-v1', repository: REPO, repositoryId: source.repositoryId,
      ...(isDevelopmentSource(source) ? { sourceKind: source.sourceKind } : { releaseId: source.releaseId, tagObject }),
      version, tag, sourceCommit, sourceTree, sourcePolicy: coreSourcePolicy(platforms.linux.goVersion.slice(2), runtimeSource),
      sourceArchive: { name: `sing-box-polaris-${sourceCommit}.tar.gz`, url, bytes: archive.length, sha256: digest(archive) },
      assetIndex: source.assetIndex, producer: source.producer,
      legalFiles: isDevelopmentSource(source) ? developmentLegalFiles(archive, tree.tree) : source.legalFiles, platforms });
  }
  const text = blob('go.mod').toString(), toolchain = /^toolchain (\S+)$/m.exec(text)?.[1];
  const required = (module) => new RegExp(`^\\t${module.replaceAll('.', '\\.')} (\\S+)`, 'm').exec(text)?.[1];
  const vendors = Object.fromEntries([...text.matchAll(/^replace (\S+) => (\.\/third_party\/\S+)$/gm)].map(([, module, path]) => [module, {
    version: required(module), replacementPath: path }]));
  const sourcePolicy = { schema: 'polaris-reviewed-kernel-source-v4', sourceCommit, sourceTree, ...coreSourcePolicy(toolchain?.slice(2), runtimeSource),
    goDirective: /^go (\S+)$/m.exec(text)?.[1], toolchain, vendors };
  const mobile = JSON.parse(readFileSync(join(ROOT, MOBILE_PATH), 'utf8'));
  const libbox = blob(LIBBOX_BUILD_SOURCE).toString(), gomobile = required('github.com/sagernet/gomobile');
  mobile.android.tags = libboxTags(libbox, 'sharedTags');
  mobile.apple.tags = [...mobile.android.tags, ...libboxTags(libbox, 'darwinTags'), ...libboxTags(libbox, 'notMemcTags')];
  for (const platform of [mobile.android, mobile.apple]) platform.outputName = platform.outputName.replace(mobile.version, version);
  if (isDevelopmentSource(source)) {
    delete mobile.sourceTag;
    delete mobile.sourceTagObject;
    mobile.sourceKind = 'development';
    mobile.state = 'development-commit-bound; exact App mobile component receipts and acceptance pending';
  } else {
    delete mobile.sourceKind;
    mobile.sourceTag = tag;
    mobile.sourceTagObject = tagObject;
    mobile.state = 'reviewed-source-tag-bound; exact App mobile component receipts and acceptance pending';
  }
  Object.assign(mobile, { version, sourceCommit, sourceTree,
    goVersion: sourcePolicy.goVersion,
    gomobileVersion: gomobile, gobindVersion: gomobile, linkerFlags: blob('release/LDFLAGS').toString().trim(), sourcePolicy });
  const { validateMobileSource } = await import('../mobile-core/source-admission.mjs');
  validateMobileSource(mobile);
  const mobileJson = json(mobile);
  demand(Buffer.byteLength(mobileJson) <= 65536, 'mobile input contract is too large');
  if (contract) writeFileSync(join(ROOT, CONTRACT_PATH), json(contract));
  writeFileSync(join(ROOT, MOBILE_PATH), mobileJson);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  try {
    if (args.length === 1 && args[0] === '--check') {
      const stale = Object.entries(generated()).filter(([path, text]) => readFileSync(join(ROOT, path), 'utf8') !== text);
      demand(!stale.length, `Regenerate with import-release.mjs: ${stale.map(([path]) => path).join(', ')}`);
    } else {
      if (args.length === 2 && args[0] === '--tag') await importSource(await publishedSource(args[1]));
      else {
        demand(args.length >= 3 && args[0] === '--development',
          'Usage: import-release.mjs --tag <Core tag> | --development <version> <commit> [<Core run> ...] | --check');
        await importSource(await developmentSource(args[1], args[2], args.slice(3)));
      }
      for (const [path, text] of Object.entries(generated())) writeFileSync(join(ROOT, path), text);
    }
  } catch (error) {
    console.error(`import-release: ${error.message}`);
    process.exitCode = 1;
  }
}
