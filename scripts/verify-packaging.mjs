#!/usr/bin/env node
/**
 * verify-packaging.mjs — 打包链不变量检查（四模式）。
 *
 * 校验各安装包的 Core、公共资源和发布资产。四种模式均可独立执行。
 *
 *   node scripts/verify-packaging.mjs confs
 *     从 product.json 和发布矩阵校验产品身份、各平台资源、许可文本及安装配置。
 *
 *   node scripts/verify-packaging.mjs payload --label <label> --root <bundle 根>
 *     构建后：`--root` 收 **bundle 根**（`target/release/bundle`，传了 --target 时
 *     `target/<triple>/release/bundle`），对该 label 的**每个 bundle target 各自**断言
 *     「恰含本平台那一份内核、且字节大小与源 `resources/<平台>/` 一致」。
 *     Linux 原核与两动态 Cronet 库要求完整 SHA/权限一致；Cronet 还须匹配 manifest pin及静态 ABI。
 *     AppImage 实际成员的同一契约由 postprocess 重封后校验。
 *     ⚠️ 不可指向 `target/release`：那里的 `_up_/resources/` 是 **cargo build script 的 staging copy**，
 *        与 bundler 有没有把内核铺进包无关，打在它上面等于没有门（详见 BUNDLE_TREES 注释）。
 *     ⚠️ windows 腿是**例外**：NSIS 把资源从源路径直接编进 .exe，bundle 侧无副本可扫，
 *        该腿如实退化为 **staging 检查**（输出里明确标注），不冒充产物验证。
 *
 *   node scripts/verify-packaging.mjs assets --label <label> --dir <dir>
 *     构建后：把产物文件名喂给 `crates/updater/src/github.rs::find_suitable_update_asset`
 *     的同一套选包规则，断言本 job 产出的资产**恰好命中一个**。
 *     Windows 契约尤其脆，且**按形态分成两条互不相交的规则**：
 *       - installed → `.exe` 且名含 `win`。历史安装器名 `Polaris_<ver>_x64-setup.exe`
 *         **不含 win** ⇒ 不改名的话 Windows 用户永远收不到更新且静默。
 *       - loose（便携）→ `Polaris_<版本>_x64-win-Portable.zip`。便携产物是 zip，结构性进不了上面那条 `.exe`
 *         过滤；此前两个形态共用同一候选集 ⇒ 便携用户恒被发 NSIS 安装器（#72 形态错配本体，
 *         2026-07-22 修）。故这里两条规则各自断言，只镜像一半就等于没守住便携形态。
 *     `--label release` 是**桌面聚合口径**（四 job 产物汇进同一 release 后跑）：断言两个架构的 dmg
 *     各恰一个 + win setup 恰一个 + 便携 zip 恰一个 + linux 双形态各恰一个（6 个平台交付物，
 *     聚合 release 另含 SHA256SUMS），
 *     且便携候选与安装态候选不相交。per-job 口径断言「不得出现另一架构」，
 *     聚合侧两架构本就都在，故必须分开，不能复用。
 *     `--label release-all` 在最终发布聚合时再要求三种 Android APK，完整九件资产与 SHA256SUMS 恰等。
 *
 *     assets 模式除命名外还有**两道内容门**（射程都只覆盖 updater 会真正命中的那些资产）：
 *       - **体积门（U2）**：`> MAX_UPDATE_ASSET_BYTES` 即红。见该常量文档；
 *       - **摘要门（U3）**：`--label release` / `release-all` 下 `SHA256SUMS` 缺失、格式坏、覆盖面对不上或
 *         逐条摘要不符即红。见 [`checkSha256Sums`]。
 *     `--names-only` 供**发布后**那一遍用：那时喂进来的是按真实资产名造的**同名空文件**
 *     （不回下 ~600 MB 真产物），体积与摘要在其上不可判定，故显式跳过并在输出里如实标注 ——
 *     缺了这个开关，那一遍会用 0 字节的假文件去比摘要，得到一片恒红。
 *
 *   node scripts/verify-packaging.mjs inventory --label <label> (--root <bundle 根> | --static)
 *     **包内容白名单**：把「包里该有什么」从默认放行改成**逐条登记**，登记表以外的文件一律红。
 *     上面三个模式全部只问「**该在**的东西在不在」，没有一道问「**不该在**的东西在不在」——
 *     所以下面这些此前整条逃逸（2026-08-29 实证，见 [`payloadAllowRules`] 与不变量 E）。
 *       --root   产物/staging 清点：枚举资源载荷树的全部文件，逐条对账（含「该有的够不够」）。
 *       --static 静态推导清点：不需要构建产物，从产品资源清单的 `bundle.resources`
 *                × 工作树 `resources/` 推出「将进包的文件集合」再对账。**只判「多余」方向**
 *                （「缺失」方向此时不可判定：helper 由 CI 现编现铺，conf 检查跑在那之前），
 *                射程差额在输出里如实标注。
 *
 * 退出码：0 = 全部不变量成立；1 = 有违反（逐条打印）；2 = 用法错误（缺必填参数）。
 */

import { rejectLocalDistribution, rejectLocalExecutables } from './desktop-core/local-development.mjs';
import { readFileSync, existsSync, lstatSync, realpathSync, statSync, readdirSync, openSync, readSync, closeSync } from 'fs';
import { createHash } from 'crypto';
import { execFileSync } from 'child_process';
import { join, dirname, resolve, basename, relative } from 'path';
import { fileURLToPath } from 'url';
import { macOpenGuideViolations } from './lib/macos-open-guide.mjs';
import { macosBundleIconViolations, macosInfoLocalizationRows, macosInfoLocalizationViolations, macosInfoOverrideViolations } from './lib/macos-info-localizations.mjs';
import { appImageRuntimeViolations } from './postprocess-appimage.mjs';
import { inspectFormalArtifact, rejectWindowsReparsePoints, verifyFormalArtifactBytes } from './lib/formal-package-selection.mjs';
import { verifyCronetPayload } from './lib/cronet-payload.mjs';
import { nsisCoreSweepViolations, nativeSweepViolations } from './lib/nsis-core-sweep.mjs';
import { nsisHelperCleanupViolations } from './lib/nsis-helper-cleanup.mjs';
import { assetMatches, assetNames } from './release-assets.mjs';
import { verifySelectedCoreManifest } from './lib/core-identity.mjs';
import { readDesktopAppVersion, verifyDesktopAppVersion } from './lib/desktop-app-version.mjs';
import { loadReleaseContract, regularPath, releasePayloadMembers, verifyPackagedRelease } from './desktop-core/release-consumer.mjs';
import { linuxBundleResourceRoot, linuxDebBindingViolations } from './lib/linux-deb-layout.mjs';
import { generated } from './desktop-core/import-release.mjs';
import { desktopBundleCoreDirectory, desktopBundleReleaseRows, desktopBundleResources } from './lib/desktop-bundle-layout.mjs';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const APP_CRATE = join(ROOT, 'app');
const PRODUCT_FILE = 'product.json';
const WORKFLOWS_DIR = join(ROOT, '.github/workflows');
const WORKFLOW = join(WORKFLOWS_DIR, 'package.yml');

/**
 * label（CI matrix）→ 平台内核目录名（resources/ 下的目录 = core-manifest 的 key）。
 * confs 模式核对这份映射、发布合同和工作流矩阵。
 */
const LABEL_TO_CORE = {
  linux: 'linux',
  windows: 'win',
  'macos-arm64': 'mac-arm64',
  'macos-x64': 'mac-x64',
};

const errors = [];
const notes = [];
const fail = (msg) => errors.push(msg);
const note = (msg) => notes.push(msg);

/**
 * 输入侧读取失败（文件缺失 / 坏 JSON）。与「不变量被违反」区分开：
 * 前者是**门自己读不到前置**，后者是门读到了并判红。两者都 exit 1，但措辞必须不同 ——
 * 否则 CI 日志里只有一坨 `node:fs` / `JSON.parse` 裸栈，看不出「哪个不变量因此无从断言」。
 */
class InputError extends Error {}

/**
 * @param {string} path 要读的文件
 * @param {string} why  读它是为了断言什么 —— 读失败时这句话就是 CI 日志里唯一的线索
 */
function readJson(path, why) {
  let text;
  try {
    text = readFileSync(path, 'utf8');
  } catch (e) {
    throw new InputError(`读不到 ${path}（${e.code ?? e.message}）—— ${why}`);
  }
  try {
    return JSON.parse(text);
  } catch (e) {
    throw new InputError(`${path} 不是合法 JSON：${e.message} —— ${why}`);
  }
}

/**
 * resources 条目形如 `../resources/mac-x64/` → 取出 `mac-x64`；非平台条目返回 null。
 *
 * 文件条目（例如 `../resources/win/sing-box.exe`）也属于平台专用资源。
 */
function coreDirOf(entry, platforms) {
  const m = /^\.\.\/resources\/([^/]+)(?:\/|$)/.exec(String(entry).replace(/\\/g, '/'));
  if (!m) return null;
  return platforms.includes(m[1]) ? m[1] : null;
}

// ───────────────────── workflow matrix 解析（不变量 D 用）─────────────────────
/** 剥掉行尾 YAML 注释（引号内的 `#` 不算注释起点）。 */
function stripYamlComment(line) {
  let quote = null;
  for (let i = 0; i < line.length; i++) {
    const c = line[i];
    if (quote) {
      if (c === quote) quote = null;
    } else if (c === '"' || c === "'") {
      quote = c;
    } else if (c === '#' && (i === 0 || /\s/.test(line[i - 1]))) {
      return line.slice(0, i);
    }
  }
  return line;
}

/**
 * 在 `[from, to)` 行区间里，按**兄弟层缩进**找名为 `key` 的映射键，返回它的块范围。
 *
 * 「兄弟层」= 区间内第一条非空行的缩进。更深的行一律跳过 ⇒ 不会把
 * `steps: - with: include:` 之类深层同名键误当成本层的。缩进 ≤ `parentIndent`
 * 即离开父块，直接判无。
 *
 * @returns {{start:number, indent:number, end:number}|null} start=该键所在行；end=块结束行（不含）
 */
function findKeyBlock(lines, from, to, parentIndent, key) {
  let siblingIndent = null;
  for (let i = from; i < to; i++) {
    const raw = stripYamlComment(lines[i]);
    if (raw.trim() === '') continue;
    const indent = raw.length - raw.trimStart().length;
    if (indent <= parentIndent) return null; // 已离开父块
    if (siblingIndent === null) siblingIndent = indent;
    if (indent !== siblingIndent) continue; // 更深层，不是本层的键
    const m = /^([A-Za-z0-9_.-]+):\s*(.*)$/.exec(raw.trim());
    if (!m || m[1] !== key) continue;
    let end = to;
    for (let j = i + 1; j < to; j++) {
      const r2 = stripYamlComment(lines[j]);
      if (r2.trim() === '') continue;
      const ind2 = r2.length - r2.trimStart().length;
      if (ind2 <= siblingIndent) {
        end = j;
        break;
      }
    }
    return { start: i, indent: siblingIndent, end };
  }
  return null;
}

// Read the declared shell JSON only within jobs.setup.
function parseMatrixInclude(text) {
  const lines = text.split('\n');
  const jobs = findKeyBlock(lines, 0, lines.length, -1, 'jobs');
  if (!jobs) return null;
  // 锚在 `jobs.setup` 内，**不是**全文件搜 `all='` —— 同 Y2 变异那条纪律：全文件搜靠「本文件里
  // 只有一处这样的赋值」这个位置巧合成立，插一个诱饵 job 就能顶替整条不变量 D。
  const setup = findKeyBlock(lines, jobs.start + 1, jobs.end, jobs.indent, 'setup');
  if (!setup) return null;
  const block = lines.slice(setup.start, setup.end).join('\n');
  // 数据本体形如 `all='[ {...}, ... ]'`（shell 单引号串，JSON 内只有双引号，故非贪婪到第一个 `'` 即可）。
  const m = block.match(/^\s*all='(\[[\s\S]*?\])'\s*$/m);
  if (!m) return null;
  let legs;
  try {
    legs = JSON.parse(m[1]);
  } catch {
    return null; // JSON 写坏 ⇒ 判红，不静默跳过不变量 D
  }
  if (!Array.isArray(legs) || legs.length === 0) return null;
  if (!legs.every((l) => l && typeof l === 'object' && !Array.isArray(l))) return null;
  return legs;
}

// ───────────────────────── 模式 1：静态 conf 不变量 ─────────────────────────
/**
 * 递归找出 `abs` 下的「空内容」违规项，返回 `[仓库相对路径, 大小]`（目录为空时大小为 `null`）。
 *
 * 只看**内容**不看**名字**：不维护「哪些文件重要」的清单，任何 0 字节文件都算违规。
 * 只检查产品清单显式引用的路径。
 */
function nonEmptyViolations(abs) {
  const out = [];
  const walk = (path) => {
    const st = statSync(path);
    if (!st.isDirectory()) {
      if (st.size === 0) out.push([relative(ROOT, path), 0]);
      return;
    }
    const entries = readdirSync(path);
    if (entries.length === 0) {
      out.push([relative(ROOT, path), null]);
      return;
    }
    for (const name of entries) walk(join(path, name));
  };
  walk(abs);
  return out;
}

function readProductConfig() {
  const path = join(APP_CRATE, PRODUCT_FILE);
  try {
    rejectWindowsReparsePoints(path, 'Windows package configuration');
    const info = regularPath(path);
    if (info.nlink !== 1 || info.size > 512 * 1024 ** 2) {
      throw new InputError(`${PRODUCT_FILE}: 产品配置必须是大小受限的单链接文件`);
    }
    return readJson(path, '桌面包资源与产品身份需要产品配置');
  } catch (error) {
    throw new InputError(error.stderr?.toString().trim() || error.message);
  }
}

