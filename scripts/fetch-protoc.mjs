#!/usr/bin/env node
/**
 * fetch-protoc.mjs — 下载钉扎版本的 protoc 到临时目录，供 CI 装配构建工具链。
 *
 * 用法：node scripts/fetch-protoc.mjs
 * CI 侧：脚本在 `GITHUB_PATH` / `GITHUB_ENV` 存在时自动完成 PATH 注册与 `PROTOC_EXPECT` 导出；
 *        本地跑只下载校验解压，并打印 bin 目录（不碰任何 CI 环境变量）。
 *
 * # 为什么有这个脚本（2026-08-18，CI-4）
 *
 * protoc 的版本、四平台 URL 和 sha256 在此统一维护。安装时校验下载摘要，
 * CI 随后检查 PATH 上实际工具的版本，与 fetch-core / fetch-dashboard 共用下载逻辑。
 *
 * 相比内联 bash 步还消掉两个平台分支：
 *   · sha256 校验走 node 的 `createHash` —— `sha256sum`（Linux）/ `shasum -a 256`（macOS）
 *     的分支没了，Git Bash 是否自带 `sha256sum` 这个「未经证实」也随之作废；
 *   · 解压走 `lib/extract-zip.mjs` —— 已在三平台 CI 腿绿过的那条路径，且与
 *     「调用它的 workflow step 是 bash 还是 pwsh」彻底解耦（Windows 钉 System32 bsdtar 绝对路径）。
 *
 * # 版本依据（要改版本先读完这段；原注释从 ci.yml 内联步迁来，此处即唯一真值）
 *
 *   · 旧口径 `23.x` 是被替掉的 `arduino/setup-protoc@v3` 的**默认值**，实际解析到 protoc
 *     23.4（2023-07-06 发布）—— 构建工具链版本此前一直是浮动的，不可复现；
 *   · 本仓 protoc 的唯一消费者是 `crates/singbox-grpc/build.rs`（tonic-prost-build 0.14 →
 *     prost-build 0.14.4），它对 protoc 的全部用法就是
 *     `--include_imports --include_source_info -o <fds> -I <dir> <proto>`，都是上古参数；
 *   · vendored `proto/started_service.proto` 是 proto3，无 import、无 proto3 `optional`
 *     （那条才需要 protoc ≥ 3.15）、只用到 oneof ⇒ 版本下限实际上是 3.x 任意一版；
 *   · 本机实测：protoc 3.21.12 / 23.4 / 35.1 对这份 proto 产出的 FileDescriptorSet
 *     **逐字节相同**（sha256 50ce0c7e4757…）。prost-build 的唯一输入就是这份 FDS ⇒
 *     生成的 Rust 代码与旧口径完全一致，升版本零行为差。2026-12-06 升 36.2 时以同一组参数
 *     复测，35.1 与 36.2 的 FDS 仍逐字节相同（sha256 931edc21676d…，-I 取本机路径）。
 *   故钉 36.2（2026-09-17 发布）。Linux 那份是静态可执行，不依赖
 *   glibc 版本；官方 zip 自带 `bin/` + `include/`，well-known types 的相对 include 保持原样。
 *
 * sha256 来源：本机 curl 下载 GitHub Release 资产后 `sha256sum` 实测，并与 GitHub Release
 * API 的资产 `digest` 字段逐条比对一致（防事后替换与传输截断；两者都出自 GitHub，不构成独立
 * 第三方校验 —— protobuf 官方没有发布校验和文件）。
 */
import { boundedDownload } from './lib/bounded-download.mjs';
import { createHash, randomUUID } from 'crypto';

import { extractZip } from './lib/extract-zip.mjs';
import {
  appendFileSync,
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  renameSync,
  readdirSync,
  lstatSync,
  writeFileSync,
} from 'fs';
import { tmpdir } from 'os';
import { join, dirname, resolve } from 'path';
import { pathToFileURL } from 'url';

const PROTOC_VERSION = '36.2';

