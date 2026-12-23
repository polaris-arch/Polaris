/**
 * gen-third-party-licenses.mjs — 生成随产物分发的第三方许可汇总。
 *
 * # 为什么需要
 *
 * `NOTICE` 覆盖的是**以子进程 / 二进制资源形式集成**的组件（sing-box、libcronet、面板、规则数据），
 * 那类属 mere aggregation。但 Tauri / React / 以及几百个 Rust crate 是**链进产物**的源码级依赖，
 * MIT / Apache-2.0 / BSD 这类许可要求随二进制附带许可与版权声明 —— 那部分此前无人登记。
 *
 * # 为什么自己写而不是装 cargo-about
 *
 * `cargo metadata` 与 node 标准库已经够用，装工具会给**每个构建者**多一个前置依赖。
 * 本脚本零第三方依赖。
 *
 * # 按许可文本去重
 *
 * 逐包铺开会得到几 MB 冗余，故按文本哈希分组，每份只出现一次。**去重比例不高是正常的**：
 * MIT 文本内嵌各自的版权行，而那行正是必须保留的归属 —— 565 个包对应 200+ 份互不相同的文本。
 *
 * # 取哪些包
 *
 * Rust：`cargo metadata` 的 resolve 图，从工作区各包出发**只走 normal 依赖**（跳过 dev 与 build）。
 * dev 依赖不进产物，build 依赖只在构建期跑、其产物不被链接。
 * 前端：`pnpm list --prod --depth Infinity` 的生产闭包（devDependencies 不进 Vite 产物）。
 * 不自己走 `node_modules`：pnpm 布局下传递依赖在 `.pnpm/` 里，顶层只有直接依赖的软链。
 * vendored：**手工登记**的 `VENDORED` 表 —— vendor 进仓、随产物分发、但两个包管理器都看不见的
 * 第三方资产（当前只有随包字体）。这类东西不列进来就是「分发了别人的作品却没附许可」。
 *
 * # 用法
 *
 *   node scripts/gen-third-party-licenses.mjs           # 写 THIRD-PARTY-LICENSES.md
 *   node scripts/gen-third-party-licenses.mjs --check    # 只校验已生成的是否最新（CI 用）
 *   node scripts/gen-third-party-licenses.mjs --audit-reuse <crate-dir> # 候选正文，JSON 到 stdout，不选许可/不生成清单
 */
import { execFileSync } from 'node:child_process';
import {
  closeSync, constants, existsSync, fstatSync, lstatSync, openSync, readFileSync,
  readdirSync, realpathSync, writeFileSync,
} from 'node:fs';
import { createHash } from 'node:crypto';
import { join, dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const OUT = join(ROOT, 'THIRD-PARTY-LICENSES.md');
const CHECK = process.argv.includes('--check');

const TOP_LEVEL_LICENSE = /^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)/i;
const REUSE_LICENSE_NAME = /^[A-Za-z0-9][A-Za-z0-9.-]*\.(?:txt|md)$/;
const normalizedLicense = (text) => text.replace(/\r\n?/g, '\n')
  .replace(/[^\S\n]+$/gm, '')
  .trim();