function checkConfs(releaseContract) {
  const errorsBefore = errors.length;
  const platforms = Object.keys(releaseContract.platforms);
  const expectedPlatforms = Object.values(LABEL_TO_CORE);
  if (platforms.length !== expectedPlatforms.length || !platforms.every((p) => expectedPlatforms.includes(p))) {
    fail(`发布合同平台与桌面打包映射不一致：${JSON.stringify(platforms)}`);
  }

  const config = readProductConfig();
  try { verifyDesktopAppVersion(readDesktopAppVersion(ROOT), config); }
  catch (error) { fail(`Desktop App identity: ${error.message}`); }
  try {
    const identifier = readFileSync(join(ROOT, 'packaging/desktop-product-identifier.txt'), 'utf8')
      .replace(/^[\t\n\f\r ]+|[\t\n\f\r ]+$/gu, '');
    if (!/^[a-zA-Z0-9-]+(?:\.[a-zA-Z0-9-]+)+$/u.test(identifier) || config?.identifier !== identifier) {
      throw Error('checked-in bundle identifier must match packaging/desktop-product-identifier.txt');
    }
  } catch (error) { fail(`Desktop App identity: ${error.message}`); }

  const common = config?.bundle?.resources;
  if (!Array.isArray(common)) {
    fail(`${PRODUCT_FILE}: bundle.resources 缺失或不是数组`);
    return;
  }
  for (const entry of ['core-manifest.json', '../resources/dashboard/', '../resources/data/']) {
    if (!common.includes(entry)) fail(`${PRODUCT_FILE}: 公共资源缺少 '${entry}'`);
  }
  if (common.some((entry) => typeof entry !== 'string' || !isBundleResourceEntry(entry)) ||
      new Set(common.map(resourceRelpath)).size !== common.length) {
    fail(`${PRODUCT_FILE}: bundle.resources 必须是显式且唯一的映射`);
    return;
  }
  for (const entry of common) {
    if (coreDirOf(entry, platforms) || entry.replace(/\/$/, '') === '../resources') {
      fail(`${PRODUCT_FILE}: 公共 bundle.resources 不得含平台内核 '${entry}'`);
    }
  }

  for (const check of [linuxDebBindingViolations, macosBundleIconViolations,
    macosInfoOverrideViolations, macosInfoLocalizationViolations]) {
    for (const violation of check(config)) fail(`${PRODUCT_FILE}: ${violation}`);
  }

  const legs = existsSync(WORKFLOW) ? parseMatrixInclude(readFileSync(WORKFLOW, 'utf8')) : null;
  if (legs === null) fail('.github/workflows/package.yml: 解析不到 jobs.setup 的平台矩阵');
  const seenLabels = new Set();
  for (const leg of legs ?? []) {
    if (!Object.hasOwn(LABEL_TO_CORE, leg.label) || seenLabels.has(leg.label)) {
      fail(`.github/workflows/package.yml: 未登记或重复的平台 label ${JSON.stringify(leg.label)}`);
      continue;
    }
    seenLabels.add(leg.label);
    const core = LABEL_TO_CORE[leg.label];
    if (leg.core_dir !== core) {
      fail(`.github/workflows/package.yml: matrix 腿 '${leg.label}' 的 core_dir 应为 '${core}'，实为 ${JSON.stringify(leg.core_dir)}`);
    }
  }
  for (const label of Object.keys(LABEL_TO_CORE)) {
    if (legs !== null && !seenLabels.has(label)) fail(`.github/workflows/package.yml: matrix 缺 label '${label}'`);
  }

  const sources = new Set(common);
  for (const core of expectedPlatforms) {
    const resources = desktopBundleResources(config, core);
    const coreEntry = `../resources/${core}/`;
    if (resources.length !== common.length + 1 || resources.at(-1) !== coreEntry ||
        common.some((entry, index) => resources[index] !== entry)) {
      fail(`${PRODUCT_FILE}: '${core}' 的资源清单应恰含公共资源和 '${coreEntry}'`);
      continue;
    }
    sources.add(coreEntry);
  }
  for (const entry of sources) {
    const abs = resolve(APP_CRATE, entry);
    if (!existsSync(abs)) {
      fail(`${PRODUCT_FILE}: 资源路径不存在 '${entry}' → ${abs}`);
      continue;
    }
    for (const [file, size] of nonEmptyViolations(abs)) {
      fail(`${PRODUCT_FILE}: 资源 '${entry}' 下${size === null ? '目录为空' : '存在 0 字节文件'}：${file}`);
    }
  }

  checkWindowsInstallMode(config);
  checkWindowsInstallerHooks(config);
  checkMacOpenGuide();
  checkLicenseArtifacts(common);
  if (errors.length === errorsBefore) {
    note(`产品资源：${expectedPlatforms.join(', ')} 各含 1 份内核与 ${common.length} 项公共资源`);
  }
}

function isBundleResourceEntry(entry) {
  if (entry === 'core-manifest.json') return true;
  return entry.startsWith('../') &&
    !/[*?[\]\\\x00-\x1f]/.test(entry) &&
    entry.slice(3).replace(/\/$/, '').split('/').every((part) => part && part !== '.' && part !== '..');
}

/** 三份分发许可文本，`../` 前缀是配置里的资源映射写法。 */
const LICENSE_BASENAMES = ['LICENSE', 'NOTICE', 'THIRD-PARTY-LICENSES.md'];
const LICENSE_CONF_ENTRIES = LICENSE_BASENAMES.map((name) => '../' + name);

/** Check the common license resources and the generated notice. */
function checkLicenseArtifacts(resources) {
  const errorsBefore = errors.length;
  for (const entry of LICENSE_CONF_ENTRIES) {
    const count = resources.filter((resource) => resource === entry).length;
    if (count !== 1) {
      fail('product.json: bundle.resources 里 ' + JSON.stringify(entry) + ' 应恰 1 条，实为 ' + count + ' 条');
    }
  }

  // ── ② 三份文本必须存在且非空（0 字节的 LICENSE 与没有 LICENSE 在法律上等价）。
  const texts = {};
  for (const name of LICENSE_BASENAMES) {
    const abs = join(ROOT, name);
    if (!existsSync(abs) || statSync(abs).size === 0) {
      fail(`${name}: 不存在或为 0 字节 —— 它被登记进 bundle.resources，进包的会是一份空文件`);
      continue;
    }
    texts[name] = readFileSync(abs, 'utf8');
  }
  if (!texts.NOTICE || !texts.LICENSE) return;

  // ── ③ NOTICE 的内核段落由 import-release.mjs 从发布合同生成；手改或换核未重生成即漂。
  if (texts.NOTICE !== generated(ROOT).NOTICE) {
    fail('NOTICE: 内核段落与发布合同不一致 —— 用 node scripts/desktop-core/import-release.mjs 重新生成');
  }

  // ── ④ 版权行单一真值：NOTICE 的版权行必须与 LICENSE 里那行逐字一致（同 checkMacOpenGuide 的口径）。
  //     两处各写一份就会漂，而 MIT 要求分发的正是「上面那条版权声明」。
  const copyright = texts.LICENSE.match(/^Copyright \(c\).+$/m);
  if (!copyright) {
    fail('LICENSE: 找不到 `Copyright (c) ...` 行 —— MIT 要求随副本分发的就是它');
  } else if (!texts.NOTICE.includes(copyright[0])) {
    fail(`NOTICE: 缺与 LICENSE 逐字一致的版权行 \`${copyright[0]}\` —— 两处各写一份必漂`);
  }

  // ── ⑤ mere-aggregation 只能作为**立场**出现，不能写成事实。
  //
  // GNU 官方 FAQ 明确「什么构成一个作品」是法律问题、最终由法院裁定；把未经检验的立场写成
  // 「不构成 GPL 传染」这种断言，是拿一句自我裁决当结论。这里钉的是两个稳定锚点（FAQ 出处 +
  // 中英各一处「未经检验」标记），不钉具体措辞 —— 措辞可改，「有出处 + 说明未经检验」不可少。
  const FAQ = 'https://www.gnu.org/licenses/gpl-faq.html#MereAggregation';
  if (!texts.NOTICE.includes(FAQ)) {
    fail(`NOTICE: mere-aggregation 立场缺出处，应引用 ${FAQ}`);
  }
  for (const [lang, marker] of [['中文', '未经检验'], ['英文', 'untested']]) {
    if (!texts.NOTICE.includes(marker)) {
      fail(
        `NOTICE: ${lang}段缺「${marker}」标记 —— mere-aggregation 是未经法院检验的立场，` +
          `写成结论就是把自我裁决当事实；且法律上起作用的句子必须中英双语（单语等于对另一半用户没写）`
      );
    }
  }

  if (errors.length === errorsBefore) {
    note('许可文本：产品配置各登记 1 份，NOTICE 与发布合同及 LICENSE 版权行一致');
  }
}

/** 取 installerHooks 里一个 NSIS hook 宏的本体；缺失/未闭合一律返回 null。 */
function nsisHookBody(source, name) {
  const lines = source.split('\n');
  const start = lines.findIndex((line) => new RegExp(`^!macro ${name}(?:\\s|$)`).test(line.trim()));
  if (start < 0) return null;
  const endOffset = lines.slice(start + 1).findIndex((line) => line.trim() === '!macroend');
  return endOffset < 0 ? null : lines.slice(start + 1, start + 1 + endOffset).join('\n');
}

const NSIS_LANGUAGES = ['English', 'SimpChinese', 'TradChinese', 'Russian', 'Farsi'];

