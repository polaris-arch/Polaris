/**
 * Rust 初始化/eval 脚本与 TypeScript 间的 boot-global 契约。
 *
 * 这不是逐个字符串钉锚：先自动盘点 production Rust 字符串与 production TS 代码里的
 * `__POLARIS_*__`，再要求全集与显式 typed registry 相等；registry 负责记录方向与 owner，自动 inventory
 * 负责让新增/搬走任一全局先转红并要求裁定，二者缺一不可。
 */
import { describe, expect, it } from 'vitest';
import { IS_TEST_ONLY_MODULE } from '@/contracts/test-only-modules';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { productionRsFilesUnder } from './rust-source.test-support';
import { rustStringLiterals } from './rust-js.test-support';

const REPO = fileURLToPath(new URL('../../..', import.meta.url));
const UI_SRC = join(REPO, 'ui', 'src');
const GLOBAL = /__POLARIS_[A-Z0-9_]+__/g;

type ContractKind =
  | 'rust-seed-to-ts-read'
  | 'rust-raw-self-consume'
  | 'ts-callback-to-rust-call';

interface BootGlobalContract {
  name: `__POLARIS_${string}__`;
  kind: ContractKind;
}

const BOOT_GLOBALS = [
  { name: '__POLARIS_SYSTEM_LANGUAGES__', kind: 'rust-seed-to-ts-read' },
  { name: '__POLARIS_INITIAL_THEME__', kind: 'rust-seed-to-ts-read' },
  { name: '__POLARIS_PREVIOUS_PROFILE__', kind: 'rust-seed-to-ts-read' },
  { name: '__POLARIS_TRAY_SCREEN__', kind: 'rust-seed-to-ts-read' },
  { name: '__POLARIS_TRAY_GENERATION__', kind: 'rust-seed-to-ts-read' },
  { name: '__POLARIS_TRAY_OS__', kind: 'rust-seed-to-ts-read' },
  { name: '__POLARIS_UPDATE_POPUP_INITIAL__', kind: 'rust-seed-to-ts-read' },
  { name: '__POLARIS_TRAY_EDGE__', kind: 'rust-raw-self-consume' },
  { name: '__POLARIS_SET_TRAY_EDGE__', kind: 'rust-raw-self-consume' },
  { name: '__POLARIS_NATIVE_HOVER__', kind: 'ts-callback-to-rust-call' },
  // 托盘每次展开时宿主叫 renderer 重量窗高（`show_ready_overlay` 的 eval 桥）。与上面那条同型：
  // owner 在 TS，Rust 只调不赋 —— 这也正是「不新开 IPC 通道」的代价面，登记在册才有人守。
  { name: '__POLARIS_TRAY_REMEASURE__', kind: 'ts-callback-to-rust-call' },
] as const satisfies readonly BootGlobalContract[];

interface Source {
  rel: string;
  code: string;
}

interface Usage {
  rustAssignments: string[];
  rustReads: string[];
  rustCalls: string[];
  tsAssignments: string[];
  tsReads: string[];
  tsCalls: string[];
  tsDeclarations: string[];
}

function collectTs(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir).sort()) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) collectTs(full, out);
    // 共享谓词（`contracts/test-only-modules.ts` 头注：三道门需要同一个概念，不许各留一份拷贝）。
    // `.test-support.` 同样不进产物，且产品代码不许 import 它们（`i18n-coverage` G0-b 锁着）——
    // 把它们留在产品面上，判据会被别的判据的**锚文本**喂饱（2026-09-06 在 app-wiring ⑩/⑫ 实测过一次假绿）。
    else if (/\.tsx?$/.test(entry) && !IS_TEST_ONLY_MODULE.test(entry)) out.push(full);
  }
  return out;
}

/** 保留代码位置、抹掉注释与字符串内容；boot global 必须以属性访问出现，不应靠字符串反射。 */
function tsCode(src: string): string {
  let out = '';
  let i = 0;
  while (i < src.length) {
    if (src.startsWith('//', i)) {
      const end = src.indexOf('\n', i + 2);
      if (end < 0) return out;
      out += ' '.repeat(end - i) + '\n';
      i = end + 1;
      continue;
    }
    if (src.startsWith('/*', i)) {
      const end = src.indexOf('*/', i + 2);
      if (end < 0) throw new Error('[boot-global] TS block comment 未闭合');
      const body = src.slice(i, end + 2);
      out += body.replace(/[^\n]/g, ' ');
      i = end + 2;
      continue;
    }
    if (src[i] === "'" || src[i] === '"' || src[i] === '`') {
      const quote = src[i];
      out += ' ';
      i++;
      let escaped = false;
      while (i < src.length) {
        const ch = src[i++];
        out += ch === '\n' ? '\n' : ' ';
        if (escaped) escaped = false;
        else if (ch === '\\') escaped = true;
        else if (ch === quote || (ch === '\n' && quote !== '`')) break;
      }
      continue;
    }
    out += src[i++];
  }
  return out;
}