// Audit explicit, already-resolved crate directories without accepting a
// symlink to a different root. LICENSES is the only subdirectory considered.
function auditLicenseTexts(dir) {
  const root = resolve(dir);
  const seen = new Set();
  const texts = [];
  for (const [folder, prefix, namePattern] of [
    [root, '', TOP_LEVEL_LICENSE],
    [join(root, 'LICENSES'), 'LICENSES/', REUSE_LICENSE_NAME],
  ]) {
    let entries;
    try {
      if (realpathSync(folder) !== folder || !lstatSync(folder).isDirectory()) continue;
      entries = readdirSync(folder, { withFileTypes: true });
    } catch {
      continue;
    }
    const names = entries.filter((entry) => entry.isFile() && namePattern.test(entry.name))
      .map((entry) => entry.name).sort();
    for (const name of names) {
      let fd;
      try {
        const path = join(folder, name);
        const before = lstatSync(path);
        if (!before.isFile() || realpathSync(path) !== path) continue;
        fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
        const opened = fstatSync(fd);
        if (!opened.isFile() || opened.dev !== before.dev || opened.ino !== before.ino
            || realpathSync(path) !== path) continue;
        const text = normalizedLicense(readFileSync(fd, 'utf8'));
        if (!text || seen.has(text)) continue;
        seen.add(text);
        texts.push({ name: prefix + name, text });
      } catch {
        // Missing, unreadable, or linked candidates are not license evidence.
      } finally {
        if (fd !== undefined) closeSync(fd);
      }
    }
  }
  return texts;
}

/** 目录里像许可文件的那些（大小写与后缀都不统一，故按前缀匹配）。 */
export function licenseTexts(dir, { reuseAudit = false } = {}) {
  if (!dir || !existsSync(dir)) return [];
  if (reuseAudit) return auditLicenseTexts(dir);
  let names;
  try {
    names = readdirSync(dir);
  } catch {
    return [];
  }
  return names
    .filter((n) => TOP_LEVEL_LICENSE.test(n))
    .filter((n) => {
      try {
        return readFileSync(join(dir, n), 'utf8').length > 0;
      } catch {
        return false;
      }
    })
    .sort()
    // 换行与行尾空白归一化：部分许可文本是 CRLF，另一些行末带空格/NBSP；前者会让
    // 不同平台生成结果漂移，后者会让生成产物直接撞上 `git diff --check`。许可正文的行尾
    // 空白没有语义，统一剥离后再参与哈希和渲染，使产出跨平台且可提交。
    .map((n) => ({
      name: n,
      text: normalizedLicense(readFileSync(join(dir, n), 'utf8')),
    }));
}

function rustDeps() {
  const meta = JSON.parse(
    execFileSync('cargo', ['metadata', '--format-version', '1', '--all-features'], {
      cwd: ROOT,
      encoding: 'utf8',
      maxBuffer: 128 * 1024 * 1024,
    }),
  );
  const byId = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const workspace = new Set(meta.workspace_members);

  // 从工作区各包出发，只走 normal 依赖。dev 不进产物；build 依赖只在构建期跑。
  const seen = new Set();
  const queue = [...workspace];
  while (queue.length) {
    const id = queue.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    const node = nodes.get(id);
    if (!node) continue;
    for (const d of node.deps ?? []) {
      const kinds = (d.dep_kinds ?? []).map((k) => k.kind);
      // kind 为 null = normal。dev/build 一律跳过。
      if (!kinds.some((k) => k === null || k === undefined)) continue;
      queue.push(d.pkg);
    }
  }

  return [...seen]
    .filter((id) => !workspace.has(id))
    .map((id) => byId.get(id))
    .filter(Boolean)
    .map((p) => ({
      ecosystem: 'Rust',
      name: p.name,
      version: p.version,
      license: p.license ?? (p.license_file ? `见 ${p.license_file}` : '未声明'),
      repository: p.repository ?? '',
      texts: licenseTexts(p.manifest_path ? dirname(p.manifest_path) : null),
    }));
}

// Traverse every tree occurrence: pnpm may abbreviate one occurrence while another
// occurrence of the same instance contains additional dependency edges.
export function collectJsInstances(tree) {
  const found = new Map();
  const visited = new WeakSet();
  const walk = (node) => {
    if (!node || typeof node !== 'object' || visited.has(node)) return;
    visited.add(node);
    for (const [name, value] of Object.entries(node.dependencies ?? {})) {
      const key = JSON.stringify([name, value.version ?? '', value.path ?? '']);
      if (!found.has(key)) found.set(key, { name, value });
      walk(value);
    }
  };
  for (const project of Array.isArray(tree) ? tree : [tree]) walk(project);
  return [...found.values()];
}

