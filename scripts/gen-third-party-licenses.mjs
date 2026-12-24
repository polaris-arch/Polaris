/**
 * gen-third-party-licenses.mjs — 生成随产物分发的第三方许可汇总。
 *
 * 原生应用的源码依赖由 Cargo 解析。按正式目标的 normal 边取并集，
 * 同名不同版本分别登记。旧浏览器对照工程、构建工具和测试不随应用分发。
 * Core、面板等独立资源仍由 NOTICE 登记。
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
import { join, dirname, resolve, sep } from 'node:path';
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
  const cargo = (...args) => execFileSync('cargo', [...args, '--locked'], {
    cwd: ROOT, encoding: 'utf8', maxBuffer: 128 * 1024 * 1024,
  });
  // Metadata alone also enables test-only backends through feature unification.
  const tree = cargo('tree', '--workspace', '--target', 'all', '--edges', 'normal', '--prefix', 'none');
  const linked = new Set(tree.split('\n').filter(Boolean).map(line => line.split(' ', 2).join(' ')));
  const { packages } = JSON.parse(cargo('metadata', '--format-version', '1'));
  const vendor = join(ROOT, 'vendor') + sep;
  return packages
    .filter(p => (p.source || p.manifest_path.startsWith(vendor)) && linked.has(`${p.name} v${p.version}`))
    .map(p => ({
      ecosystem: 'Rust',
      name: p.name,
      version: p.version,
      license: p.license ?? (p.license_file ? `见 ${p.license_file}` : '未声明'),
      repository: p.repository ?? '',
      // Slint publishes alternative terms under LICENSES. Include their text
      // without choosing a distribution license on the user's behalf.
      texts: licenseTexts(dirname(p.manifest_path), { reuseAudit: true }),
    }));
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
    '本文件登记编入 Polaris 的源码依赖、字体和对应许可，随应用一同分发。',
    '',
    '以子进程 / 二进制资源形式集成的组件（sing-box、libcronet、面板 UI、规则数据）属 mere aggregation，',
    '登记在 `NOTICE`，不在此列。',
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
const content = render([...rustDeps(), {
  ecosystem: 'Typeface',
  name: 'Space Grotesk',
  version: '2.000',
  license: 'OFL-1.1',
  repository: 'https://github.com/floriankarsten/space-grotesk',
  texts: licenseTexts(join(ROOT, 'assets/branding/space-grotesk')),
}]);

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