const TS_SOURCES: Source[] = collectTs(UI_SRC).map((file) => ({
  rel: relative(REPO, file).split(sep).join('/'),
  code: tsCode(readFileSync(file, 'utf8')),
}));

const RUST_SOURCES: Source[] = [
  ...productionRsFilesUnder('src-tauri/src'),
  ...productionRsFilesUnder('crates/updater/src'),
].map((file) => {
  const raw = readFileSync(file, 'utf8');
  return {
    rel: relative(REPO, file).split(sep).join('/'),
    code: rustStringLiterals(raw).join('\n'),
  };
});

function classify(sources: Source[], side: 'rust' | 'ts', usage: Map<string, Usage>): void {
  for (const source of sources) {
    for (const match of source.code.matchAll(GLOBAL)) {
      const name = match[0];
      const row = usage.get(name) ?? {
        rustAssignments: [],
        rustReads: [],
        rustCalls: [],
        tsAssignments: [],
        tsReads: [],
        tsCalls: [],
        tsDeclarations: [],
      };
      usage.set(name, row);
      const before = source.code.slice(Math.max(0, match.index! - 16), match.index!);
      const after = source.code.slice(match.index! + name.length).trimStart();
      const at = `${source.rel}:${source.code.slice(0, match.index).split('\n').length}`;
      if (side === 'ts' && /delete\s+window\.$/.test(before)) continue;
      if (/^=(?!=)/.test(after)) row[side === 'rust' ? 'rustAssignments' : 'tsAssignments'].push(at);
      else if (/^(?:\?\.)?\(/.test(after)) row[side === 'rust' ? 'rustCalls' : 'tsCalls'].push(at);
      else row[side === 'rust' ? 'rustReads' : 'tsReads'].push(at);
    }
  }
}

const usage = new Map<string, Usage>();
classify(RUST_SOURCES, 'rust', usage);
classify(TS_SOURCES, 'ts', usage);

for (const source of TS_SOURCES) {
  for (const match of source.code.matchAll(/(__POLARIS_[A-Z0-9_]+__)\?\s*:/g)) {
    const row = usage.get(match[1]);
    if (!row) throw new Error(`[boot-global] 只有声明没有使用：${match[1]}`);
    row.tsDeclarations.push(source.rel);
  }
}

describe('boot-global production inventory 与 typed registry 一致', () => {
  it('全量自动盘点：新增/删除/改名必须先裁定契约方向', () => {
    expect([...usage.keys()].sort()).toEqual(BOOT_GLOBALS.map((row) => row.name).sort());
  });

  it('Rust 首帧注入均有 TS 类型声明和真实读取，且 TS 不反向覆写', () => {
    const seeds = BOOT_GLOBALS.filter((row) => row.kind === 'rust-seed-to-ts-read');
    for (const { name } of seeds) {
      const row = usage.get(name)!;
      expect(row.rustAssignments, `${name} 缺 Rust 注入`).not.toEqual([]);
      expect(row.tsReads, `${name} 缺 TS 消费`).not.toEqual([]);
      expect(row.tsDeclarations, `${name} 缺 Window 类型声明`).not.toEqual([]);
      expect(row.tsAssignments, `${name} 是 Rust 单向种子，不得由 TS 抢 owner`).toEqual([]);
    }
  });

  it('Rust raw self-consume 全局在同一注入面内同时有赋值与消费', () => {
    for (const { name } of BOOT_GLOBALS.filter((row) => row.kind === 'rust-raw-self-consume')) {
      const row = usage.get(name)!;
      expect(row.rustAssignments, `${name} 缺 raw-JS 定义`).not.toEqual([]);
      expect(
        [...row.rustReads, ...row.rustCalls],
        `${name} 定义后无人消费`,
      ).not.toEqual([]);
      expect([...row.tsAssignments, ...row.tsReads, ...row.tsCalls]).toEqual([]);
    }
  });

  it('TS callback 由 TS 定义并声明类型，Rust eval 只调用、不反向赋值', () => {
    for (const { name } of BOOT_GLOBALS.filter((row) => row.kind === 'ts-callback-to-rust-call')) {
      const row = usage.get(name)!;
      expect(row.tsAssignments, `${name} 缺 TS callback 装配`).not.toEqual([]);
      expect(row.tsDeclarations, `${name} 缺 Window callback 类型`).not.toEqual([]);
      expect(row.rustCalls, `${name} 缺 Rust eval 调用`).not.toEqual([]);
      expect(row.rustAssignments, `${name} 的 owner 应在 TS`).toEqual([]);
    }
  });
});