function jsDeps() {
  // pnpm 布局：传递依赖住在 `node_modules/.pnpm/<name>@<ver>/node_modules/<name>`，顶层
  // `node_modules/<name>` 只有直接依赖的软链。按 `node_modules/<name>` 逐层找会**只捞到直接依赖**
  // （落地时踩过：555 个包里 npm 侧只出了 8 个）。让 pnpm 自己解析生产闭包，路径也由它给。
  let raw;
  try {
    raw = execFileSync('pnpm', ['list', '--prod', '--depth', 'Infinity', '--json'], {
      cwd: join(ROOT, 'ui'),
      encoding: 'utf8',
      maxBuffer: 64 * 1024 * 1024,
    });
  } catch (e) {
    console.error('pnpm list 失败 —— 前端依赖无法枚举，拒绝生成一份缺半边的清单');
    throw e;
  }
  const tree = JSON.parse(raw);
  return collectJsInstances(tree).map(({ name, value: v }) => {
    const dir = v.path ?? '';
    let p = {};
    const manifest = join(dir, 'package.json');
    // Without ui/node_modules pnpm still lists the lockfile closure, and every package would be
    // written (and accepted by --check) as 未声明; refuse instead.
    if (!existsSync(manifest)) {
      throw new Error(`${name}@${v.version ?? ''}: ${manifest} 不存在 —— 先在 ui/ 执行 pnpm install --frozen-lockfile`);
    }
    try {
      p = JSON.parse(readFileSync(manifest, 'utf8'));
    } catch {
      p = {};
    }
    return {
      ecosystem: 'npm',
      name,
      version: v.version ?? p.version ?? '',
      license: typeof p.license === 'string' ? p.license : (p.license?.type ?? '未声明'),
      repository: typeof p.repository === 'string' ? p.repository : (p.repository?.url ?? ''),
      texts: licenseTexts(dir),
    };
  });
}

/**
 * vendor 进仓、随产物分发、但 `cargo metadata` / `pnpm list` 都看不见的第三方资产。
 *
 * 只登记「哪个目录」，许可正文仍由 `licenseTexts()` 从该目录读，与 Rust / npm 走同一条路径 ——
 * 在这里手抄一遍正文，迟早和目录里那份对不上，而对不上的那一份正是要随产物分发的那份。
 *
 * `ui/src/assets/fonts/space-grotesk`：`--disp` 的首选族，由 `ui/src/styles/fonts.css` 的
 * `@font-face` 随包引用（契约 B / D-9，见
 * `~/docs/polaris/design/polaris-mobile-platform-evaluation-2026-08-29.md` §6.3.3）。
 * 上游 https://github.com/floriankarsten/space-grotesk 的 `fonts/woff2/SpaceGrotesk[wght].woff2`
 * 逐字节副本，版本取自字体 name 表 nameID 5（Version 2.000）。
 */
const VENDORED = [
  {
    ecosystem: 'vendored',
    name: 'Space Grotesk',
    version: '2.000',
    license: 'OFL-1.1',
    repository: 'https://github.com/floriankarsten/space-grotesk',
    dir: 'ui/src/assets/fonts/space-grotesk',
  },
];

function vendoredAssets() {
  return VENDORED.map((v) => {
    const texts = licenseTexts(join(ROOT, v.dir));
    // 登记在册却没有正文，比压根不登记更糟：清单看上去合规，分发出去的却是一份没有许可的作品。
    if (!texts.length) {
      console.error(`缺 ${v.dir} 下的许可文本（LICENSE* / COPYING* / NOTICE*）—— ${v.name} 无法合规分发`);
      process.exit(1);
    }
    return { ...v, texts };
  });
}

