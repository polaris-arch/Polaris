/**
 * 自动选择合同的跨语言对拍：`auto-select.ts` 里的取值表 ⇄ 后端 `runtime/auto_select.rs` 实际
 * 发出的串；意图键的形状 ⇄ 存储层的规范形；命令名与事件名 ⇄ 后端注册的那一份。
 *
 * 两侧任一侧加、减、改一个取值而另一侧不动，界面会对着一个不认识的原因显示空白，或者对着一个
 * 再也不会出现的原因留着文案。这里逐字对拍，改一侧即红。
 */
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { parse } from '@babel/parser';
import { IPC_CHANNELS } from '../domain/ipc-channels';
import {
  AUTO_SELECT_CAUSES,
  AUTO_SELECT_COMMIT_FAILED_REASONS,
  AUTO_SELECT_ERROR_CODES,
  AUTO_SELECT_HOLD_REASONS,
  AUTO_SELECT_LACKING,
  AUTO_SELECT_MODES,
  AUTO_SELECT_NO_DATA_REASONS,
  AUTO_SELECT_NOT_EVALUATED_REASONS,
} from './auto-select';
import { moduleSource } from './rust-source.test-support';

const RUST = moduleSource('src-tauri/src/runtime/auto_select');

/** `impl <name> { … fn as_str … }` 里各臂给出的串，按源码顺序。 */
function asStrValues(name: string): string[] {
  const start = RUST.indexOf(`impl ${name} {`);
  if (start < 0) throw new Error(`找不到 impl ${name}：取材锚点失效`);
  const body = RUST.slice(start, RUST.indexOf('\n}\n', start));
  const arms = [...body.matchAll(/=> "([A-Za-z]+)"/g)].map((match) => match[1]);
  if (arms.length === 0) throw new Error(`impl ${name} 里一个取值都没抠到`);
  return arms;
}