/**
 * 平台 → 官方 release 资产名 + zip 的 sha256。键是 `process.platform-process.arch`。
 * 四条之外的平台组合**当场红**，不猜最近邻 —— 换 runner 架构时是加一行判据的事，
 * 不是静默下错架构的事。
 */
const ASSETS = {
  'linux-x64': { asset: 'linux-x86_64', sha256: '121f6c7afe1d4d0e3ea6aab9432038599250134cbf4474cb1167d2c7decd4278' },
  'win32-x64': { asset: 'win64', sha256: 'f0c128dc0d8492eceece83bb459a4c0e316764b929ffbf1aa416357fd644edd3' },
  'darwin-arm64': { asset: 'osx-aarch_64', sha256: '9cd98a532c5c5e0c4161314de0225de27e4c8a323917b6ea7b1b714d3ae23466' },
  'darwin-x64': { asset: 'osx-x86_64', sha256: '228cc7add4616cc14ca5e80dee83209d44449a7aee95a914ae748fa374efb078' },
};

const CACHE_MARKER = '.polaris-complete.json';
const REQUIRED_PROTOS = ['any', 'api', 'descriptor', 'duration', 'empty', 'field_mask',
  'source_context', 'struct', 'timestamp', 'type', 'wrappers'];

function cacheFiles(dir, prefix = '') {
  const files = [];
  for (const entry of readdirSync(join(dir, prefix), { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (rel === CACHE_MARKER) continue;
    const st = lstatSync(join(dir, rel));
    if (st.isDirectory()) files.push(...cacheFiles(dir, rel));
    else if (st.isFile() && st.size > 0) files.push(rel);
    else throw new Error(`invalid protoc cache member: ${rel}`);
  }
  return files.sort();
}

export function sealCache(dir, platform = process.platform) {
  const files = cacheFiles(dir);
  const required = [`bin/${platform === 'win32' ? 'protoc.exe' : 'protoc'}`,
    ...REQUIRED_PROTOS.map((name) => `include/google/protobuf/${name}.proto`)];
  for (const name of required) if (!files.includes(name)) throw new Error(`missing protoc member: ${name}`);
  if (platform !== 'win32') chmodSync(join(dir, 'bin/protoc'), 0o755);
  writeFileSync(join(dir, CACHE_MARKER), JSON.stringify(Object.fromEntries(files.map((name) =>
    [name, createHash('sha256').update(readFileSync(join(dir, name))).digest('hex')]))));
}

export function completeCache(dir, platform = process.platform) {
  try {
    const manifest = JSON.parse(readFileSync(join(dir, CACHE_MARKER), 'utf8'));
    const files = cacheFiles(dir);
    const required = [`bin/${platform === 'win32' ? 'protoc.exe' : 'protoc'}`,
      ...REQUIRED_PROTOS.map((name) => `include/google/protobuf/${name}.proto`)];
    return required.every((name) => files.includes(name)) &&
      JSON.stringify(Object.keys(manifest).sort()) === JSON.stringify(files) &&
      files.every((name) => manifest[name] === createHash('sha256').update(readFileSync(join(dir, name))).digest('hex'));
  } catch { return false; }
}

// Extraction and publication share the cache filesystem. Failed extraction never touches dest.
export function installCache(zip, dest, extract = extractZip, platform = process.platform) {
  mkdirSync(dirname(dest), { recursive: true });
  const stage = mkdtempSync(join(dirname(dest), '.protoc-stage-'));
  try {
    extract(zip, stage);
    sealCache(stage, platform);
    rmSync(dest, { recursive: true, force: true });
    renameSync(stage, dest);
  } finally { rmSync(stage, { recursive: true, force: true }); }
}

function main() {
const key = `${process.platform}-${process.arch}`;
const pinned = ASSETS[key];
if (!pinned) {
  console.error(
    `FAILED: 没有 ${key} 的 protoc 钉扎（ASSETS 表只有 ${Object.keys(ASSETS).join(' / ')}）—— ` +
      '新平台组合请下载对应资产、自算 sha256 后加一行，不要猜最近邻'
  );
  process.exit(1);
}

// CI 上用 RUNNER_TEMP（随 job 回收），本地用系统 tmp。
const base = process.env.RUNNER_TEMP || tmpdir();

// 落点绝不落进仓库——protoc 是构建工具不是随包产物（与 resources/ 下那批不同），库里多一份
// 只会漂。目录名织入**完整** sha：换版本或**同版本重钉 sha**
// 都换目录 ⇒ 必然重新下载重校验。⚠️ 不能只织前 12 位——confirm 轮 M13 实证：改 sha 尾位
// 的 hex 不动前缀 ⇒ 同目录 ⇒ 旧产物 skip 掉新 sha 的验证，重钉保护整个失效。
const dest = join(
  base,
  'polaris-protoc',
  `protoc-${PROTOC_VERSION}-${pinned.asset}-${pinned.sha256}`
);

const sha256 = (file) => createHash('sha256').update(readFileSync(file)).digest('hex');

// 已装配且非 --force 则直接复用（幂等重跑；sha 表换版后 dest 路径天然不同）。
const FORCE = process.argv.includes('--force');
if (!FORCE && completeCache(dest)) {
  console.log(`skip (up to date): ${dest}`);
} else {
  const work = mkdtempSync(join(tmpdir(), 'polaris-protoc-dl-'));
  let failed = false;
  try {
    const zip = join(work, 'protoc.zip');
    // 避开 GitHub 下载入口缓存的过期签名重定向；资产仍按固定 SHA 校验。
    const url = `https://github.com/protocolbuffers/protobuf/releases/download/v${PROTOC_VERSION}` +
      `/protoc-${PROTOC_VERSION}-${pinned.asset}.zip?cache-bust=${randomUUID()}`;
    console.log(`downloading ${url} ...`);
    boundedDownload(url, { output: zip,
      stdio: 'inherit',
    });
    const got = sha256(zip);
    if (got !== pinned.sha256) {
      throw new Error(`sha256 不符：期望 ${pinned.sha256}，实得 ${got}（版本漂移 / 投毒 / 截断）`);
    }
    console.log(`sha256 ok (${got.slice(0, 12)}…)`);
    installCache(zip, dest);
    console.log(`extracted → ${dest}`);
  } catch (e) {
    console.error(`FAILED: ${e.message}`);
    failed = true;
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
  // exit 放在 finally 之后：catch 里直接 process.exit 会跳过 finally、泄漏整个 mkdtemp 工作区
  //（catch 只记数、循环外统一 exit，就是为这个——照抄骨架时别把这处变形抄丢）。
  if (failed) process.exit(1);
}

const binDir = join(dest, 'bin');
const protocBin =
  process.platform === 'win32' ? join(binDir, 'protoc.exe') : join(binDir, 'protoc');
if (!existsSync(protocBin)) {
  console.error(`FAILED: ${binDir} 里没有 protoc 可执行 —— zip 布局变了？`);
  process.exit(1);
}
if (process.platform !== 'win32') {
  // 对齐被替掉的内联步的 `chmod +x`：zip 理论上带执行位，但「理论上有」不是判据。
  chmodSync(protocBin, 0o755);
}

// CI 装配：GITHUB_PATH/GITHUB_ENV 由 runner 提供；本地跑时两者不存在，走纯打印。
if (process.env.GITHUB_PATH) {
  // node 在 win32 上给出的已是 `C:\…` 形态，正是 GITHUB_PATH 要的；其余平台是 POSIX 路径。
  appendFileSync(process.env.GITHUB_PATH, `${binDir}\n`);
  console.log(`GITHUB_PATH += ${binDir}`);
} else {
  console.log(`bin 目录：${binDir}`);
}
if (process.env.GITHUB_ENV) {
  appendFileSync(process.env.GITHUB_ENV, `PROTOC_EXPECT=libprotoc ${PROTOC_VERSION}\n`);
  console.log(`PROTOC_EXPECT=libprotoc ${PROTOC_VERSION}`);
}

}
if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