export function render(pkgs) {
  const sorted = pkgs.sort((a, b) =>
    a.ecosystem === b.ecosystem ? a.name.localeCompare(b.name) : a.ecosystem.localeCompare(b.ecosystem),
  );

  // 按「许可文本」分组：绝大多数包共用逐字相同的 MIT / Apache 文本。
  const groups = new Map();
  const noText = [];
  for (const p of sorted) {
    if (!p.texts.length) {
      noText.push(p);
      continue;
    }
    const key = createHash('sha256')
      .update(p.texts.map((t) => t.text).join('\n---\n'))
      .digest('hex');
    if (!groups.has(key)) groups.set(key, { texts: p.texts, pkgs: [] });
    groups.get(key).pkgs.push(p);
  }

  const lines = [
    '# 第三方许可',
    '',
    '本文件登记**链进 Polaris 产物**的源码级依赖及其许可，随二进制一同分发。',
    '',
    '以子进程 / 二进制资源形式集成的组件（sing-box、libcronet、面板 UI、规则数据）属 mere aggregation，',
    '登记在 `NOTICE`，不在此列。',
    '',
    'vendor 进仓、随产物分发、但不由包管理器管理的第三方资产（如随包字体）生态列标 `vendored`。',
    '',
    `本文件由 \`scripts/gen-third-party-licenses.mjs\` 生成，请勿手改。共 ${sorted.length} 个包，`,
    `${groups.size} 份互不相同的许可文本（多数包共用逐字相同的文本，故按文本分组，每份只出现一次）。`,
    '',
    '## 清单',
    '',
    '| 包 | 版本 | 生态 | 许可 |',
    '|---|---|---|---|',
    ...sorted.map((p) => `| ${p.name} | ${p.version} | ${p.ecosystem} | ${p.license} |`),
    '',
  ];

  if (noText.length) {
    lines.push(
      '### 未随包附带许可文本',
      '',
      '以下包的源码目录里没有 LICENSE / COPYING 文件，许可以其清单声明（上表「许可」列）为准：',
      '',
      ...noText.map((p) => `- ${p.name} ${p.version} — ${p.license}`),
      '',
    );
  }

  lines.push('## 许可文本', '');
  let i = 0;
  for (const g of groups.values()) {
    i += 1;
    lines.push(
      `### ${i}. 适用于 ${g.pkgs.length} 个包`,
      '',
      '<details><summary>包清单</summary>',
      '',
      ...g.pkgs.map((p) => `- ${p.name} ${p.version}${p.repository ? ` — ${p.repository}` : ''}`),
      '',
      '</details>',
      '',
    );
    for (const t of g.texts) {
      lines.push('```text', t.text, '```', '');
    }
  }
  return lines.join('\n');
}

function main() {
const args = process.argv.slice(2);
if (args.includes('--audit-reuse')) {
  if (args.length !== 2 || args[0] !== '--audit-reuse' || !args[1] || args[1].startsWith('-')) {
    throw new Error('Usage: node scripts/gen-third-party-licenses.mjs --audit-reuse <crate-dir>');
  }
  // A read-only candidate inventory, independent of the shipped graph/markdown.
  console.log(JSON.stringify(licenseTexts(args[1], { reuseAudit: true }), null, 2));
  return;
}
const content = render([...rustDeps(), ...jsDeps(), ...vendoredAssets()]);

if (CHECK) {
  if (!existsSync(OUT)) {
    console.error(`缺 ${OUT} —— 跑 \`node scripts/gen-third-party-licenses.mjs\` 生成`);
    process.exit(1);
  }
  if (readFileSync(OUT, 'utf8') !== content) {
    console.error('THIRD-PARTY-LICENSES.md 与当前依赖不一致 —— 依赖变了却没重新生成');
    process.exit(1);
  }
  console.log('ok: 第三方许可清单与当前依赖一致');
} else {
  writeFileSync(OUT, content);
  const kb = (Buffer.byteLength(content) / 1024).toFixed(0);
  console.log(`ok: ${OUT} 已生成（${kb}KB）`);
}

}
if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