describe('自动选择合同与后端一致', () => {
  it('未评估的原因 = 闸门的全部取值，去掉两个不以原因出现的', () => {
    // `manual` 是模式，不是原因；`waitingFirstRound` 单独成一个模式。`notYetEvaluated` 由状态
    // 投影给出（意图刚写入、还没有评估过），不是闸门。
    const gates = asStrValues('Gate').filter(
      (gate) => gate !== 'manual' && gate !== 'waitingFirstRound',
    );
    expect([...gates, 'notYetEvaluated'].sort()).toEqual(
      [...AUTO_SELECT_NOT_EVALUATED_REASONS].sort(),
    );
    expect(RUST).toContain('Some("notYetEvaluated")');
  });

  it('已选定之下不换的原因 = Hold 自己给出的取值，去掉两个单独成模式的', () => {
    const holds = asStrValues('Hold').filter(
      (hold) => !['noCandidates', 'needsRestart'].includes(hold),
    );
    expect(holds.sort()).toEqual([...AUTO_SELECT_HOLD_REASONS].sort());
  });

  it('没有数据的原因 = 当前出口没有结果的各子类 + 周期测速被挡住的各原因', () => {
    expect([...asStrValues('NoResult'), ...asStrValues('Starved')].sort()).toEqual(
      [...AUTO_SELECT_NO_DATA_REASONS].sort(),
    );
  });

  it('提交失败的原因 = 没换成的各原因 + 等待重试', () => {
    expect([...asStrValues('CommitFailure'), 'retryPending'].sort()).toEqual(
      [...AUTO_SELECT_COMMIT_FAILED_REASONS].sort(),
    );
    expect(RUST).toContain('Some("retryPending")');
  });

  it('换点原因、欠缺项逐字相同', () => {
    expect(asStrValues('Cause').sort()).toEqual([...AUTO_SELECT_CAUSES].sort());
    expect(asStrValues('Lacking').sort()).toEqual([...AUTO_SELECT_LACKING].sort());
  });

  it('模式的每个取值都在状态投影里出现，投影给出的模式也都在表里', () => {
    const projection = RUST.slice(RUST.indexOf('pub(crate) fn project_status('));
    for (const mode of AUTO_SELECT_MODES) {
      expect(projection, mode).toContain(`"${mode}"`);
    }
    // 反向：「模式, 原因」那个 match 里每个二元组的第一项。
    const table = projection.slice(projection.indexOf('let (mode, reason) = match &decision {'));
    const emitted = new Set(
      [...table.slice(0, table.indexOf('\n    };')).matchAll(/\("([A-Za-z]+)",\s*(?:Some|None)/g)].map(
        (match) => match[1],
      ),
    );
    emitted.add('manual');
    expect([...emitted].sort()).toEqual([...AUTO_SELECT_MODES].sort());
  });

  it('被拒的稳定码逐字相同', () => {
    const server = moduleSource('src-tauri/src/commands/server');
    const native = moduleSource('src-tauri/src/runtime/proxy/native_auto');
    const codes = [...(server + native).matchAll(/"(AUTO_SELECT_[A-Z_]+)"/g)].map((match) => match[1]);
    expect([...new Set(codes)].sort()).toEqual([...AUTO_SELECT_ERROR_CODES].sort());
  });

  it('命令名与事件名在后端都有注册', () => {
    const lib = readFileSync(
      fileURLToPath(new URL('../../../src-tauri/src/lib.rs', import.meta.url)),
      'utf8',
    );
    const server = moduleSource('src-tauri/src/commands/server');
    for (const command of [
      IPC_CHANNELS.AUTO_SELECT_ENABLE,
      IPC_CHANNELS.AUTO_SELECT_SET_ENABLED,
      IPC_CHANNELS.AUTO_SELECT_DISABLE,
      IPC_CHANNELS.AUTO_SELECT_SWITCH_NOW,
      IPC_CHANNELS.AUTO_SELECT_STATUS,
    ]) {
      expect(lib, command).toMatch(new RegExp(`\\n\\s+${command},\\n`));
      expect(server, command).toMatch(new RegExp(`pub (async )?fn ${command}\\(`));
    }
    const events = moduleSource('src-tauri/src/events');
    expect(events).toContain(
      `pub const EVENT_AUTO_SELECT_STATUS: &str = "${IPC_CHANNELS.EVENT_AUTO_SELECT_STATUS}";`,
    );
  });
});

/**
 * 界面写选择意图的位置：意图只由后端在 `api.server.switch` 等命令里写，界面一处都不许写，
 * 也不许绕过封装直接调意图命令。
 */
describe('界面写出口与意图的位置逐处登记', () => {
  const SRC = fileURLToPath(new URL('..', import.meta.url));
  const pendingSummary = 'components/layout/pending-bar-logic.ts';
  function sources(dir: string, out: string[] = []): string[] {
    for (const entry of readdirSync(dir).sort()) {
      const full = join(dir, entry);
      if (statSync(full).isDirectory()) sources(full, out);
      else if (/\.tsx?$/.test(entry) && !/\.(test|spec)\.|test-support|\.fixture\./.test(entry)) {
        out.push(full);
      }
    }
    return out;
  }

  /** Parse object construction and mutation targets; type declarations and destructuring reads do not write.
   * The compiler package exposes no AST API, so the parser is a test-only dependency.
   */
  function writes(source: string, tsx = false, field = 'selectedServerId', allowPendingIntentLabel = false): number {
    const ast = parse(source, { sourceType: 'module', plugins: tsx ? ['typescript', 'jsx'] : ['typescript'] });
    const labels = allowPendingIntentLabel && field === 'selectionIntent'
      ? ast.program.body.flatMap(statement => statement.type === 'VariableDeclaration' && statement.kind === 'const'
        ? statement.declarations : []).find(declaration => declaration.id.type === 'Identifier'
        && declaration.id.name === 'PENDING_FIELD_LABELS' && declaration.init?.type === 'ObjectExpression')
      : undefined;
    let count = 0;
    let labelCount = 0;
    function named(key: Record<string, unknown>, computed: unknown): boolean {
      if (['TSAsExpression', 'TSTypeAssertion', 'TSNonNullExpression'].includes(String(key.type))) return named(key.expression as Record<string, unknown>, computed);
      if (key.type === 'TemplateLiteral' && (key.expressions as unknown[]).length === 0) {
        const value = ((key.quasis as Record<string, unknown>[])[0].value as Record<string, unknown>);
        return (value.cooked ?? value.raw) === field;
      }
      return (!computed && key.type === 'Identifier' && key.name === field)
        || (key.type === 'StringLiteral' && key.value === field);
    }
    function target(value: unknown): number {
      if (!value || typeof value !== 'object') return 0;
      const node = value as Record<string, unknown>;
      switch (node.type) {
        case 'MemberExpression':
        case 'OptionalMemberExpression':
          return Number(named(node.property as Record<string, unknown>, node.computed));
        case 'ObjectPattern':
          return (node.properties as Record<string, unknown>[]).reduce((n, property) => n + target(property.type === 'RestElement' ? property.argument : property.value), 0);
        case 'ArrayPattern':
          return (node.elements as unknown[]).reduce<number>((n, element) => n + target(element), 0);
        case 'AssignmentPattern': return target(node.left);
        case 'RestElement': return target(node.argument);
        case 'TSAsExpression':
        case 'TSTypeAssertion':
        case 'TSNonNullExpression': return target(node.expression);
        default: return 0;
      }
    }
    function visit(value: unknown, parent?: Record<string, unknown>) {
      if (Array.isArray(value)) { for (const child of value) visit(child, parent); return; }
      if (!value || typeof value !== 'object') return;
      const node = value as Record<string, unknown>;
      if (typeof node.type !== 'string') return;
      if ((node.type === 'ObjectProperty' || node.type === 'ObjectMethod') && parent?.type === 'ObjectExpression') {
        const key = node.key as Record<string, unknown>;
        const value = node.value as Record<string, unknown> | undefined;
        if (named(key, node.computed)) {
          if (Object.is(parent, labels?.init) && key.type === 'Identifier' && value?.type === 'StringLiteral'
            && value.value === 'autoSelect.choose') labelCount += 1;
          else count += 1;
        }
      }
      if (labels && node.type === 'Identifier' && node.name === 'PENDING_FIELD_LABELS' && !Object.is(node, labels.id)) {
        const property = parent?.property as Record<string, unknown> | undefined;
        const change = property?.object as Record<string, unknown> | undefined;
        const field = property?.property as Record<string, unknown> | undefined;
        // This table is only indexed by the backend's changed-field name for display.
        if (!(parent?.type === 'MemberExpression' && parent.computed && parent.object === node
          && property?.type === 'MemberExpression' && !property.computed
          && change?.type === 'Identifier' && change.name === 'change'
          && field?.type === 'Identifier' && field.name === 'field')) count += 1;
      }
      if (node.type === 'AssignmentExpression' || node.type === 'ForInStatement' || node.type === 'ForOfStatement') count += target(node.left);
      if (node.type === 'UpdateExpression' || (node.type === 'UnaryExpression' && node.operator === 'delete')) count += target(node.argument);
      for (const child of Object.values(node)) visit(child, node);
    }
    visit(ast);
    return count + Math.max(0, labelCount - 1);
  }

  it('分类器认得出写与读', () => {
    expect(writes('const next = { ...cfg, selectedServerId: fallback ?? DIRECT };')).toBe(1);
    expect(writes("patch({ selectedServerId: 'n1' })")).toBe(1);
    expect(writes('interface X { selectedServerId: string | null; }')).toBe(0);
    expect(writes('set({ selectedServerId: config.selectedServerId })')).toBe(1);
    expect(writes('patch({ ...cfg, selectedServerId })')).toBe(1);
    expect(writes('const { selectedServerId } = cfg;')).toBe(0);
    expect(writes('patch({ ["selectedServerId"]: next })')).toBe(1);
    expect(writes('const text = "{ selectedServerId: 1 }";')).toBe(0);
    expect(writes('const node = <View selectedServerId={selectedServerId} />;', true)).toBe(0);
    expect(writes('// { selectedServerId: 1 }')).toBe(0);
    for (const field of ['selectedServerId', 'selectionIntent']) {
      for (const code of [`cfg.${field} = next;`, `cfg.${field} ??= next;`, `delete cfg.${field};`, `cfg["${field}"] = next;`, `({ value: cfg.${field} } = next);`, `cfg.${field}++;`, `save({ ${field} });`, `save({ ["${field}"]: next });`]) {
        expect(writes(code, false, field), code).toBe(1);
      }
      expect(writes(`delete cfg[\`${field}\`];`, false, field)).toBe(1);
      expect(writes(`save({ ["${field}" as const]: next });`, false, field)).toBe(1);
      expect(writes(`save({ get ${field}() { return next; } });`, false, field)).toBe(1);
      for (const code of [`const value = cfg.${field};`, `const { ${field} } = cfg;`, `interface Config { ${field}: string; }`]) expect(writes(code, false, field), code).toBe(0);
    }
    const displayLabel = "const PENDING_FIELD_LABELS = { selectionIntent: 'autoSelect.choose' }; t(PENDING_FIELD_LABELS[change.field]);";
    expect(writes(displayLabel, false, 'selectionIntent')).toBe(1);
    expect(writes(displayLabel, false, 'selectionIntent', true)).toBe(0);
    for (const mutation of [
      displayLabel.replace("'autoSelect.choose'", 'getEffectiveConfig().selectionIntent'),
      displayLabel.replace("selectionIntent: 'autoSelect.choose'", "selectionIntent: 'autoSelect.choose', selectionIntent: 'autoSelect.choose'"),
      displayLabel + ' state.selectionIntent = next;',
      displayLabel + ' save({ ...PENDING_FIELD_LABELS });',
    ]) expect(writes(mutation, false, 'selectionIntent', true), mutation).toBeGreaterThan(0);
  });

  it('界面不写选择意图，也不绕过封装直接调意图命令', () => {
    for (const file of sources(SRC)) {
      const relative = file.slice(SRC.length).replace(/\\/g, '/');
      const code = readFileSync(file, 'utf8')
        .replace(/\/\*[\s\S]*?\*\//g, '')
        .replace(/^\s*\/\/.*$/gm, '');
      expect(writes(code, file.endsWith('.tsx'), 'selectionIntent', relative === pendingSummary), relative).toBe(0);
      if (relative !== 'ipc/api/servers.ts' && relative !== 'domain/ipc-channels.ts') {
        expect(code, relative).not.toMatch(/AUTO_SELECT_(ENABLE|SWITCH_NOW|STATUS)\b/);
      }
    }
  });
});