/** 安装器五种语言齐全，且 Farsi 的 NSIS 自定义消息不缺键。 */
function checkWindowsNsisLocalization(base) {
  const nsis = base.bundle?.windows?.nsis;
  const missingLanguages = NSIS_LANGUAGES.filter((language) => !nsis?.languages?.includes(language));
  if (missingLanguages.length) {
    fail(`product.json: bundle.windows.nsis.languages 缺 ${JSON.stringify(missingLanguages)}`);
  }
  const farsiFile = nsis?.customLanguageFiles?.Farsi;
  if (!farsiFile || !existsSync(resolve(APP_CRATE, farsiFile))) {
    fail(`Farsi NSIS 自定义消息文件不存在：${JSON.stringify(farsiFile)}`);
    return;
  }
  const keys = new Set(
    [...readFileSync(resolve(APP_CRATE, farsiFile), 'utf8').matchAll(/^LangString\s+(\w+)\s+\$\{LANG_FARSI\}\s+"/gm)]
      .map((match) => match[1])
  );
  const messages = 'packaging/windows/installer-messages.nsh';
  const requiredKeys = existsSync(join(ROOT, messages))
    ? [...readFileSync(join(ROOT, messages), 'utf8').matchAll(/^[ \t]*LangString\s+(\w+)\s+\$\{lang\}\s+"/gm)]
        .map((match) => match[1])
    : [];
  if (!requiredKeys.length) {
    fail(`${messages}: 未找到原生 NSIS 消息键`);
    return;
  }
  const missing = requiredKeys.filter((key) => !keys.has(key));
  if (missing.length) fail(`${farsiFile}: 缺 NSIS 消息键 ${JSON.stringify(missing)}`);
}

function checkWindowsInstallMode(config) {
  if (config.bundle?.windows?.nsis?.installMode === undefined) {
    fail('product.json: bundle.windows.nsis.installMode 缺失');
  }
}

/** Windows NSIS 四条自定义钩子的静态契约（安装/卸载前结束本目录内核；安装前清 legacy；安装后归一形态；卸载后清 helper）。 */
function checkWindowsInstallerHooks(base) {
  const errorsBefore = errors.length;
  // This exact historical scaffold is retired, not an installer template.
  // Do not broaden the guard to current hooks, active templates or neighboring paths.
  const retired = 'src-tauri/nsis-installer.nsi';
  if (lstatSync(join(ROOT, retired), { throwIfNoEntry: false }) !== undefined) {
    fail(`Retired Windows installer scaffold must not exist: ${retired}`);
  }
  checkWindowsNsisLocalization(base);
  const canonical = 'packaging/nsis-hooks.nsh';
  const expected = '../' + canonical;
  const configured = base.bundle?.windows?.nsis?.installerHooks;
  if (configured !== expected) {
    fail(
      `product.json: bundle.windows.nsis.installerHooks 应为 '${expected}'，实为 ${JSON.stringify(configured)}`
    );
    return;
  }
  const hookPath = resolve(ROOT, canonical);
  if (!existsSync(hookPath)) {
    fail(`Windows NSIS installerHooks 文件不存在：${hookPath}`);
    return;
  }
  const source = readFileSync(hookPath, 'utf8');
  if (/LANG_PERSIAN/.test(source)) {
    fail('nsis-hooks.nsh: 不得使用 LANG_PERSIAN；Farsi 的 LCID/token 必须保持为 1065/LANG_FARSI');
  }
  const selectorHeader = '!macro PolarisSelectLang OUT EN ZHCN ZHTW RU FA';
  const selector = nsisHookBody(source, 'PolarisSelectLang');
  if (!source.split('\n').some((line) => line.trim() === selectorHeader) || selector === null) {
    fail(`nsis-hooks.nsh: 缺五语选择宏 ${selectorHeader}`);
  } else {
    const requiredBranches = [
      ['2052', 'ZHCN'],
      ['1028', 'ZHTW'],
      ['1049', 'RU'],
      ['1065', 'FA'],
    ];
    if (!selector.includes('StrCpy ${OUT} "${EN}"')) {
      fail('nsis-hooks.nsh: PolarisSelectLang 必须以 English 作为未命中系统语言的回退');
    }
    for (const [lcid, argument] of requiredBranches) {
      if (!selector.includes(`$LANGUAGE == ${lcid}`) || !selector.includes(`StrCpy ${'${OUT}'} "${'${'}${argument}}"`)) {
        fail(`nsis-hooks.nsh: PolarisSelectLang 缺 LCID ${lcid} → ${argument} 分支`);
      }
    }
  }
  const pre = nsisHookBody(source, 'NSIS_HOOK_PREINSTALL');
  if (pre === null) {
    fail('nsis-hooks.nsh: 缺 NSIS_HOOK_PREINSTALL（升级不会清旧版裸 resources）');
  } else {
    const cleanup = 'RMDir /r "$INSTDIR\\resources"';
    const hasCleanup = pre.split('\n').some((line) => line.trim() === cleanup);
    if (!hasCleanup) {
      fail(`nsis-hooks.nsh: PREINSTALL 必须含逐字清理命令 ${cleanup}`);
    }
    if (/RMDir\s+\/r\s+"\$INSTDIR\\_up_/i.test(pre)) {
      fail('nsis-hooks.nsh: PREINSTALL 不得删除当前权威 `_up_` 资源目录');
    }
    const portableCleanup = 'Delete "$INSTDIR\\portable.marker"';
    const deletesPortableEarly = pre
      .split('\n')
      .some((line) => line.trim() === portableCleanup);
    if (deletesPortableEarly) {
      fail('nsis-hooks.nsh: PREINSTALL 不得提前删除 portable.marker（安装失败时会破坏旧便携副本形态）');
    }
  }
  const postInstall = nsisHookBody(source, 'NSIS_HOOK_POSTINSTALL');
  if (postInstall === null) {
    fail('nsis-hooks.nsh: 缺 NSIS_HOOK_POSTINSTALL（覆盖便携目录后会把安装版继续误判为 portable）');
  } else {
    const cleanup = 'Delete "$INSTDIR\\portable.marker"';
    const hasCleanup = postInstall.split('\n').some((line) => line.trim() === cleanup);
    if (!hasCleanup) {
      fail(`nsis-hooks.nsh: POSTINSTALL 必须含逐字清理命令 ${cleanup}`);
    }
  }
  if (nsisHookBody(source, 'NSIS_HOOK_POSTUNINSTALL') === null) {
    fail('nsis-hooks.nsh: 缺既有 NSIS_HOOK_POSTUNINSTALL（真卸载会遗留外置 helper）');
  }
  checkWindowsHookPrivilegeBoundary(source);
  // 内核从安装目录运行 ⇒ 安装/卸载动文件前必须先结束映像在本目录内的内核，且判据是路径不是进程名。
  // 判据本体与它的反向对照在 `lib/nsis-core-sweep.mjs` / `nsis-core-sweep.test.mjs`。
  for (const violation of nsisCoreSweepViolations(source)) {
    fail(`nsis-hooks.nsh 内核清扫门：${violation}`);
  }
  for (const violation of nativeSweepViolations(readFileSync(join(ROOT, 'crates/windows-cleaner/src/windows/sweep.rs'), 'utf8'))) {
    fail(`Windows native sweep source gate: ${violation}`);
  }
  // Fixed native POSTUNINSTALL remains a separate narrow UAC cleanup operation.
  // 判据本体与它的反向对照在 `lib/nsis-helper-cleanup.mjs` / `nsis-helper-cleanup.test.mjs`。
  for (const violation of nsisHelperCleanupViolations(source)) {
    fail(`nsis-hooks.nsh 提权清理门：${violation}`);
  }
  if (errors.length === errorsBefore) {
    note('Windows NSIS：English/简中/繁中/Russian/Farsi，系统预选+语言选择器；安装/卸载前先让主程序退出、再按映像路径结束本安装目录内的内核；安装前清 legacy resources；安装后清 portable marker；真卸载后清外置 helper');
  }
}

/**
 * NSIS 钩子的**提权边界**门 —— 这个文件里有提权跑的代码，于是「它删什么、它跑什么」
 * 不是打包细节，而是提权信任边界的一部分。
 *
 * # 守的是什么（根因）
 *
 * 眼下（`installMode: currentUser`）卸载腿自己就会把一段 PowerShell 提权到管理员再去删
 * `C:\ProgramData\Polaris`；若将来改 `perMachine`，模板会给**整个**安装器与卸载器发
 * `RequestExecutionLevel admin`，射程扩到全文件。两种形态下同一条纪律都成立：**提权进程不得
 * 对用户可写的东西做递归删除或执行**。
 *
 * 最容易撞上这条纪律的是「清理存量 per-user 安装」那件事：要清的四样（HKCU 卸载键、HKCU Run
 * 自启值、per-user 快捷方式、`%LOCALAPPDATA%\Polaris` 目录树）**全部在用户可写域**里，于是在本
 * 文件里实现它，每一条都是「受信提权动作消费不受信输入」—— 与面 K 一开始要堵的那条链（提权脚本
 * 拷一份用户可写的 helper.exe 注册成 SYSTEM 服务）同一个根因。完整推导与实证出处写在
 * `nsis-hooks.nsh` 顶部那一节；本门是那一节的牙齿 —— 写在注释里的「别在这儿做」对下一个改这个
 * 文件的人没有任何强制力。
 *
 * # 三条判据（都落在**剥掉注释后的代码面**上）
 *
 * 1. 递归删除**恰好一处**，且逐字是 `RMDir /r "$INSTDIR\resources"`。任何第二处递归删除都要红：
 *    NSIS 的 `RMDir /r` 跟随 junction（实证 NSIS `Source/exehead/util.c` 的 `myDelete()`：命中
 *    `FILE_ATTRIBUTE_DIRECTORY` 就递归，全函数无 `FILE_ATTRIBUTE_REPARSE_POINT` 检查），提权进程里
 *    对用户可写树做递归删除 = 任意文件删除原语。
 * 2. 代码面不得出现 `$LOCALAPPDATA`。NSIS 把该常量在 **all 上下文**下映射到
 *    `CSIDL_COMMON_APPDATA`（实证 NSIS `Source/build.cpp` 的 `m_ShellConstants.add`）⇒ 在 all 上下文里
 *    写 `$LOCALAPPDATA\Polaris` 得到的是 `C:\ProgramData\Polaris`，正是 helper 的受保护目录。
 *    currentUser 当前不切到 all；仍禁止在此钩子消费该用户路径常量，以免未来改安装上下文时
 *    按 per-user 直觉写的常量被解析为 helper 受保护目录。
 * 3. 代码面不得出现 `UninstallString`。读它只有一个用途 —— 去跑旧版自带的卸载器；而那个 exe 躺在
 *    用户可写目录里 ⇒ 以管理员身份执行一个攻击者可替换的二进制。
 *
 * # 为什么必须先剥注释（这条门自己的坑）
 *
 * 上面三个形态在 `nsis-hooks.nsh` 的**分析注释里逐字出现**（那一节就是在讲它们）。直接对原文 grep
 * 的门会被自己的文档钉成恒红 —— 然后被人改成「只查某几行」或干脆删掉。所以取材面是代码面；
 * 而「剥注释」这一步本身需要正向对照：若剥离逻辑失效（什么都没剥），注释里的这些形态会被算进来
 * ⇒ 判据 1 的计数立刻超标而变红。下面的 ① 把这个对照写成显式断言，不靠「碰巧注释里有」。
 */
function checkWindowsHookPrivilegeBoundary(source) {
  const errorsBefore = errors.length;
  const isComment = (line) => /^\s*[;#]/.test(line);
  const rawLines = source.split('\n');
  const commentLines = rawLines.filter(isComment);
  const codeLines = rawLines.filter((line) => !isComment(line));
  const face = codeLines.join('\n');
  const FORBIDDEN_FORMS = ['RMDir /r', '$LOCALAPPDATA', 'UninstallString'];

  // ① 切点自检：剥注释既要真剥掉、又不能把代码剥没，且这一步要有正向对照。
  if (commentLines.length === 0) {
    fail('nsis-hooks.nsh 提权边界门：整份文件一行注释都没剥到 —— 剥离逻辑失效，本门取材面等于原文');
  }
  if (codeLines.some(isComment)) {
    fail('nsis-hooks.nsh 提权边界门：代码面里仍残留整行注释 —— 剥离逻辑与判据不一致');
  }
  for (const anchor of [
    '!macro NSIS_HOOK_PREINSTALL',
    '!macro NSIS_HOOK_POSTINSTALL',
    '!macro NSIS_HOOK_POSTUNINSTALL',
    'InitPluginsDir',
  ]) {
    if (!face.includes(anchor)) {
      fail(`nsis-hooks.nsh 提权边界门：代码面缺锚点 ${JSON.stringify(anchor)} —— 剥注释把代码也剥掉了，本门恒绿`);
    }
  }
  const commentFace = commentLines.join('\n');
  const provingForms = FORBIDDEN_FORMS.filter((form) => commentFace.includes(form));
  if (provingForms.length === 0) {
    fail(
      `nsis-hooks.nsh 提权边界门：注释面里一处被禁形态都没有（找的是 ${JSON.stringify(FORBIDDEN_FORMS)}）—— ` +
        `「剥注释」这一步没有任何输入检验过它，剥离逻辑坏掉时本门会静默恒绿。` +
        `顶部「迁移腿为什么不能住在本文件里」一节逐字写着这些形态，它被删了才会走到这里。`
    );
  }

  // ② 递归删除：恰好一处，且逐字是既有的那一条。
  const ALLOWED_RECURSIVE_DELETE = 'RMDir /r "$INSTDIR\\resources"';
  const recursiveDeletes = codeLines.map((line) => line.trim()).filter((line) => /RMDir\s+\/r/i.test(line));
  const unexpectedDeletes = recursiveDeletes.filter((line) => line !== ALLOWED_RECURSIVE_DELETE);
  if (recursiveDeletes.length !== 1 || unexpectedDeletes.length > 0) {
    fail(
      `nsis-hooks.nsh 提权边界门：代码面只允许一处递归删除且逐字为 ${JSON.stringify(ALLOWED_RECURSIVE_DELETE)}，` +
        `实为 ${recursiveDeletes.length} 处${unexpectedDeletes.length ? `，越界的是 ${JSON.stringify(unexpectedDeletes)}` : ''}。` +
        `本文件跑在提权进程里，而 NSIS 的 RMDir /r 跟随 junction（myDelete 无 reparse point 检查）⇒ ` +
        `对任何用户可写树做递归删除都等于把任意文件删除原语交给同账户的普通权限进程。`
    );
  }

  // ③ per-user 路径常量：all 上下文下 $LOCALAPPDATA 就是 ProgramData。
  if (face.includes('$LOCALAPPDATA')) {
    fail(
      `nsis-hooks.nsh 提权边界门：代码面出现 $LOCALAPPDATA。若安装上下文切到 all，` +
        `NSIS 把它映射到 CSIDL_COMMON_APPDATA ⇒ 取到的是 C:\\ProgramData（helper 的受保护目录），` +
        `不是用户的 %LOCALAPPDATA%。确需 per-user 路径的话要显式切上下文并在此登记理由。`
    );
  }

  // ④ 旧卸载器：读 UninstallString 只有一个用途，而那个 exe 在用户可写目录里。
  if (face.includes('UninstallString')) {
    fail(
      `nsis-hooks.nsh 提权边界门：代码面出现 UninstallString —— 读它只为去跑存量 per-user 安装自带的` +
        `卸载器，而那个 exe 躺在用户可写目录里 ⇒ 受信安装器以管理员身份执行攻击者可替换的二进制。` +
        `存量迁移的正确执行者是以该用户身份运行的 app 本体，不是本文件。`
    );
  }

  if (errors.length === errorsBefore) {
    note(
      `Windows NSIS 提权边界：代码面 ${codeLines.length} 行（剥 ${commentLines.length} 行注释，` +
        `注释面持有 ${JSON.stringify(provingForms)} 作剥离正向对照），递归删除仅 ${JSON.stringify(ALLOWED_RECURSIVE_DELETE)}，` +
        `无 $LOCALAPPDATA / UninstallString`
    );
  }
}

/** macOS 首次打开引导（#318）与 README 不得教用户绕过系统安全；macOS 腿的内核目录须与登记一致。 */
function checkMacOpenGuide() {
  const errorsBefore = errors.length;
  const guide = 'packaging/macos-dmg-open-guide.txt';
  if (!existsSync(join(ROOT, guide))) {
    fail(`${guide} 不存在 —— dmg 内附引导那一步会直接失败`);
    return;
  }
  const texts = Object.fromEntries(
    [guide, 'README.md', 'README.en.md', 'README.zh-TW.md', 'README.ru.md', 'README.fa.md']
      .map((name) => [name, readFileSync(join(ROOT, name), 'utf8')])
  );
  for (const reason of macOpenGuideViolations(texts)) fail(reason);
  // 有违反就不打这句「成立」：否则失败输出里会并存一句字面为假的 ok。
  if (errors.length === errorsBefore) {
    note('macOS dmg：首次打开引导与 README 不含绕过系统安全的命令');
  }
}

// ───────────────────────── 模式 2：构建产物载荷 ─────────────────────────

/**
 * 随包二进制家族：**每一个都必须逐个验**，不是「验内核就代表验了包」。
 *
 * 2026-08-10 实证：本门此前只扫 `sing-box`，于是三平台全部出货过**不含 `polaris-helper` 的安装包**，
 * 且四条腿全绿 —— package.yml 里从来没有构建/铺放 helper 的步骤，而门对它结构性失明，
 * 两个洞互相遮掩。取证方式是把 macos-arm64 的 dmg 拉下来解 UDIF 后在 HFS+ 目录里搜文件名：
 * `sing-box` 命中 2、`Polaris` 6、`Info.plist` 2，`polaris-helper` **0**（同一探针对存在的名字有命中 ⇒
 * 这个 0 是真缺失，不是探针坏）。后果不是少个可选件：`resolve_helper_binary` → Err ⇒ helper 装不上
 * ⇒ macOS/Windows 的 TUN 与特权网络操作整条不可用，而 app 照常启动、构建期与打包期零报错。
 *
 * 判据写成表而不是把 helper 硬编在内核那段里：再加第三个随包二进制时，漏掉它的默认后果是
 * 「表里没有 ⇒ 没人验」，与本次同型。故表本身也被 `payload_family_table_covers_all_bundled_bins`
 * 之外的东西约束不了 —— 这一条只能靠人，写在这里提醒下一个加二进制的人回来补一行。
 */
const PAYLOAD_FAMILIES = [
  {
    what: 'sing-box',
    names: new Set(['sing-box', 'sing-box.exe']),
    consequence: '用户机器上 resolve_core_binary → Err 才暴露的静默坏包',
  },
  {
    what: 'polaris-helper',
    names: new Set(['polaris-helper', 'polaris-helper.exe']),
    consequence:
      '用户机器上 resolve_helper_binary → Err ⇒ 特权 helper 装不上（TUN / 路由 / DNS 接管整条不可用），' +
      'app 仍能启动，故不装 TUN 试一次发现不了',
  },
  {
    what: 'polaris-helper-setup',
    names: new Set(['polaris-helper-setup.exe']),
    requiredLabels: new Set(['windows']),
    consequence: 'Native helper removal / embedded NSIS fallback unavailable',
  },
  {
    what: 'Cronet sidecar',
    names: new Set(['libcronet.so', 'libcronet.dll']),
    requiredLabels: new Set(['linux', 'windows']),
    consequence:
      'Naive/H3 初始化时报 library not found；macOS 的 Cronet 已静态集成，故不要求动态库',
  },
];

// ── ELF Build ID（PKG-1）：仅作 appimage 腿「体积失配」时的豁免证据——linuxdeploy 对动态
// ELF 合法改写 rpath，体积必变；GNU Build ID（`.note.gnu.build-id`）是编译期烙进只读段的
// 构建指纹，patchelf 不动它。**不是普适判据**：Go 剥离产物（sing-box）整个 ELF 无 note 段，
// 返回 null 属合法形态（体积一致时根本不会走到这里）。用 `readelf -n` 而非手写 ELF 解析：
// runner 与本机都有 binutils，且自写解析器就是下一个会被注释/字符串喂饱的扫描器。
function elfBuildId(file) {
  try {
    const out = execFileSync('readelf', ['-n', file], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    const m = out.match(/Build ID:\s*([0-9a-f]+)/i);
    return m ? m[1].toLowerCase() : null;
  } catch {
    return null;
  }
}

/** 是否 ELF（魔数 \x7fELF）—— 非 ELF（.exe 等）不走 Build ID 分支。 */
function isElf(file) {
  try {
    const fd = openSync(file, 'r');
    const buf = Buffer.alloc(4);
    readSync(fd, buf, 0, 4, 0);
    closeSync(fd);
    return buf[0] === 0x7f && buf[1] === 0x45 && buf[2] === 0x4c && buf[3] === 0x46;
  } catch {
    return false;
  }
}

// `names` 无默认值且排在 `out` 之前：漏传会当场 TypeError，而不是静默扫出空集合
// —— 空集合会一路走成「找不到 ⇒ 判红」，方向虽朝红，但红的理由是假的，排查要多绕一圈。
function walk(dir, names, out = [], depth = 0) {
  // 深度上限防意外深树 + 防 symlink 环路。留足余量：deb 的 staging 路径已到 10 层。
  //
  // 🔴 **symlink 必须跟进**（2026-08-05，首次 mac CI 实证驱动）：此前用 `Dirent.isDirectory()`，
  // 它对 symlink 恒为 false ⇒ 指向目录的软链整棵子树被跳过。macOS bundler 铺 `.app` 时
  // 资源很可能是软链（Linux 的 deb/AppImage 不是，所以 linux 腿一直是绿的，掩盖了这一点）。
  // 用 `statSync`（跟随软链）判类型；环路由 depth 上限兜住 —— 20 层内绕不回来就是真的深树。
  if (depth > 20) return out;
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return out;
  }
  for (const e of entries) {
    const full = join(dir, e.name);
    let st;
    try {
      st = statSync(full); // 跟随 symlink；断链会抛 → 跳过
    } catch {
      continue;
    }
    if (st.isDirectory()) walk(full, names, out, depth + 1);
    else if (st.isFile() && names.has(e.name)) out.push(full);
  }
  return out;
}

/**
 * 扫不到内核时的**布局取证**：列出该 scope 下的实际路径样本（标注类型），供一次跑就拿到真相。
 *
 * 没有它的话，失败消息只说「找到的 sing-box 文件：[]」—— 分不清是「bundler 没铺」「铺在别处」
 * 还是「扫描器进不去」。而 mac 腿每验证一次是 10x 计费的一整轮，猜错一次就是几百计费分钟。
 */
function layoutSample(dir, limit = 40) {
  const rows = [];
  const rec = (d, depth) => {
    if (depth > 6 || rows.length >= limit) return;
    let entries;
    try {
      entries = readdirSync(d, { withFileTypes: true });
    } catch {
      return;
    }
    for (const e of entries) {
      if (rows.length >= limit) return;
      const full = join(d, e.name);
      const link = e.isSymbolicLink() ? ' →(symlink)' : '';
      let kind = '?';
      try {
        const st = statSync(full);
        kind = st.isDirectory() ? 'dir ' : `file ${st.size}B`;
      } catch {
        kind = 'broken-link';
      }
      rows.push(`    ${kind}${link}  ${relative(dir, full)}`);
      if (kind === 'dir ') rec(full, depth + 1);
    }
  };
  rec(dir, 0);
  return rows.length > 0 ? rows.join('\n') : '    （空目录）';
}

/**
 * Linux leaves a deb data tree and an AppDir. macOS leaves the .app used to
 * build the DMG. Windows inventory scans the separate NSIS staging tree.
 */
const BUNDLE_TREES = {
  linux: ['deb', 'appimage'],
  'macos-arm64': ['macos'],
  'macos-x64': ['macos'],
  windows: [],
};

function checkPayload(label, root) {
  // 本模式自己的错误计数起点：末尾两句 note 只能在**本模式**没报错时打。
  // 此前无条件打印 ⇒ 变异 D/E（某个 bundle target 缺失）的输出里
  // `ok: payload：…（deb 比字节，appimage 比 ELF Build ID…）`
  // 与紧随的 `FAILED` 并存 —— exit code 仍 1，门没坏，但 CI 日志里出现一句**字面为假**的断言。
  const errorsBefore = errors.length;
  const expected = LABEL_TO_CORE[label];
  if (!expected) {
    fail(`未知 label '${label}'，合法值：${Object.keys(LABEL_TO_CORE).join(', ')}`);
    return;
  }
  const trees = BUNDLE_TREES[label];
  if (!trees) {
    fail(`label '${label}' 未登记 BUNDLE_TREES —— 新增平台必须同时声明它的 bundle 产物目录`);
    return;
  }
  const rootDir = resolve(ROOT, root);
  if (!existsSync(rootDir)) {
    fail(
      `产物根不存在：${rootDir} —— payload 模式必须在构建之后跑。\n` +
        `  仓库根是 cargo workspace 根，产物不在 app/target/；` +
        `且本模式的 --root 要指向 **bundle 根**（target/release/bundle，传了 --target 时 target/<triple>/release/bundle）。`
    );
    return;
  }
  if (!statSync(rootDir).isDirectory()) {
    fail(`产物根不是目录：${rootDir}`);
    return;
  }

  // Native packagers preserve `../resources/x` as `_up_/resources/x`.
  // 但**不把 `_up_` 写死进判据**：各平台 bundler 的中间 staging 目录布局未逐一实证过，写死会在
  // 布局不同的平台上假红。判据放宽为「路径里出现 `/resources/<manifest 里的平台名>/` 的 sing-box」——
  // 源码树的 resources/ 不在 bundle/ 下，不会被误判。日志里回打实际布局，布局变了肉眼可见。
  const platforms = Object.keys(loadReleaseContract(ROOT,
    readJson(join(APP_CRATE, 'core-manifest.json'), '平台目录集合无真值来源 ⇒ payload 模式无从判定产物里的内核属于哪个平台')).platforms);
  const srcDir = join(ROOT, 'resources', expected);
  if (!existsSync(srcDir)) {
    // 前置缺失一律判红。此前体积断言被 `existsSync(src)` 包着 ⇒ 源不在就静默跳过，
    // 变异 P5（产物是 2 字节残包 + 源缺失）exit 0 —— 门自身前置缺失时静默跳步 = 没门。
    fail(`源内核目录不存在：${srcDir} —— 体积断言无从比对（前置缺失判红，不跳过）`);
  }

  // 断言口径：**每个 bundle target 各自命中**。少一个形态（deb 在、AppImage 掉了）也要红。
  const scopes =
    trees.length > 0
      ? trees.map((t) => ({ name: `bundle/${t}`, dir: join(rootDir, t), artifact: true }))
      : [{ name: root, dir: rootDir, artifact: false }];
  const payloadFamilies = PAYLOAD_FAMILIES.filter(
    (family) => !family.requiredLabels || family.requiredLabels.has(label)
  );

  for (const scope of scopes) {
    if (!existsSync(scope.dir)) {
      fail(
        `产物目录不存在：${scope.dir}\n` +
          `  期望它是 ${scope.name}（bundler 为 ${label} 铺出的产物树）。\n` +
          `  常见原因：① bundler 没产出该形态；② --root 指的不是 bundle 根` +
          `（应为 target/release/bundle 或 target/<triple>/release/bundle，不是 target/release）。`
      );
      continue;
    }

    rejectLocalExecutables(walk2(scope.dir, [], 0, 24));
    for (const family of payloadFamilies) {
      const all = walk(scope.dir, family.names);
      const seen = new Map();
      for (const p of all) {
        // 取**最后**一处 `<...>/resources/<平台>/`：路径里可能先出现 resources/dashboard/ 之类的
        // 非平台段，用首个匹配会误判成「不是平台核」而漏掉。
        const segs = p.replace(/\\/g, '/').split('/');
        let core = null;
        for (let i = 0; i < segs.length - 1; i++) {
          if (segs[i] === 'resources' && platforms.includes(segs[i + 1])) core = segs[i + 1];
        }
        if (!core) continue;
        if (!seen.has(core)) seen.set(core, []);
        seen.get(core).push(p);
      }

      const hits = [...seen.values()].flat();
      if (hits.length === 0) {
        fail(
          `${scope.name} 里找不到任何 \`resources/<平台>/${family.what}*\` —— ` +
            `${scope.artifact ? `该产物装出来没有 ${family.what}` : `本平台 staging 里没有 ${family.what}`}` +
            `（${family.consequence}）。\n` +
            `  已扫描：${scope.dir}\n` +
            `  期望平台目录：${expected}（合法平台：${platforms.join(', ')}）\n` +
            `  该目录下找到的 ${family.what} 文件：${JSON.stringify(all.slice(0, 20))}\n` +
            `  实际布局样本（前 40 条，标注类型与软链）：\n${layoutSample(scope.dir)}`
        );
        continue;
      }

      const dirs = [...seen.keys()].sort();
      if (dirs.length !== 1 || dirs[0] !== expected) {
        fail(
          `${scope.name} 的 ${family.what} 平台应恰为 ['${expected}']，实为 ${JSON.stringify(dirs)} —— ` +
            `混进了别平台产物（§10.2 死重回潮）或缺本平台那份`
        );
      }

      // 完整性断言不用魔数：与源 resources/<平台>/ 里那份**先比体积**。源缺失 = 判红，不跳过。
      // ⚠️ 体积不等 ≠ 坏包（PKG-1，复审 F1 修正为 B 案）：appimage 腿的**动态链接 ELF** 会被
      // linuxdeploy 合法改写 rpath（本机 1-alpha-20251107-1 实测：helper 1222440B → 1230912B，
      // sha 变，**GNU Build ID 前后同值**）。故体积失配时，appimage 侧用 Build ID 作「合法改写」
      // 的豁免证据（同 ⇒ 绿）；任一侧读不出 Build ID 或不同 ⇒ 红。**不把 Build ID 当普适判据**：
      // Linux sing-box 与 Cronet 是随包原字节种子（postprocess 恢复已核源），
      // 必须独立比 SHA/权限，不能用相同体积或 Build ID 豁免替代内容身份。
      // deb、Windows staging 和 macOS 直接复制文件，仍核对大小。
      for (const p of seen.get(expected) ?? []) {
        if (family.what === 'sing-box') {
          try { verifyPackagedRelease(ROOT, readJson(join(APP_CRATE, 'core-manifest.json')), expected, p); }
          catch (error) { fail(`${scope.name}: release artifact/receipt mismatch: ${error.message}`); }
        }
        if (family.what === 'polaris-helper') {
          try { verifySelectedCoreManifest(dirname(p), srcDir, expected); }
          catch (error) { fail(`${scope.name}: compiled installation payload differs: ${error.message}`); }
        }
        const src = join(srcDir, basename(p));
        if (!existsSync(src)) {
          fail(`${scope.name}: 产物里有 ${p}，但源 ${src} 不存在 —— 完整性无从比对（前置缺失判红，不跳过）`);
          continue;
        }
        if (family.what === 'Cronet sidecar') {
          try {
            const name = expected === 'linux' ? 'libcronet.so' : 'libcronet.dll';
            if (basename(p) !== name) throw new Error(`wrong Cronet filename for ${expected}: ${basename(p)}`);
            verifyCronetPayload(src, p, expected, loadReleaseContract(ROOT, readJson(join(APP_CRATE, 'core-manifest.json'))));
          } catch (error) {
            fail(`${scope.name}: Cronet source/final content or static ABI mismatch: ${error.message}`);
          }
          continue; // no size / GNU Build ID exemption for Cronet
        }
        if (label === 'linux' && ['sing-box', 'polaris-helper'].includes(family.what)) {
          if (!lstatSync(p).isFile() || !lstatSync(src).isFile()
              || createHash('sha256').update(readFileSync(p)).digest('hex') !== createHash('sha256').update(readFileSync(src)).digest('hex')
              || (lstatSync(p).mode & 0o7777) !== (lstatSync(src).mode & 0o7777)) {
            fail(`${scope.name}: Linux 随包原核 SHA-256/权限与源不符：${p}`);
          }
          continue;
        }
        const got = statSync(p).size;
        const want = statSync(src).size;
        if (got === want) continue;
        if (scope.name === 'bundle/appimage' && isElf(p) && isElf(src)) {
          const gid = elfBuildId(p);
          const wid = elfBuildId(src);
          if (gid !== null && wid !== null && gid === wid) continue; // 合法 rpath 改写的豁免
          fail(
            `${scope.name}: 产物 ${family.what} 体积不符（${p} = ${got}B，源 ${src} = ${want}B）且` +
              ` Build ID 无法证明其为 linuxdeploy 的合法 rpath 改写（产物 ${gid ?? '无 note 段/读取失败'}，` +
              `源 ${wid ?? '无 note 段/读取失败'}）—— 装进去的可能不是同一次构建的产物`
          );
        } else {
          fail(`${scope.name}: 产物 ${family.what} 体积不符：${p} = ${got}B，源 ${src} = ${want}B`);
        }
      }

      for (const p of hits) console.log(`     ${p.replace(ROOT + '/', '')}`);
    }
  }

  if (label === 'linux') checkLinuxAppImageRuntime(rootDir);

  if (errors.length !== errorsBefore) return; // 有违反就不打「成立」的 note

  if (trees.length > 0) {
    note(
      `payload：${label} → 产物验证，${scopes.map((s) => s.name).join(' + ')} 各自命中 ${expected} 的 ` +
        `${payloadFamilies.map((f) => f.what).join(' + ')}（${label === 'linux' ? 'Linux 原核及 Cronet 固定 SHA/权限、Cronet 静态 ABI 一致；其余体积一致或 appimage ELF Build ID 豁免' : label === 'windows' ? 'Cronet 固定 SHA/权限及静态 ABI 一致；其余体积一致' : '体积与源一致'}）`
    );
  } else {
    // 如实标注，不冒充产物验证：NSIS 把资源从**源路径**直接编进 .exe，bundle 侧没有可扫的副本，
    // 故这条腿只能证明「cargo 侧 staging 恰好只有本平台那几份且体积对」，证明不了安装器内容。
    note(
      `payload：${label} → **staging 检查**（不是产物验证）：扫的是 cargo build 铺的 ${root}/_up_/resources/，` +
        `恰含 ${expected} 的 ${payloadFamilies.map((f) => f.what).join(' + ')} 且 Cronet 固定 SHA/权限及静态 ABI 一致、其余体积与源一致。` +
        `NSIS 从源路径直接编译资源进 .exe，bundle 侧无副本可扫 ⇒ ` +
        `「安装器内容是否含这些二进制」在本仓无自动门，由 Windows 真机安装验证覆盖。`
    );
  }
}

/**
 * Linux AppImage 运行时契约：不仅「包里有 payload」，还要保证新宿主图形栈可启动，且 payload 位于
 * `usr/bin/polaris` 的共享解析函数实际会尝试的 FHS 资源路径。
 */
function checkLinuxAppImageRuntime(rootDir) {
  const appimageDir = join(rootDir, 'appimage');
  if (!existsSync(appimageDir)) return;
  const appDirs = readdirSync(appimageDir, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && entry.name.endsWith('.AppDir'))
    .map((entry) => join(appimageDir, entry.name));
  if (appDirs.length !== 1) {
    fail(`bundle/appimage 中应恰有 1 个 .AppDir，实为 ${appDirs.length} 个：${JSON.stringify(appDirs)}`);
    return;
  }
  for (const violation of appImageRuntimeViolations(appDirs[0])) {
    fail(`bundle/appimage host graphics 契约：${violation}`);
  }

  const base = readProductConfig();
  let resourceRoot;
  try { resourceRoot = linuxBundleResourceRoot(base); }
  catch (error) { fail(`${error.message}，Linux AppImage FHS 资源路径无从判定`); return; }
  const resources = join(appDirs[0], resourceRoot);
  for (const relativePath of [
    join('linux', 'sing-box'),
    join('linux', 'polaris-helper'),
    join('data'),
    join('dashboard', 'index.html'),
  ]) {
    const path = join(resources, relativePath);
    if (!existsSync(path)) {
      fail(`bundle/appimage FHS 运行时资源缺失：${path}（包内扫描命中别处也不能证明运行期解析得到）`);
    }
  }

  const sourceDataDir = join(ROOT, 'resources', 'data');
  const bundledDataDir = join(resources, 'data');
  if (existsSync(bundledDataDir)) {
    const sourceRuleSets = readdirSync(sourceDataDir).filter((name) => name.endsWith('.srs'));
    for (const name of sourceRuleSets) {
      if (!existsSync(join(bundledDataDir, name))) {
        fail(`bundle/appimage FHS 规则集缺失：${join(bundledDataDir, name)}`);
      }
    }
  }
}

// ───────────────────────── 模式 3：产物命名 ↔ updater 选包契约 ─────────────────────────
/**
 * 与 `crates/updater/src/github.rs::find_suitable_update_asset` 同口径（**大小写敏感**）。
 *
 * Windows 侧那个函数按形态分两条**互不相交**的规则，故这里也是两个函数，别只镜像一半：
 *  - [`updaterWindowsCandidates`] ← installed 形态（`Polaris_版本_x64-win-setup.exe`）；
 *  - [`updaterPortableCandidates`] ← loose 形态（`Polaris_` 前缀 + `_x64-win-Portable.zip` 后缀）。
 *
 * 只镜像 installed 那条正是本轮修掉的缺陷得以长期存活的原因之一：便携形态在 release 里
 * 有没有可选的产物，此前**没有任何断言按 updater 的口径**去问。
 */
function updaterWindowsCandidates(names) {
  return names.filter((n) => assetMatches(n, 'x64-win-setup.exe'));
}
/** loose（便携）形态的候选集 = `github.rs` 的 `PORTABLE_ZIP_SUFFIX`，逐字同口径。 */
function updaterPortableCandidates(names) {
  return names.filter((n) => assetMatches(n, 'x64-win-Portable.zip'));
}
function updaterMacCandidates(names, archTag) {
  return names.filter((n) => assetMatches(n, archTag === 'mac-arm64' ? 'aarch64-mac.dmg' : 'x64-mac.dmg'));
}
/**
 * Linux 两形态的候选集与 `github.rs` 同口径：规范命名的 amd64 deb / AppImage。
 *
 * 抽成函数而不是内联过滤：内联过的地方有**四处**（per-job 体积门、release 体积门、release 命名断言、
 * per-job `linux` 命名分支的 deb / AppImage 两条），与 mac/win 靠共享函数自动跟随选包规则不同，
 * 内联的那几处会在 `github.rs` 判据变化时**静默滞后**。
 * @param {string[]} names @param {'.deb'|'.AppImage'} [ext] 只要某一形态时传，缺省两形态都算
 */
function updaterLinuxCandidates(names, ext) {
  return names.filter((n) => (ext ? assetMatches(n, `amd64-linux${ext}`) : assetMatches(n, 'amd64-linux.deb') || assetMatches(n, 'amd64-linux.AppImage')));
}

// ───────────── U2：updater 目标资产的体积门 ─────────────
/**
 * updater **真正会下载**的那个资产的体积上限。超过即红。
 *
 * # 为什么它不等于客户端的 `APP_UPDATE_MAX_BYTES`（512 MiB）
 *
 * 那个常量是客户端的**绝对写入闸**（`app/src/commands/updater/app_update.rs`），职责是「别让一个撒谎的
 * 服务端把用户的盘写满」，故留了一个数量级以上的余量。拿它当发布门等于**没有门**：安装包从
 * 52 MiB 涨到 300 MiB 照样全绿，而这道门的全部理由是「体积再涨在发布时自曝」——U1 那个缺陷
 * （产物 52 MiB 撞上 16 MiB 下载闸、构建 CI 一路绿、只有用户真机更新失败才暴露）正是这么长出来的。
 * 早警值必须**贴着真实量级**设，不是贴着灾难值设。
 *
 * # 200 MiB 是怎么定出来的（实测，非拍脑袋；2026-08-18 二次定标）
 *
 * 本机留存的真实 CI 产物逐个 `stat`（updater 目标资产口径）：
 *
 * | 资产 | 字节 | MiB | 出处 |
 * |---|---|---|---|
 * | `*_amd64.AppImage` | 128,530,936 | 122.58 | run 32109475236（PKG-1 收据 run，linux 全量打包**首次真跑**） |
 * | `*-mac-arm64.dmg` | 54,232,313（12 份留存里的最大值） | 51.72 | 本地 `/tmp/polaris-mac*` CI 产物 |
 * | `*-mac-x64.dmg`   | 51,102,510 | 48.73 | run 30990315709（记录在 vault `~/docs/polaris/design/polaris-windows-packaging-first-green-2026-08-05.md`，**不在本仓**） |
 * | `*-win-setup.exe` | 39,015,611 | 37.21 | run 31659532293 |
 * | `Polaris_<版本>_x64-win-Portable.zip` | 53,347,731 | 50.88 | run 31659532293 |
 * | `*_amd64.deb`     | —（字节未记录） | 53.42 | run 32109475236 |
 *
 * 取 **200 MiB ≈ 实测最大值（122.58 MiB，linux AppImage）的 1.63 倍**：
 *  - 常规增长（内核/cronet/dashboard 版本迭代，每次几 MiB）撞不到，不会假红；
 *  - 已知的两类**阶跃式**回潮仍落在门外：四平台内核死重（§10.2，约 210 MiB）、
 *    误把 WebView2 Runtime 打进安装包（历史实测负载会令主包达到约 277 MiB）；
 *  - 比客户端绝对闸早 2.56 倍触发 —— 它才是「早警」的那一份。
 *
 * # 二次定标纪要（2026-08-18；首轮数据不是陈旧噪声，是缺口被实测关闭的记录）
 *
 * 首轮定标取 96 MiB ≈ 51.72（mac dmg）× 1.86，当时 linux 两形态**无实测**，按「与 win/mac
 * 同一份 payload、量级同族」推断留的近一倍余量，并如实登记为判据缺口。run 32109475236 首次
 * 真跑 linux 全量打包：AppImage 实测 122.58 MiB 撞门 ⇒ 推断错了——**AppImage 内含 linuxdeploy
 * 拖入的 GTK/webkit 运行库，deb 走系统依赖不拖，两者体积本就差一倍量级**。缺口由实测关闭，
 * 门随之抬到新实测最大值的 1.63 倍。
 * AppImage 必须留在 updater 射程里（deb 只覆盖 dpkg 系，其余发行版用户的自动更新只有这一条腿）
 * ⇒ 解法是抬门，不是把 AppImage 踢出 updater 资产（2026-08-18 拍板）。
 * 代价如实登记：mac/win 腿的检测余量从 1.86 倍放宽到 3.86 倍，那两条腿上「多打进一份
 * ~60 MiB 级死资源」的失误本门不再抓，只能靠 payload 门（单文件口径）兜大头。
 * 真红时先看输出里印的实际字节数再决定是「产物真涨了」还是「门定紧了」，别直接调门。
 */
const MAX_UPDATE_ASSET_BYTES = 200 * 1024 * 1024;

/** 随 release 一起发布的摘要清单（U3）。名字是**资产名**，不是路径。 */
const SHA256SUMS_NAME = 'SHA256SUMS';

const mib = (n) => `${(n / 1024 / 1024).toFixed(2)} MiB`;

/**
 * 定阈值时实测到的**最大** updater 目标资产（linux AppImage，128,530,936 B，run 32109475236；
 * 2026-08-18 二次定标时由 mac-arm64 dmg 的 54,232,313 换成这个新高）。
 *
 * 只用于失败文案：光看「201 MiB > 200 MiB」判不出这是常规漂移还是阶跃回潮，得有个基线才判得了
 * 「涨了多少倍」。它不参与任何断言 —— 参与断言就等于把一个会过期的历史值变成第二份需要维护的常量。
 */
const MEASURED_MAX_UPDATE_ASSET_BYTES = 128_530_936;

/**
 * 本 label 下 **updater 会真正命中**的资产名 —— 体积门的射程恰好是这些。
 *
 * 判据一律**复用**上面那四个候选函数（与 `github.rs::find_suitable_update_asset` 同口径），
 * 本函数只负责「哪个 label 该看哪几条规则」的装配，不另写一套过滤条件：选包规则一改，
 * 这里跟着改，不会出现「命名门还在绿、体积门量错了对象」。
 *
 * - `windows` 腿装配 installed + loose 两形态：便携 zip 自 2026-08-17 起打进 `dist-win/`
 *   （此前打在仓库根，本 job 量不到它，只有 tag 时的聚合口径量得到 —— 超限要等四条腿的构建
 *   成本全付完才发现）。射程里有它就必须有人保证它在场，故 windows 分支同时断言它恰有一个，
 *   否则体积门会变成一条恒为空的断言。
 * - `linux` 腿两形态都算：per-job 与聚合口径都要求各恰好一个。
 */
function updaterTargetNames(label, names) {
  switch (label) {
    case 'windows':
      return [...updaterWindowsCandidates(names), ...updaterPortableCandidates(names)];
    case 'macos-arm64':
    case 'macos-x64':
      return updaterMacCandidates(names, LABEL_TO_CORE[label]);
    case 'linux':
      return updaterLinuxCandidates(names);
    case 'release':
    case 'release-all':
      return [
        ...(label === 'release-all' ? names.filter((n) => ['arm64-v8a', 'armeabi-v7a', 'universal'].some((abi) => assetMatches(n, `${abi}-android.apk`))) : []),
        ...updaterMacCandidates(names, 'mac-arm64'),
        ...updaterMacCandidates(names, 'mac-x64'),
        ...updaterWindowsCandidates(names),
        ...updaterPortableCandidates(names),
        ...updaterLinuxCandidates(names),
      ];
    default:
      return [];
  }
}

/**
 * 体积门本体。**逐个印出实际体积**（不只在超限时印）：这道门将来要不要调、调到哪，
 * 唯一的依据就是历次 CI 日志里的这些数 —— 只在红的时候才印，等于把定阈值的数据丢了。
 */
function checkUpdateAssetSizes(label, targets, pathOf) {
  for (const name of targets) {
    const p = pathOf(name);
    if (!p) continue; // 命名门已经在报这一条了，这里不重复报。
    const size = statSync(p).size;
    if (size > MAX_UPDATE_ASSET_BYTES) {
      fail(
        `体积门（U2）：updater 目标资产 '${name}' 为 ${mib(size)}（${size} B），超过上限 ${mib(MAX_UPDATE_ASSET_BYTES)}。\n` +
          `  定门时的实测基线是 ${mib(MEASURED_MAX_UPDATE_ASSET_BYTES)}（linux AppImage），本次相当于它的 ` +
          `${(size / MEASURED_MAX_UPDATE_ASSET_BYTES).toFixed(2)} 倍 —— 先据此判是常规漂移还是阶跃回潮。\n` +
          `  这道门是**早警**，不是客户端能力上限：客户端绝对写入闸是 512 MiB，走到那儿才炸就等于没警。\n` +
          `  先判定是「产物真的涨了」（核对内核、cronet、Dashboard 和原生渲染库的体积）\n` +
          `  还是「上限定紧了」。`
      );
    } else {
      note(`体积：${label} → '${name}' ${mib(size)} ≤ 上限 ${mib(MAX_UPDATE_ASSET_BYTES)}`);
    }
  }
}

// ───────────── U3：随包 SHA256SUMS ─────────────
/**
 * `SHA256SUMS` 门：缺失 / 格式坏 / 覆盖面对不上 / 逐条摘要不符，任一即红。
 *
 * # 它守的是什么（别夸大）
 *
 * 守的是**发布流程**：生成步骤压根没跑、跑了但漏了某个平台的资产、或者清单与真实产物对不上。
 * 缺了这道门，「发布带摘要」就只是 workflow 里一句无人核对的 shell —— 而一个静默不产出的
 * 生成步骤，与产出正确的生成步骤，在 CI 日志里长得一模一样。
 *
 * 它**不是**安全边界：`SHA256SUMS` 与安装包走同一 HTTPS 通道、同一 release、同一发布账号，
 * 能替换安装包的人同样能替换它。它防的是**传输损坏与截断**，不防「GitHub 账号或 TLS 被攻破」。
 * 端到端完整性需要签名（公钥内置于应用），那是独立决策，本轮不做，也不假装 SHA 等价于它。
 *
 * # 起点是 `dist-release`，不是构建产出（如实登记的射程边界）
 *
 * 清单是在 `download-artifact` **之后**、拿 `dist-release` 里的字节算的，故它证明的传输完整性
 * 覆盖的是 **dist-release → 用户**那一段。**build job → actions artifact → dist-release 这一跳
 * 没有任何摘要判据**：那一跳若坏了字节，清单会忠实地把坏字节的摘要写下来，两道门全绿。
 * 补它要让每条腿各产局部清单、聚合侧再合并校验 —— 判定收益不抵那份复杂度，故不做，只登记。
 * （那一跳并非全无判据：命名门、payload 门、便携 zip 开箱验各自还在，只是都不看字节摘要。）
 *
 * # 判据不是「文件在不在」
 *
 * 逐条**重算** sha256 与清单比对，并要求清单与实际资产**双向**覆盖（少一条 = 有资产没被摘要，
 * 多一条 = 摘要指向一个不存在的资产）。只查在场的话，一个空文件、或者上一轮遗留的旧清单，
 * 照样能让门全绿。
 */
function checkSha256Sums(names, pathOf, namesOnly) {
  if (!names.includes(SHA256SUMS_NAME)) {
    fail(
      `摘要门（U3）：release 资产里缺 \`${SHA256SUMS_NAME}\` —— 发布流程的生成步骤没跑或产物没被上传。\n` +
        `  缺了它，「随包发布摘要」这条承诺在真实 release 上不成立（消费侧将来要不要接是另一回事）。`
    );
    return;
  }
  if (namesOnly) {
    note(`摘要：${SHA256SUMS_NAME} 在场（--names-only：内容比对不可判定，见文件头）`);
    return;
  }
  // 同名 basename 的保护已提到 [`checkAssets`] 里对**所有 label** 无条件跑（它与摘要无关，
  // 体积门同样是按名字回查路径的）。本函数依赖那条闸已经跑过：`names` 无重复 ⇒ 下面的
  // `listed` 与资产名之间是一一对应。
  const text = readFileSync(pathOf(SHA256SUMS_NAME), 'utf8');
  const listed = new Map();
  const lines = text.split('\n');
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.trim() === '') continue;
    // `sha256sum` 的两种输出形态：文本模式两个空格、二进制模式 ` *`。两者都收。
    const m = /^([0-9a-f]{64}) [ *](.+)$/.exec(line);
    if (!m) {
      fail(`摘要门（U3）：${SHA256SUMS_NAME} 第 ${i + 1} 行不是 sha256sum 格式：${JSON.stringify(line)}`);
      return;
    }
    if (listed.has(m[2])) {
      fail(`摘要门（U3）：${SHA256SUMS_NAME} 里 '${m[2]}' 有重复条目 —— 取哪条不确定`);
      return;
    }
    listed.set(m[2], m[1]);
  }

  const assets = names.filter((n) => n !== SHA256SUMS_NAME);
  const missing = assets.filter((n) => !listed.has(n));
  const extra = [...listed.keys()].filter((n) => !assets.includes(n));
  if (missing.length > 0) {
    fail(
      `摘要门（U3）：${SHA256SUMS_NAME} 漏了 ${missing.length} 个资产 ${JSON.stringify(missing)}。\n` +
        `  漏掉的那个资产等于没随包发摘要 —— 生成步骤的过滤条件与实际产物集对不上。`
    );
  }
  if (extra.length > 0) {
    fail(
      `摘要门（U3）：${SHA256SUMS_NAME} 里有 ${extra.length} 条指向不存在的资产 ${JSON.stringify(extra)}。\n` +
        `  多半是上一轮的残留清单被当成本轮产物 —— 它会让「摘要齐了」这件事变成假的。`
    );
  }

  let checked = 0;
  for (const [name, want] of listed) {
    const p = pathOf(name);
    if (!p) continue; // 已由上面的 extra 报了。
    const got = createHash('sha256').update(readFileSync(p)).digest('hex');
    if (got !== want) {
      fail(
        `摘要门（U3）：'${name}' 的实际 sha256 与 ${SHA256SUMS_NAME} 不符。\n` +
          `  清单：${want}\n  实际：${got}\n` +
          `  清单是在产物落定**之后**生成的，对不上意味着两者之间还有一步在改产物（改名 / 重打 / 覆盖）。`
      );
    } else {
      checked++;
    }
  }
  if (missing.length === 0 && extra.length === 0 && checked === assets.length) {
    note(`摘要：${SHA256SUMS_NAME} 覆盖全部 ${checked} 个资产且逐条重算相符`);
  }
}

async function checkAssets(label, dir, namesOnly = false) {
  const abs = resolve(ROOT, dir);
  if (!existsSync(abs)) {
    fail(`assets 模式：目录不存在 ${abs}`);
    return;
  }
  // --dir 指向文件时 readdirSync 会抛 ENOTDIR 裸栈（失败方向没错，但读不出所以然）。
  if (!statSync(abs).isDirectory()) {
    fail(`assets 模式：--dir 指向的不是目录：${abs}`);
    return;
  }
  // 命名契约按**文件名**判，体积/摘要两道内容门要按**路径**读 —— 故收全路径再投影出名字，
  // 而不是像原来那样只收名字（dist-release 下平铺与嵌套并存，名字回不去路径）。
  // Linux passes the whole bundle directory, including deb/AppDir staging.
  // Its dashboard assets are ten directories deep; share inventory's explicit
  // budget and fail closed beyond it rather than truncating a legitimate caller.
  const paths = walk2(abs, [], 0, 24);
  const names = paths.map((p) => basename(p));
  const pathOf = (n) => paths.find((p) => basename(p) === n);
  if (!namesOnly) for (const path of paths.filter(p => /\.(?:exe|zip|dmg|deb|AppImage|apk)$/.test(p))) {
    try {
      const checked = await inspectFormalArtifact(path, { requireInstalledDebApp: true });
      verifyFormalArtifactBytes(path, checked);
    } catch (error) {
      if (error.name === 'AbortError') throw error;
      fail(`Formal asset object check failed: ${path}: ${error.stderr?.toString() || error.message}`);
    }
  }

  // Match the same App generation that prepared the formal installation identity.
  // The product version is checked separately in confs.
  let version;
  try { version = readDesktopAppVersion(ROOT); }
  catch (error) { fail(`Desktop asset version: ${error.message}`); return; }
  const expected = assetNames(version, label);
  const published = label.startsWith('release') ? names.filter((name) => name !== SHA256SUMS_NAME)
    : names.filter((name) => /\.(?:exe|zip|dmg|deb|AppImage|apk)$/.test(name));
  const missing = expected.filter((name) => !published.includes(name));
  const extra = published.filter((name) => !expected.includes(name));
  if (missing.length || extra.length) fail(`正式资产命名/集合不符：missing=${JSON.stringify(missing)} extra=${JSON.stringify(extra)}`);

  if (names.length === 0) {
    fail(`assets 模式：${abs} 下没有任何文件`);
    return;
  }
  // 同名 basename ⇒ **不可判定**，判红（`pathOf` 取首个匹配，挑哪一份取决于遍历顺序）。
  //
  // 🔴 射程是**按名字被回查的那些文件**，不是目录下的全部文件。后者会在 linux 腿必然假红：
  //    该腿扫的 `target/release/bundle` 里有 bundler 留下的两棵 staging 树
  //    （`deb/<pkg>/data/…` 与 `appimage/<pkg>.AppDir/…`，见 [`BUNDLE_TREES`] 文档的实证），
  //    同一份资源在两棵树里各有一份 ⇒ 同名 basename 成片出现，而那与资产选取毫无关系。
  //
  // 故分两处按各自射程判：
  //   - **全 label**：updater 目标名（体积门就是拿这些名字回查路径的）。复审实测的形态正是这个 ——
  //     同名的两个 `*-win-setup.exe` 让体积门把同一份量了两遍，另一份 2 KB 的从未被 stat；
  //   - **仅 release**：全部资产名（摘要清单按名查表，且 release 侧是平铺的，本就不该有同名）。
  const dupesOf = (list) => [...new Set(list.filter((n, i) => list.indexOf(n) !== i))];
  const targets = updaterTargetNames(label, names);
  const dupeTargets = dupesOf(targets);
  if (dupeTargets.length > 0) {
    fail(
      `assets 模式：updater 目标资产出现同名 ${JSON.stringify(dupeTargets)}（分处不同子目录）。\n` +
        `  体积门按名字回查路径、取首个命中 ⇒ 量到的是哪一份取决于目录遍历顺序：\n` +
        `  一个 2 KB 的壳与一个真产物同名时，门可能量的正是那个壳而全绿。不可判定即红，不挑一个继续。`
    );
    return;
  }
  if (label === 'release' || label === 'release-all') {
    const dupeAssets = dupesOf(names);
    if (dupeAssets.length > 0) {
      fail(
        `release 契约：出现同名资产 ${JSON.stringify(dupeAssets)} —— release 侧是平铺的（GitHub 只认名字），\n` +
          `  且摘要清单按资产名查表，同名即不可判定。`
      );
      return;
    }
  }

  if (label === 'windows') {
    const cands = updaterWindowsCandidates(names);
    if (cands.length !== 1) {
      fail(
        `Windows updater 契约：应恰有 1 个「Polaris_版本_x64-win-setup.exe」的产物，实为 ${cands.length} 个 ${JSON.stringify(cands)}。\n` +
          `  0 个 ⇒ find_suitable_update_asset 恒返回 None，用户永远收不到更新且静默；\n` +
          `  >1 个 ⇒ 选哪个取决于 release 资产顺序，不确定。\n` +
          `  全部产物：${JSON.stringify(names)}`
      );
    } else if (!cands[0].includes('setup')) {
      fail(`Windows updater 契约：唯一候选 '${cands[0]}' 不含 'setup'，安装态用户会被判成非安装器产物`);
    } else {
      note(`assets：windows → updater 唯一命中 '${cands[0]}'`);
    }
    // loose（便携）形态：自 2026-08-17 起 zip 也打进 dist-win/，故本 job 就该断言它恰有一个。
    //
    // 这条不是可有可无的重复：便携 zip 进了 [`updaterTargetNames`] 的 windows 射程，而射程里
    // **没有**这个文件时，体积门只是「什么都没量」——一条恒为空的断言。有了本条，zip 被挪回
    // 仓库根（或打包步失败）会当场红，而不是让体积门静默空转到 tag 时才由聚合口径发现。
    const portable = updaterPortableCandidates(names);
    if (portable.length !== 1) {
      fail(
        `Windows updater 契约：dist-win/ 下 \`Polaris_<版本>_x64-win-Portable.zip\`（loose 形态唯一候选）应恰有 1 个，` +
          `实为 ${portable.length} 个 ${JSON.stringify(portable)}。\n` +
          `  0 个 ⇒ 便携产物没进本 job 的资产目录（多半是被打回仓库根）⇒ 本腿的体积门空转；\n` +
          `  >1 个 ⇒ updater 取首个命中，选谁取决于 release 资产顺序。\n` +
          `  全部产物：${JSON.stringify(names)}`
      );
    }
  } else if (label === 'macos-arm64' || label === 'macos-x64') {
    const mine = LABEL_TO_CORE[label]; // mac-arm64 / mac-x64
    const other = mine === 'mac-arm64' ? 'mac-x64' : 'mac-arm64';
    const cands = updaterMacCandidates(names, mine);
    if (cands.length !== 1) {
      fail(
        `macOS updater 契约：应恰有 1 个 '${mine === 'mac-arm64' ? 'aarch64-mac.dmg' : 'x64-mac.dmg'}' 后缀的产物，实为 ${cands.length} 个 ${JSON.stringify(cands)}。\n` +
          `  0 个 ⇒ find_suitable_update_asset 对该架构恒返回 None，该架构用户永远收不到更新且静默\n` +
          `        （2026-07-21 起已取消「任意 .dmg」回落：宁可不更新，也不发错架构包）。\n` +
          `  >1 个 ⇒ 选哪个取决于 release 资产顺序，不确定。\n` +
          `  全部产物：${JSON.stringify(names)}`
      );
    }
    const wrong = updaterMacCandidates(names, other);
    if (wrong.length !== 0) {
      fail(`macOS updater 契约：本 job 不应产出另一架构 '${other}' 的 dmg，实为 ${JSON.stringify(wrong)}`);
    }
    if (cands.length === 1 && wrong.length === 0) note(`assets：${label} → updater 唯一命中 '${cands[0]}'`);
  } else if (label === 'release' || label === 'release-all') {
    // 本分支自己的错误计数起点：末尾那句 note 只能在**本分支**没报错时打。
    // 读模块全局 `errors.length === 0` 今天碰巧对（release 是最后一项），
    // 一旦有别的检查排在它前面就静默失效。
    const errorsBefore = errors.length;
    // 聚合口径：四个 job 的产物汇到**同一个 release** 之后跑。
    // 与 per-job 口径的区别：per-job 断言「本 job 不得产出另一架构」，聚合侧两架构本就都在，
    // 故这里改断言「每个架构**恰好一个**」——少一个 = 该架构用户静默收不到更新
    // （github.rs 已取消跨架构回落），多一个 = updater 取首个命中，选谁看资产顺序。
    for (const archTag of ['mac-arm64', 'mac-x64']) {
      const cands = updaterMacCandidates(names, archTag);
      if (cands.length !== 1) {
        fail(
          `release 契约：'${archTag === 'mac-arm64' ? 'aarch64-mac.dmg' : 'x64-mac.dmg'}' 后缀的产物应恰有 1 个，实为 ${cands.length} 个 ${JSON.stringify(cands)}。\n` +
            `  0 个 ⇒ 该架构用户 find_suitable_update_asset 恒 None，永远收不到更新且静默；\n` +
            `  >1 个 ⇒ updater 取首个命中，选谁取决于 release 资产顺序。`
        );
      }
    }
    const win = updaterWindowsCandidates(names);
    if (win.length !== 1) {
      fail(
        `release 契约：「Polaris_版本_x64-win-setup.exe」应恰有 1 个，实为 ${win.length} 个 ${JSON.stringify(win)}。\n` +
          `  0 个 ⇒ Windows 安装态选不到更新；>1 个 ⇒ updater 取首个命中，选谁取决于资产顺序。`
      );
    } else if (!win[0].includes('setup')) {
      fail(`release 契约：唯一 win 候选 '${win[0]}' 不含 'setup'，安装态用户会被判成非安装器产物`);
    }
    // Linux 两形态各自可选包（loose→AppImage / installed→deb），口径与 dmg / win setup 一致：**恰好一个**。
    //
    // 为什么是 ==1 而不是 >=1：`github.rs::find_suitable_update_asset` 的 Linux 分支是
    // `app_image.first()` / `deb.first()`（`crates/updater/src/github.rs:360-370`）——
    // 与 mac/win 同款「取首个命中」，>1 个时选谁**取决于 release 资产顺序**，不确定。
    // 这正是另外三类产物立 ==1 的理由，Linux 没有理由例外。且 linux 只有一条 matrix 腿、
    // 每种形态各产一个 ⇒ ==1 是真实状态，不会假红。
    for (const [ext, form] of [
      ['.deb', 'installed'],
      ['.AppImage', 'loose'],
    ]) {
      const got = updaterLinuxCandidates(names, ext);
      if (got.length !== 1) {
        fail(
          `release 契约：\`${ext}\` 应恰有 1 个，实为 ${got.length} 个 ${JSON.stringify(got)}。\n` +
            `  0 个 ⇒ Linux ${form} 形态选不到包；\n` +
            `  >1 个 ⇒ updater 取首个命中（github.rs 的 \`${ext === '.deb' ? 'deb' : 'app_image'}.first()\`），选谁取决于资产顺序。`
        );
      }
    }

    // 便携 zip 不属于 `.exe` 候选，必须按 loose 形态选包规则单独断言。
    // 口径**就是 updater 的 loose 形态选包规则**（`updaterPortableCandidates`），
    // 不再是一条只问「有没有这个文件」的独立正则。两者今天等价，但把断言挂在 updater 口径上，
    // 选包判据一改这里就跟着改，不会出现「门还在绿、选包器已经选不到它」。
    //
    // 0 个 ⇒ 便携用户 `find_suitable_update_asset` 恒 None ⇒ 如实「无更新」（不再被推安装器，
    //        但也永远更新不了）；>1 个 ⇒ updater 取首个命中，选谁取决于 release 资产顺序。
    const portable = updaterPortableCandidates(names);
    if (portable.length !== 1) {
      fail(
        `release 契约：\`Polaris_<版本>_x64-win-Portable.zip\`（免安装绿色版 = updater loose 形态的唯一候选）应恰有 1 个，` +
          `实为 ${portable.length} 个 ${JSON.stringify(portable)}。\n` +
          `  0 个 ⇒ 便携用户恒收不到更新（github.rs 的 Windows loose 分支无回落，返回 None）；\n` +
          `  >1 个 ⇒ updater 取首个命中，选谁取决于 release 资产顺序。`
      );
    }
    // 注：两条 Windows 规则的「互不相交」**不在此断言** —— 判据是 `.zip` 与 `.exe` 两个互斥的
    // 后缀，同一个文件名不可能同时满足，写出来的检查恒为空、永远不可能转红。
    // 不可证伪的断言比没有断言更坏（它让人以为这条被守着），故这里只留这句说明。
    // 真正会变的是「判据本身被改宽」，那由 `updaterPortableCandidates` 与 github.rs 的
    // 逐字同口径 + 两侧各自的单测覆盖。

    // `--clobber` 失效时 GitHub 给同名资产追加 `.1` 后缀（`foo.dmg` + `foo.dmg.1` 并存）。
    // 这类重复项**逃过上面所有扩展名断言**（`foo.dmg.1` 不 endsWith('.dmg')），故单独查。
    const dupes = names.filter((n) => /\.\d+$/.test(n) && names.includes(n.replace(/\.\d+$/, '')));
    if (dupes.length > 0) {
      fail(
        `release 契约：出现 \`.N\` 后缀重复资产 ${JSON.stringify(dupes)} —— \`gh release upload --clobber\` 未生效。\n` +
          `  同一产物在 release 里存在两份，updater 命中哪个取决于资产顺序。`
      );
    }

    if (errors.length === errorsBefore) {
      note(`assets：release → 四平台命名契约成立（${names.length} 个资产）`);
    }
  } else if (label === 'linux') {
    const deb = updaterLinuxCandidates(names, '.deb');
    const appimage = updaterLinuxCandidates(names, '.AppImage');
    if (deb.length === 0) fail(`Linux updater 契约：缺 .deb（installed 形态选不到包）。全部产物：${JSON.stringify(names)}`);
    if (appimage.length === 0) fail(`Linux updater 契约：缺 .AppImage（loose 形态选不到包）。全部产物：${JSON.stringify(names)}`);
    if (deb.length > 0 && appimage.length > 0) note(`assets：linux → deb ${deb.length} 个 / AppImage ${appimage.length} 个`);
  } else {
    fail(`未知 label '${label}'，合法值：${Object.keys(LABEL_TO_CORE).join(', ')}, release`);
  }

  // ── 内容门（命名门之后跑：命名不成立时「哪个是 updater 目标」本身就不确定）──
  if (namesOnly) {
    // 如实标注跳过了什么。不打这条 note 的话，发布后那一遍看起来与内容门跑过的那遍一模一样。
    note(`assets：${label} → **仅命名口径**（--names-only）：喂进来的是同名空文件，体积门与摘要内容比对不可判定，已跳过`);
  } else {
    checkUpdateAssetSizes(label, targets, pathOf);
  }
  // 摘要门只挂**聚合口径**：`SHA256SUMS` 是四个 job 的产物汇进 dist-release 之后才生成的
  // （一个 release 一份，按资产名索引），per-job 目录里结构性不存在它 —— 在那儿断言它必然恒红。
  // `--names-only` 下仍验它**在场**（那一层用空文件也判得了），只跳过内容比对。
  if (label === 'release' || label === 'release-all') checkSha256Sums(names, pathOf, namesOnly);
}

// NTFS inode values can exceed Number's safe integer range. A lossy identity
// must fail closed rather than aliasing a different ancestor directory.
function inventoryDirectoryKey(identity) {
  if (typeof identity.dev !== 'bigint' || typeof identity.ino !== 'bigint') {
    throw new InputError('inventory exact bigint directory identity required');
  }
  return `${identity.dev}:${identity.ino}`;
}

/** Full inventory walk: fail closed on incomplete traversal. Dirent avoids a stat
 * for ordinary files; only directories and symlinks require identity/type lookup.
 * Ancestor inode identities detect loops without hiding distinct alias paths.
 */
function walk2(dir, out = [], depth = 0, maxDepth = 8, ancestors = new Set()) {
  if (depth > maxDepth) throw new InputError(`inventory depth limit ${maxDepth} exceeded: ${dir}`);
  const identity = statSync(dir, { bigint: true });
  const key = inventoryDirectoryKey(identity);
  const canonical = realpathSync(dir);
  if (ancestors.has(key) || ancestors.has(canonical)) throw new InputError(`inventory symlink cycle: ${dir}`);
  ancestors.add(key);
  ancestors.add(canonical);
  try {
    for (const e of readdirSync(dir, { withFileTypes: true })) {
      const full = join(dir, e.name);
      const st = e.isSymbolicLink() ? statSync(full, { bigint: true }) : e;
      if (st.isDirectory()) walk2(full, out, depth + 1, maxDepth, ancestors);
      else if (st.isFile()) out.push(full);
      else throw new InputError(`inventory unsupported member: ${full}`);
    }
  } catch (error) {
    if (error instanceof InputError) throw error;
    throw new InputError(`inventory cannot enumerate ${dir}: ${error.message}`);
  } finally { ancestors.delete(key); ancestors.delete(canonical); }
  return out;
}

// ─────────────────── 模式 4：包内容白名单（inventory）───────────────────
// Inventory scans the resource tree identified by _up_, separately per delivery format.
/** 把字符串转义成正则字面量（平台目录名进正则前必过）。 */
const reQuote = (s) => String(s).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** Map a resource declaration to its installed path. */
function resourceRelpath(entry) {
  return String(entry)
    .replace(/\\/g, '/')
    .split('/')
    .filter((s) => s !== '' && s !== '.')
    .map((s) => (s === '..' ? '_up_' : s))
    .join('/');
}

/**
 * 把 Rust 源里的注释与字符串字面量**原地抹成等长空白**（保留换行 ⇒ 偏移量与行号不变）。
 *
 * 扫描型判据的固定纪律：取材面先剥注释与字符串再断言。此处尤其必要 —— `build.rs` 的文档注释里
 * 就写着「正则出这个常量」并逐字提到 `EXPECTED_SRS_COUNT`，不剥就会把注释里的字样当成定义命中。
 * 抹成等长空白（而不是删除）是为了让命中偏移仍能换算回**原文**的行号，供切片自检。
 */
function blankRustCommentsAndStrings(src) {
  const out = src.split('');
  const blank = (from, to) => {
    for (let k = from; k < to; k++) if (out[k] !== '\n') out[k] = ' ';
  };
  let i = 0;
  while (i < src.length) {
    const two = src.slice(i, i + 2);
    if (two === '//') {
      let j = src.indexOf('\n', i);
      if (j < 0) j = src.length;
      blank(i, j);
      i = j;
      continue;
    }
    if (two === '/*') {
      let depth = 1;
      let j = i + 2;
      while (j < src.length && depth > 0) {
        if (src.slice(j, j + 2) === '/*') {
          depth++;
          j += 2;
        } else if (src.slice(j, j + 2) === '*/') {
          depth--;
          j += 2;
        } else j++;
      }
      blank(i, j);
      i = j;
      continue;
    }
    // 原始字符串 r"…" / r#"…"# / br"…"：闭合符随 `#` 数量变化，必须按开头那串算
    const raw = /^b?r(#*)"/.exec(src.slice(i, i + 16));
    if (raw) {
      const close = `"${raw[1]}`;
      const found = src.indexOf(close, i + raw[0].length);
      const j = found < 0 ? src.length : found + close.length;
      blank(i, j);
      i = j;
      continue;
    }
    if (src[i] === '"' || (src[i] === 'b' && src[i + 1] === '"')) {
      let j = src[i] === '"' ? i + 1 : i + 2;
      while (j < src.length) {
        if (src[j] === '\\') {
          j += 2;
          continue;
        }
        if (src[j] === '"') {
          j++;
          break;
        }
        j++;
      }
      blank(i, j);
      i = j;
      continue;
    }
    i++;
  }
  return out.join('');
}

/**
 * `.srs` 应有的份数 —— 真值取自 `app/build.rs` 的 `EXPECTED_SRS_COUNT`，**不在本文件再抄一遍**
 * （那个常量自己又被 `geo_seed::build_rs_expected_count_matches_builtin_table` 与
 * `builtin_geo_rulesets()` 对账，故这条链一路回到单一真值）。
 *
 * 断言「恰有 1 处定义」的同时**报出它在第几行、原文长什么样**：计数不等于位置 ——
 * 只数到 1 处并不能说明数到的是不是同一个东西，剥注释又是按偏移原地抹白的，
 * 偏移算错时切片自检会当场炸，而不是安静地取到一个别处的数字。
 */
function expectedSrsCount() {
  const path = join(APP_CRATE, 'build.rs');
  let src;
  try {
    src = readFileSync(path, 'utf8');
  } catch (e) {
    throw new InputError(`读不到 ${path}（${e.code ?? e.message}）—— inventory 的 .srs 份数断言无真值来源`);
  }
  const code = blankRustCommentsAndStrings(src);
  const hits = [...code.matchAll(/const\s+EXPECTED_SRS_COUNT\s*:\s*usize\s*=\s*(\d+)\s*;/g)];
  if (hits.length !== 1) {
    throw new InputError(
      `app/build.rs: 剥掉注释与字符串后，\`EXPECTED_SRS_COUNT\` 的定义应恰有 1 处，实为 ${hits.length} 处 ` +
        `—— inventory 的 geo 份数断言无从成立（不猜一个默认值继续）`
    );
  }
  const line = src.slice(0, hits[0].index).split('\n').length;
  const slice = src.split('\n')[line - 1] ?? '';
  if (!slice.includes('EXPECTED_SRS_COUNT')) {
    throw new InputError(
      `app/build.rs: 取材切片自检失败 —— 命中偏移 ${hits[0].index}（换算为第 ${line} 行）在**原文**里读回的是 ` +
        `${JSON.stringify(slice)}，不含 EXPECTED_SRS_COUNT。剥注释的偏移映射坏了，判据不可信。`
    );
  }
  return { count: Number(hits[0][1]), where: `app/build.rs:${line}`, slice: slice.trim() };
}

/**
 * **包内容登记表**（资源根相对路径）。每条都写明「为什么它该在包里」——
 * 白名单条目不写理由，下一个人就只会往里加；写了理由，加一条就得先答一次「用户拿它干什么」。
 *
 * `min`/`max` 是**份数**约束，只在 artifact/staging 清点里生效（`--static` 时源是工作树，
 * helper 由 CI 现编现铺、内核 gitignore 不入库，份数在那儿不可判定 ⇒ 显式跳过并标注，见 [`checkInventory`]）。
 * 发布合同的 core-release 成员是已下载的精确输入，--static 同样逐项要求一份。
 * 它挡的是白名单门的经典假绿：**空目录也满足「没有多余文件」**。
 */
function payloadAllowRules(label, coreDir, srsCount, releaseContract) {
  const core = reQuote(desktopBundleCoreDirectory(coreDir));
  const rules = [
    {
      id: 'core-manifest',
      re: /^core-manifest\.json$/,
      min: 1,
      max: 1,
      why: '随包内核的版本与 sha256 清单：resolve_core_binary 认核、换核校验、更新检查都读它，缺了运行期认不出自己带的核。',
    },
    {
      id: 'third-party-licenses',
      re: /^_up_\/THIRD-PARTY-LICENSES\.md$/,
      min: 1,
      max: 1,
      why: '随二进制分发第三方依赖许可证正文是 MIT/Apache-2.0/OFL 的分发条件，缺了是许可证违规而不是少个文件。',
    },
    {
      id: 'own-license',
      re: /^_up_\/LICENSE$/,
      min: 1,
      max: 1,
      why: 'Polaris 自己的 MIT 许可全文。MIT 要求版权声明与许可声明随**所有副本**分发 —— 缺了不是「少个文档」，是本项目自己违反自己的许可（v1.0.0 的 deb 实测就没有它）。',
    },
    {
      id: 'notice',
      re: /^_up_\/NOTICE$/,
      min: 1,
      max: 1,
      why: '声明包内以子进程/二进制形式随行的第三方组件（sing-box GPLv3、libcronet、面板、规则数据）及其对应源码去处。GPLv3 §6 要求在二进制旁给出获取 Corresponding Source 的明确指引，这份文件就是那份指引 —— 它不进包，包里那份 GPLv3 内核就没有任何来源说明。',
    },
    {
      id: 'geo-srs',
      re: /^_up_\/resources\/data\/[^/]+\.srs$/,
      min: srsCount,
      max: srsCount,
      why: '内置 geo 规则集的出厂种子：缺了 runtime_rules_dir 种不满 → route builder fail-closed 剪掉全部 geo 规则 → 叠加回国模式即全量明文直连（真机 2026-07-20）。份数真值 = build.rs::EXPECTED_SRS_COUNT。',
    },
    {
      id: 'dashboard-entry',
      re: /^_up_\/resources\/dashboard\/index\.html$/,
      min: 1,
      max: 1,
      why: '随包 sing-box 面板入口：核以 dashboard.path 直接 serve 本地目录，缺了面板只能回落联网下载（离线不可用）。',
    },
    {
      id: 'dashboard-assets',
      re: /^_up_\/resources\/dashboard\/assets\/[^/]+$/,
      min: 1,
      max: Infinity,
      why: '面板的 vite 内容哈希产物（JS/CSS/字体），index.html 逐个 <script>/<link> 引用。名字随上游 gh-pages 滚动，故按目录登记而不逐条钉死。',
    },
    {
      id: 'dashboard-licenses',
      re: /^_up_\/resources\/dashboard\/licenses\/[^/]+\.txt$/,
      min: 1,
      max: Infinity,
      why: '面板随包字体（Noto Color Emoji 等）的 OFL 许可证正文，与 assets/ 里的 woff2 成对分发；删了同样是许可证违规。',
    },
    {
      id: 'dashboard-icons',
      re: /^_up_\/resources\/dashboard\/(favicon\.ico|favicon\.svg|apple-touch-icon-180x180\.png)$/,
      min: 3,
      max: 3,
      why: 'Core 浏览器面板的 index.html 引用这三个图标。缺少文件会在访问面板时返回 404。',
    },
    {
      id: 'core-binary',
      re: new RegExp(`^${core}/sing-box(\\.exe)?$`),
      min: 1,
      max: 1,
      why: '本平台的 sing-box 内核本体 —— 整个产品的运行前提。恰 1 份：多一份别平台的就是 §10.2 的四平台内核死重回潮。',
    },
    {
      id: 'helper-binary',
      re: new RegExp(`^${core}/polaris-helper(\\.exe)?$`),
      min: 1,
      max: 1,
      why: '特权 helper：缺了 resolve_helper_binary → Err ⇒ TUN / 路由 / DNS 接管整条不可用，而 app 照常启动（2026-08-10 出过三平台静默缺 helper 的货）。',
    },
    {
      id: 'installed-core-manifest',
      re: new RegExp(`^${core}/core-manifest\\.json$`),
      min: 1,
      max: 1,
      why: 'B2b/B3 本平台安装输入：严格内容 id、完整 core/sidecar 字节和实际 helper 哈希；helper 构建/签名后、App 编译前冻结。',
    },
    {
      id: 'main-binary',
      re: /^(polaris|Polaris)(\.exe)?$/,
      min: 0,
      max: 1,
      why: 'Linux 的 deb/AppDir 把主程序与资源铺在同一层（usr/lib/<Product>/）时它会落在射程里；mac 的 .app 把它放 Contents/MacOS/、不在资源根下，故下限是 0。',
    },
    {
      id: 'macos-app-icon',
      re: /^icon\.icns$/,
      min: 0,
      max: 1,
      why: 'macOS bundler 自己铺进 Contents/Resources/ 的 app 图标（来自 bundle.icon，不经 bundle.resources），只有 mac 那两棵树里有。',
    },
  ];
  if (label === 'macos-arm64' || label === 'macos-x64') {
    for (const { locale, resource } of macosInfoLocalizationRows) {
      rules.push({
        id: `macos-localized-info-plist:${locale}`,
        re: new RegExp(`^${reQuote(resource)}$`),
        min: 1,
        max: 1,
        why: 'macOS network profile location purpose strings mapped by the producer.',
      });
    }
  }
  if (label === 'windows') {
    rules.push({
      id: 'native-cleaner',
      re: /^_up_\/resources\/win\/polaris-helper-setup\.exe$/,
      min: 1,
      max: 1,
      why: 'Windows 固定 native cleaner：manager 卸载与 NSIS 嵌入 payload 同源，缺失时 helper 缺失/旧版的 UAC 卸载兜底无法完成；只允许这一精确文件，不放行其他 exe。',
    });
  }
  // Cronet 只随 linux/windows 出货（macOS 已静态集成）：mac 侧多一份 libcronet 就是纯死重，
  // 故那两个 label **不登记这条规则** ⇒ 真出现了会以「未登记」判红，而不是被一条宽规则放行。
  if (label === 'linux' || label === 'windows') {
    rules.push({
      id: 'cronet-sidecar',
      re: new RegExp(`^${core}/libcronet\\.(so|dll)$`),
      min: 1,
      max: 1,
      why: 'Naive/H3 出站的 Cronet 动态库，核在 initialize 阶段就要它、且必须与核同目录；缺了那两类节点直接起不来。',
    });
  }
  // Legal/source/provenance bytes retain their original reviewed archive paths.
  // No directory-wide exemption for arbitrary files.
  const members = releaseContract ? releasePayloadMembers(releaseContract, coreDir) : [];
  const rows = desktopBundleReleaseRows(coreDir, members);
  for (const { id, member } of rows) rules.push({
    id: `release-member:${id}`, re: new RegExp(`^${reQuote(member)}$`),
    min: 1, max: 1, releaseMember: true,
    why: '已验发布合同本平台 archive.members 中的许可、对应源码索引或原出处；必须按原路径随核分发。',
  });
  return rules;
}

/** Expand the declared resources using the same paths as the native packagers. */
function staticPayloadItems(resources) {
  const items = [];
  for (const entry of resources) {
    if (typeof entry !== 'string' || !isBundleResourceEntry(entry)) {
      fail('product.json: bundle.resources 条目 ' + JSON.stringify(entry) + ' 必须是显式资源路径，inventory --static 不展开 glob');
      continue;
    }
    const rel = resourceRelpath(entry);
    const abs = resolve(APP_CRATE, entry);
    if (!existsSync(abs)) {
      fail('product.json: bundle.resources 条目 ' + JSON.stringify(entry) + ' 的源路径不存在 → ' + abs);
      continue;
    }
    if (statSync(abs).isDirectory()) {
      for (const path of walk2(abs, [], 0, 24)) {
        const sub = relative(abs, path).replace(/\\/g, '/');
        items.push({ rel: rel + '/' + sub, abs: path, from: entry });
      }
    } else {
      items.push({ rel, abs, from: entry });
    }
  }
  return items;
}

function inventoryResources(coreDir) {
  const config = readProductConfig();
  if (!Array.isArray(config?.bundle?.resources)) {
    throw new InputError('product.json: bundle.resources 缺失或不是数组');
  }
  return desktopBundleResources(config, coreDir);
}

function checkInventory(label, { root, isStatic }, releaseContract) {
  const errorsBefore = errors.length;
  const coreDir = LABEL_TO_CORE[label];
  if (!coreDir) {
    fail(`inventory 模式：未知 label ${JSON.stringify(label)}，合法值：${Object.keys(LABEL_TO_CORE).join(', ')}`);
    return;
  }
  const staticTree = `product:${coreDir}`;
  const trees = BUNDLE_TREES[label];
  if (!trees) {
    fail(`label '${label}' 未登记 BUNDLE_TREES —— 新增平台必须同时声明它的 bundle 产物目录`);
    return;
  }
  const srs = expectedSrsCount(); // 读不出来会抛 InputError → 顶层转成一条可读的违反，不静默
  const rules = payloadAllowRules(label, coreDir, srs.count, releaseContract);

  /** @type {{rel:string, abs:string, from?:string}[]} */
  let items = [];
  let outOfScope = 0;
  let scopeLine;
  let enforceCounts;

  if (isStatic) {
    enforceCounts = false;
    items = staticPayloadItems(inventoryResources(coreDir)).map((item) => ({ ...item, tree: staticTree }));
    scopeLine = '静态清点：product.json 的公共资源与本平台内核递归展开';
  } else {
    enforceCounts = true;
    const rootDir = resolve(ROOT, root);
    if (!existsSync(rootDir)) {
      fail(
        `inventory 模式：--root 路径不存在：${rootDir} —— 清点无从进行（前置缺失判红，不跳过）。\n` +
          `  artifact 腿传 bundle 根（target/release/bundle，带 --target 时 target/<triple>/release/bundle）；\n` +
          `  windows 腿传 target/release（NSIS 无 bundle 侧副本 ⇒ staging 检查）。`
      );
      return;
    }
    if (!statSync(rootDir).isDirectory()) {
      fail(`inventory 模式：--root 指向的不是目录：${rootDir}`);
      return;
    }
    // Scan each shipped bundle format independently, excluding intermediate directories.
    const scopes =
      trees.length > 0
        ? trees.map((t) => ({ name: `bundle/${t}`, dir: join(rootDir, t), staging: false }))
        : [{ name: root, dir: rootDir, staging: true }];
    for (const scope of scopes) {
      if (!existsSync(scope.dir)) {
        fail(
          `inventory 模式：产物目录不存在：${scope.dir}\n` +
            `  期望它是 ${scope.name}（bundler 为 ${label} 铺出的产物树）。少一个形态也要红 —— ` +
            `「那个包里有没有夹带」在它缺席时不可判定，不是「没问题」。`
        );
        continue;
      }
      // 全枚举（复用 walk2；深度给足 —— deb 的 dashboard/assets 在 bundle/deb 下第 10 层）
      const all = walk2(scope.dir, [], 0, 24);
      rejectLocalExecutables(all);
      if (all.length === 0) {
        fail(`inventory 模式：${scope.dir} 下一个文件都没有 —— 空树不该判绿（白名单门在空目录上恒成立，那是假绿）`);
        continue;
      }
      // 资源根定位：出现 `_up_/` 段的那一层。一个都没有 ⇒ 红（布局漂移或 --root 传错，不静默跳过）。
      const roots = new Set();
      for (const p of all) {
        const segs = relative(scope.dir, p).replace(/\\/g, '/').split('/');
        const i = segs.indexOf('_up_');
        if (i >= 0) roots.add(segs.slice(0, i).join('/'));
      }
      if (roots.size !== 1) {
        fail(
          `inventory 模式：${scope.name} 里的资源载荷树应恰有 1 棵（含 \`_up_/\` 段的那一层），实为 ${roots.size} 棵` +
            `${roots.size > 0 ? `：${JSON.stringify([...roots])}` : ''}。\n` +
            `  bundler 把 \`../resources/x\` 铺成 \`_up_/resources/x\`。\n` +
            `  0 棵 ⇒ ① --root 不是 bundle 根 ② 该 bundle target 没铺资源 ③ 布局漂移；` +
            `>1 棵 ⇒ 混进了别的树（上一轮残留 / 中间 staging），此时「验的是哪一棵」不可判定。\n` +
            `  实际布局样本（前 40 条）：\n${layoutSample(scope.dir)}`
        );
        continue;
      }
      const resRoot = [...roots][0];
      const prefix = resRoot === '' ? '' : `${resRoot}/`;
      const treeId = scope.staging ? scope.name : `${scope.name}/${resRoot}`;
      let inScope = 0;
      for (const p of all) {
        const rel = relative(scope.dir, p).replace(/\\/g, '/');
        if (!rel.startsWith(prefix)) continue;
        const sub = rel.slice(prefix.length);
        // staging 口径（windows）：资源根就是 target/release 本身、与 cargo 产物混在一起 ⇒ 射程收到
        // `_up_/` 子树 + 产品清单里的非 `../` 条目落位的具体文件（紧接着单独补），其余算射程外。
        if (scope.staging && !sub.startsWith('_up_/')) continue;
        items.push({ rel: sub, abs: p, tree: treeId });
        inScope++;
      }
      if (scope.staging) {
        // 非 `../` 条目（如 `core-manifest.json`）落在资源根**同层**，上面被射程规则排除了，这里逐条补回：
        // 不补的话它们既不在射程内也没人验，而 core-manifest 缺失就是「运行期认不出随包核」。
        for (const entry of inventoryResources(coreDir)) {
          const rel = resourceRelpath(entry);
          if (rel.startsWith('_up_/')) continue;
          const abs = join(scope.dir, resRoot, rel);
          if (existsSync(abs) && statSync(abs).isFile()) {
            items.push({ rel, abs, tree: treeId });
            inScope++;
          } else {
            fail(`inventory 模式（staging）：产品资源 ${JSON.stringify(entry)} 应落位到 ${abs}，实际不存在 —— staging 没铺全`);
          }
        }
      }
      outOfScope += all.length - inScope;
    }
    scopeLine =
      trees.length > 0
        ? `产物清点：${rootDir} 下 ${scopes.map((s) => s.name).join(' + ')} 各一棵资源载荷树`
        : `**staging 检查（不是产物验证）**：${rootDir} 的 cargo staging 资源树。` +
          `NSIS 把资源从源路径直接编进 .exe，bundle 侧无副本可扫 ⇒ 「安装器内容是否含这些文件」在本仓无自动门。`;
  }

  // ── 对账：每个文件必须命中恰一条登记规则 ──
  //
  // 🔴 份数按**每棵资源树各自**算，不是全局汇总（同 payload 模式「每个 bundle target 各自命中」）：
  // linux 一次出 deb + appimage 两棵树，汇总口径下「deb 里 2 份内核 + appimage 里 0 份」= 2 份，
  // 与「各 1 份」在数上无法区分 —— 那正是「计数不等于位置」的原型。
  const resTrees = [...new Set([...(isStatic && releaseContract ? [staticTree] : []), ...items.map((it) => it.tree)])].sort();
  // 两段拼 key 用 U+001F（单元分隔符）而不是裸 NUL：源码里出现裸 NUL 字节会让 grep / ripgrep
  // 把整个文件判成 binary 而「找不到也不报错」地跳过——
  // 任何以 grep 为基础的仓库级审计会静默漏掉本文件（打包判据的单点）。
  const hitsOf = new Map(); // `${tree}\u001f${ruleId}` → items[]
  const keyOf = (tree, id) => `${tree}\u001f${id}`;
  for (const t of resTrees) for (const r of rules) hitsOf.set(keyOf(t, r.id), []);
  const unregistered = [];
  for (const it of items) {
    const r = rules.find((x) => x.re.test(it.rel));
    if (r) hitsOf.get(keyOf(it.tree, r.id)).push(it);
    else unregistered.push(it);
  }

  if (unregistered.length > 0) {
    const lines = unregistered
      .slice(0, 60)
      .map((it) => `      ${it.rel}${it.from ? `   ← 产品资源 ${JSON.stringify(it.from)}` : ''}   (${it.abs.replace(ROOT + '/', '')})`)
      .join('\n');
    fail(
      `包内容白名单：${unregistered.length} 个文件**未登记**（${scopeLine}）。\n` +
        `  白名单以外的文件一律红：包体是要分发给用户的，进去的每一个文件都得有人答得出「用户拿它干什么」。\n` +
        `  处理方式二选一：① 修改产品资源清单或生成步骤，移除多余文件；` +
        `② 确属交付内容 ⇒ 在 verify-packaging.mjs 的 payloadAllowRules() 里登记，**并写明为什么**。\n` +
        `  未登记清单（最多列 60 条，共 ${unregistered.length} 条）：\n${lines}` +
        (unregistered.length > 60 ? `\n      …… 另有 ${unregistered.length - 60} 条未列出` : '')
    );
  }

  if (enforceCounts || releaseContract) {
    for (const t of resTrees) {
      for (const r of rules) {
        if (!enforceCounts && !r.releaseMember) continue;
        const got = hitsOf.get(keyOf(t, r.id));
        if (got.length >= r.min && got.length <= r.max) continue;
        const want = r.min === r.max ? `恰 ${r.min}` : `${r.min}~${r.max === Infinity ? '不限' : r.max}`;
        const where =
          got.length === 0
            ? '（无 —— 该有的没有，正是白名单门单独跑会漏掉的那半边）'
            : JSON.stringify(got.slice(0, 12).map((g) => g.rel)) + (got.length > 12 ? ` …… 共 ${got.length} 条` : '');
        fail(
          `包内容清单：资源树 '${t || '(根)'}' 的登记项 '${r.id}' 应有 ${want} 份，实为 ${got.length} 份（${scopeLine}）。\n` +
            `  为什么它该在包里：${r.why}\n` +
            `  该树内命中的具体路径：${where}`
        );
      }
    }
  }

  if (errors.length !== errorsBefore) return; // 有违反就不打「成立」的 note

  const table = resTrees
    .map((t) => `${t || '(根)'}{${rules.map((r) => `${r.id}=${hitsOf.get(keyOf(t, r.id)).length}`).join(' ')}}`)
    .join('  ');
  note(
    `inventory：${label} → ${scopeLine}；清点 ${items.length} 个文件，全部命中登记表 [${table}]` +
      (enforceCounts
        ? `，且份数在登记区间内（.srs 份数真值 ${srs.count} 取自 ${srs.where}：\`${srs.slice}\`）`
        : `。⚠️ 本模式**只判「多余」方向**：源是工作树，helper 由 CI 现编现铺、内核 gitignore 不入库，` +
          `「份数够不够」在这里不可判定，由 payload / inventory --root 覆盖；发布合同成员仍逐项要求恰1份`) +
      (isStatic ? '' : `；射程外（bundler/cargo 自己铺的、不由 bundle.resources 决定）${outOfScope} 个文件未清点`)
  );
}

// ───────────────────────── 入口 ─────────────────────────
function argOf(flag) {
  const i = process.argv.indexOf(flag);
  return i >= 0 && i + 1 < process.argv.length ? process.argv[i + 1] : null;
}

const mode = process.argv[2];
rejectLocalDistribution(ROOT);
try {
  await runMode();
} catch (e) {
  // 输入侧读取失败：转成一条**可读的**违反，而不是把 `node:fs` / `JSON.parse` 裸栈甩进 CI 日志。
  // 退出码不变（仍走下面的 errors.length > 0 → exit 1），只是让人看得出哪个文件、哪条不变量因此断不了。
  if (e instanceof InputError) fail(e.message);
  else throw e;
}

async function runMode() {
  if (mode === 'confs') {
    try {
      const { verifyRetiredBrandSource } = await import('./retired-brand-source.mjs');
      verifyRetiredBrandSource(ROOT);
    } catch (error) { fail(error.message); return; }
  }
  const manifest = readJson(join(APP_CRATE, 'core-manifest.json'));
  let releaseContract;
  try { releaseContract = loadReleaseContract(ROOT, manifest); }
  catch (error) { fail(`Desktop release admission failed: ${error.message}`); return; }
switch (mode) {
  case 'confs':
    checkConfs(releaseContract);
    break;
  case 'payload': {
    // `--root` **必填，无默认值**：旧默认 `'target'` 会把整棵 target/ 树扫进来，
    // 命中的是 cargo build script 的 staging copy（`target/release/_up_/resources/`），
    // 与 bundler 是否铺进包无关 —— 正是本轮修掉的假绿。漏传一律硬失败，不回落到某个「差不多」的根。
    const root = argOf('--root');
    if (!root) {
      console.error(
        'payload 模式必须显式传 --root（bundle 根）：\n' +
          '  Linux/Windows: --root target/release/bundle\n' +
          '  macOS:         --root target/<triple>/release/bundle\n' +
          '  （windows 腿例外：NSIS 无 bundle 侧副本，传 target/release 作 staging 检查）'
      );
      process.exit(2);
    }
    checkPayload(argOf('--label'), root);
    break;
  }
  case 'assets':
    // `--names-only`：只跑命名口径（发布后那一遍喂的是同名空文件），见文件头。
    await checkAssets(argOf('--label'), argOf('--dir') ?? '.', process.argv.includes('--names-only'));
    break;
  case 'inventory': {
    // `--root` / `--static` **二选一必填**：漏传一律硬失败，不回落到某个「差不多」的根，也不静默跳过。
    // （白名单门在「什么都没扫到」时天然成立 ⇒ 前置缺失时的静默跳过就是一条恒绿的假门。）
    const root = argOf('--root');
    const isStatic = process.argv.includes('--static');
    if (!root && !isStatic) {
      console.error(
        'inventory 模式必须显式传 --root（产物/staging 清点）或 --static（静态推导清点）：\n' +
          '  Linux:         --label linux       --root target/release/bundle\n' +
          '  macOS:         --label macos-arm64 --root target/<triple>/release/bundle\n' +
          '  Windows:       --label windows     --root target/release   （NSIS 无 bundle 侧副本 ⇒ staging 检查）\n' +
          '  无产物的开发机: --label <label>     --static                （从产品资源清单静态推导）'
      );
      process.exit(2);
    }
    if (root && isStatic) {
      console.error('inventory 模式：--root 与 --static 互斥（一个清点产物、一个静态推导，混着传说不清验的是哪一个）');
      process.exit(2);
    }
    checkInventory(argOf('--label'), { root, isStatic }, releaseContract);
    break;
  }
  default:
    console.error(
      '用法: node scripts/verify-packaging.mjs <confs|payload|assets|inventory> [--label <label>] [--root <bundle 根>] [--dir <dir>] [--names-only] [--static]'
    );
    process.exit(2);
}
}

for (const n of notes) console.log(`ok: ${n}`);
if (errors.length > 0) {
  console.error(`\nFAILED: ${errors.length} 条打包不变量被违反：`);
  for (const e of errors) console.error(`  ✗ ${e}`);
  process.exit(1);
}
console.log(`ok: verify-packaging ${mode} 全部不变量成立。`);
