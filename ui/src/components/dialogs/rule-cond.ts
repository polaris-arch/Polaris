/**
 * 规则弹窗「匹配条件」草稿的纯判据 —— 多值拆分、测试匹配。
 *
 * 为什么抽出组件：本仓 vitest 是 **node 环境无 jsdom**（`vite.config.ts` 的 `test.environment`），
 * 判据留在 `.tsx` 里等于没有门（同 `rule-set-pick.ts` / `csel-logic.ts` / `app-policy-logic.ts` 的
 * 先例）。本文件与它们同层同目录，不是新抽象层，只是把已有的行内表达式挪到可断言的位置。
 *
 * 逐类型的语义**一条都不在这里**：域名/IP 的命中判据在 `domain/rules.ts` 的描述符 `test` 字段上。
 * 本文件只负责「怎么组合」（AND/OR、适用性过滤），故新增第 16 个类型不会碰它。
 */
import type { InstalledApp, RuleType, RuleResourceListItem, SystemProcessInfo } from '@/contracts/types';
import { RULE_TYPES, validateRuleValue } from '@/domain/rules';
import { isIpLiteral, cidrsOverlap } from '@/domain/ip-cidr';
import { rulesApi } from '@/ipc/api/rules';
import { geoTagOf } from '@/domain/rule-resource-refs';
import { ruleSetRef } from './rule-set-pick';

/** 手填文本与已有值分开，保留进程名、路径和规则集地址中的逗号。 */
export interface Cond {
  t: RuleType;
  v: string;
  originalValues?: string[];
}

/** 逗号 / 换行分隔多值（原型 splitVals :3904）：拆分 → trim → 去空。 */
export const splitVals = (v: string): string[] =>
  String(v ?? '')
    .split(/[,\n]/)
    .map((s) => s.trim())
    .filter(Boolean);

// 进程名、完整路径和正则可含逗号，按表单提示逐行编辑。
const onePerLine = (type: RuleType) => type === 'domainRegex' || RULE_TYPES[type].category === 'process';

export function parseConditionValues(type: RuleType, value: string): string[] {
  if (type === 'ruleSet') {
    // A comma may be part of an existing URL. Only local references accept CSV.
    return value.split(/\r?\n/).flatMap(line => /^https?:\/\//i.test(line.trim()) ? [line.trim()] : splitVals(line));
  }
  return onePerLine(type) ? value.split(/\r?\n/).map(s => s.trim()).filter(Boolean) : splitVals(value);
}

export const formatConditionValues = (type: RuleType, values: readonly string[]): string =>
  values.join(onePerLine(type) || type === 'ruleSet' ? '\n' : ', ');

export function conditionDraft(type: RuleType, values: string[]): Cond {
  const v = formatConditionValues(type, values);
  return RULE_TYPES[type].category === 'process' || type === 'ruleSet'
    ? { t: type, v, originalValues: values }
    : { t: type, v };
}

export function conditionValues({ t, v, originalValues }: Cond): string[] {
  return originalValues ?? parseConditionValues(t, v);
}

// ─────────────────────────────────────────────────────────────────────────────
// 草稿编辑（类型切换 / 勾选）
// ─────────────────────────────────────────────────────────────────────────────

/**
 * 切换某个条件的类型 —— **一律清空值**，可枚举类型的勾选态随之归零。
 *
 * 判据是 `(类型, 值)` 的**原子性**，不是「顺手清一下更干净」：每个类型自带解析 + 变换 + 分区
 * （Rust `builder/custom_rule_files.rs:66-133`），值不是类型无关的载荷。
 *  · `域名 → 域名后缀`：额外命中全部子域名，且手打的 `*.` 前缀被**静默剥掉**；
 *  · `→ 域名关键词`：变子串匹配（`example.com` 命中 `notexample.com.evil.tld`）；
 *  · `→ 域名正则`：`.` 从字面点变成**通配**（这条最凶，故 `domainRegex` 永不接受任何带过来的值）；
 *  · `ipCidr → sourceIpCidr` / `port → sourcePort`：方向相反（目的 ↔ 来源）。
 * 一个「能换类型但保留值」的控件，是把「替换一个条件」伪装成「改一个字段」。
 *
 * 切到**同一个**类型是 no-op（`Csel` 重选当前项也会触发 onChange —— 不挡就会在用户重新点开
 * 下拉、又选了原来那一项时把已填内容清光）。
 */
export function setCondTypeAt(conds: readonly Cond[], i: number, tp: RuleType): Cond[] {
  return conds.map((c, idx) => (idx === i && c.t !== tp ? { t: tp, v: '' } : c));
}

/** 进程名和路径按 Core 的精确匹配保留大小写，其余候选沿用小写身份。 */
export function ruleValueKey(type: RuleType, value: string): string {
  return RULE_TYPES[type].category === 'process' ? value.trim() : value.toLowerCase();
}

export function selectedValueSet(cond: Cond): Set<string> {
  return new Set(conditionValues(cond).map((value) => ruleValueKey(cond.t, value)));
}

/** 勾选和取消使用相同的候选身份，追加保留原样大小写。 */
export function toggleCondValueAt(conds: readonly Cond[], i: number, value: string): Cond[] {
  return conds.map((c, idx) => {
    if (idx !== i) return c;
    const key = ruleValueKey(c.t, value);
    const cur = conditionValues(c);
    const next = cur.some((x) => ruleValueKey(c.t, x) === key)
      ? cur.filter((x) => ruleValueKey(c.t, x) !== key)
      : [...cur, value];
    return conditionDraft(c.t, next);
  });
}

// ─────────────────────────────────────────────────────────────────────────────
// 候选池 → 勾选项
// ─────────────────────────────────────────────────────────────────────────────

/** 候选池的分组（`GroupAxis:'origin'` 的两个取值）。 */
export type RuleValueGroup = 'builtin' | 'external';

export interface RuleValueOption {
  /** 勾选后写进条件值的串。 */
  value: string;
  /** 显示文本。 */
  label: string;
  /** 副文本（tooltip：进程路径 / 资源 id）。 */
  hint?: string;
  /** 分组键（描述符 `groupBy` 为 null 时恒 undefined）。 */
  group?: RuleValueGroup;
  /** 该项不来自候选池，而是「已选但池里没有」（见 [`offPoolSelectedOptions`]）。 */
  offPool?: boolean;
  /** 检索语料（已小写），字段由描述符的 `searchFields` 声明。 */
  search: readonly string[];
  /** 规则集原始下载地址，仅完整匹配，保留原始大小写。 */
  sourceUrl?: string;
}

/** 按描述符声明的字段名从原始记录取检索语料。 */
const corpus = (
  raw: Readonly<Record<string, string | undefined>>,
  fields: readonly string[]
): string[] =>
  fields
    .map((f) => raw[f])
    .filter((s): s is string => !!s)
    .map((s) => s.toLowerCase());

/**
 * geoTag 池 → 勾选项。三个类型共用 `api.ruleResources.list()` 这一个数据源，差别只在**寻址**：
 *  · `res-id`（规则集）：全量，值 = `res:<资源 id>`；
 *  · `bare`（geosite/geoip）：只取 tag 以 `<类型 id>-` 打头的，值 = 去前缀后的裸 tag ——
 *    前缀从**描述符 id 自己**推，故第 16 个 geo 类型无需改本函数。
 *
 * 分组判据 = `item.builtin === true`，即 Rust `is_bundled_geo_tag` 的前端投影（同 `rule-set-pick.ts`
 * 的头注），不得另立门户（按 id 前缀猜 / 按 category 猜）。
 */
export function geoPoolOptions(
  type: RuleType,
  items: readonly RuleResourceListItem[]
): RuleValueOption[] {
  const src = RULE_TYPES[type].source;
  if (src.kind !== 'pool' || src.pool !== 'geoTag') return [];
  const prefix = `${type}-`;
  const out: RuleValueOption[] = [];
  const seen = new Set<string>();
  for (const it of items) {
    const tag = geoTagOf(it.id);
    let value: string;
    let label: string;
    let raw: Record<string, string | undefined>;
    if (src.addressing === 'res-id') {
      value = ruleSetRef(it.id);
      label = it.name;
      raw = { name: it.name, id: it.id, tag };
    } else {
      if (!tag.startsWith(prefix)) continue;
      const bare = tag.slice(prefix.length);
      if (!bare) continue;
      value = bare;
      label = bare;
      raw = { tag: bare, name: it.name, id: it.id };
    }
    // fail-closed：勾得出来的必须存得下去。过不了 `validateRuleValue` 的候选一律不上架 ——
    // 上架一个点一下就在保存时被拒的 chip，比不给候选更糟（用户会以为是保存坏了）。
    if (seen.has(value.toLowerCase()) || !validateRuleValue(type, value)) continue;
    seen.add(value.toLowerCase());
    out.push({
      value,
      label,
      hint: it.id,
      group: it.builtin === true ? 'builtin' : 'external',
      search: corpus(raw, src.searchFields),
      ...(src.addressing === 'res-id' ? { sourceUrl: it.sourceUrl } : {}),
    });
  }
  return out;
}

/**
 * 进程池 → 勾选项。`proc-path` 会把**无 path 的进程整条剔掉**（Windows 的 `tasklist` 不给路径 ⇒
 * `path` 恒 `None`；Linux 内核线程无 `exe`、回落 `comm`，本机实测 356 个名字里 272 个无 path）——
 * 回落成进程名会产出一个过不了 `validateRuleValue('processPath', …)` 的值，勾一下就等于埋一颗
 * 保存时才炸的雷。剔掉后该平台的勾选区可能是空的，手填腿仍在（`allowFreeInput`）。
 */
export function processPoolOptions(
  type: RuleType,
  procs: readonly SystemProcessInfo[]
): RuleValueOption[] {
  const src = RULE_TYPES[type].source;
  if (src.kind !== 'pool' || src.pool !== 'process') return [];
  const wantPath = src.addressing === 'proc-path';
  const out: RuleValueOption[] = [];
  const seen = new Set<string>();
  for (const p of procs) {
    for (const value of wantPath ? [p.path, ...(p.additionalPaths ?? [])] : [p.name]) {
      // fail-closed 同上。真实命中：Linux 内核线程名含 `/`（`kworker/0:1`），过不了
      // `validateRuleValue('processName', …)` 的「不含路径分隔符」判据。
      if (!value || !validateRuleValue(type, value)) continue;
      const key = ruleValueKey(type, value);
      if (seen.has(key)) continue;
      seen.add(key);
      const path = wantPath ? value : p.path;
      out.push({ value, label: p.name, hint: path, search: corpus({ name: p.name, path }, src.searchFields) });
    }
  }
  return out;
}

export function installedAppPoolOptions(apps: readonly InstalledApp[]): RuleValueOption[] {
  return apps.map(({ label, packageName }) => ({
    value: packageName,
    label,
    hint: packageName,
    search: [label.toLowerCase(), packageName.toLowerCase()],
  }));
}

/**
 * 候选排序 —— **已选（快照）> 内置 > 名称**。
 *
 * `selected` 必须是「打开弹窗 / 切换条件类型」那一刻的**快照**，不是实时勾选态。这不是两条需求
 * 而是配套的一条（陈先生 2026-07-30：「已下载、已选择的……优先靠前排序。**编辑过程不动排序**」）：
 * 按实时态排，每勾一个它立刻跳到顶部、列表在手底下乱动，是最差的交互。
 * 故本函数**只**接一个显式传入的集合，自己不去读任何实时来源 —— 退化只可能发生在调用点，
 * 那一侧由 `rule-cond.test.ts` 的接线门守。
 *
 * 「内置优先」只对 geo 池成立；进程池的项 `group` 恒 undefined ⇒ 该级恒相等，自动退化成
 * 「已选 > 名称」。两个池共用排序，已选状态沿用各类型的候选身份。
 *
 * 注：候选池里的项**全部是本地已有 / 当前在跑的**（源为 `api.ruleResources.list()` /
 * `api.system.listProcesses()`）⇒「已下载」在这里不是区分维度，`builtin`/`external` 才是。
 * 陈先生说的「已下载优先」在**资源库**那边才是真维度。
 */
export function sortRuleValueOptions(
  type: RuleType,
  options: readonly RuleValueOption[],
  selected: ReadonlySet<string>
): RuleValueOption[] {
  const selRank = (o: RuleValueOption) => (selected.has(ruleValueKey(type, o.value)) ? 0 : 1);
  const grpRank = (o: RuleValueOption) => (o.group === 'external' ? 1 : 0);
  // Array#sort 自 ES2019 起保证稳定 ⇒ 三级键全相等时保持投影顺序，不需要再挂一个下标兜底。
  return options.slice().sort((a, b) => {
    const s = selRank(a) - selRank(b);
    if (s !== 0) return s;
    const g = grpRank(a) - grpRank(b);
    if (g !== 0) return g;
    return a.label.localeCompare(b.label);
  });
}

/**
 * 「已选、但候选池里没有」的值 → 勾选项（恒 `offPool: true`，供调用方显式标注）。
 *
 * 为什么必须有：候选池只列**本地已有 / 当前在跑**的项，而已存在的规则里完全可能有池外的值 ——
 * 手填的 `res:<id>`、引用了上游有而本地还没下载的 tag、给未运行的应用建的进程规则。
 * 文本框折叠之后，这些值若不在勾选区露面就**看不见也删不掉** —— 那不是「避免误修改」，
 * 是「无法修改」。这同时修掉一个既有盲区：改动前勾选区只映射候选池，引用了未下载 tag 的值
 * 在勾选区**根本不出现**，用户只能靠文本框看见它们。
 *
 * 比对与 `selectedValueSet` / `toggleCondValueAt` 共用候选身份，输出保留原样大小写。
 */
export function offPoolSelectedOptions(
  cond: Cond,
  pool: readonly RuleValueOption[],
  hint: string
): RuleValueOption[] {
  const { t } = cond;
  const inPool = new Set(pool.map((o) => ruleValueKey(t, o.value)));
  const out: RuleValueOption[] = [];
  const seen = new Set<string>();
  for (const value of conditionValues(cond)) {
    const key = ruleValueKey(t, value);
    if (inPool.has(key) || seen.has(key)) continue;
    seen.add(key);
    out.push({ value, label: value, hint, offPool: true, search: [value.toLowerCase()] });
  }
  return out;
}

/**
 * 提交前逐值校验 —— 返回**非法值**（空数组 = 可提交）。判据复用 `domain/rules.ts` 的
 * `validateRuleValue`（15/15 全覆盖，与 Rust 权威同源），不在此重写一份。
 *
 * 此前提交只校验「名称非空」+「至少一个条件有值」，**对值本身零校验**，全靠后端返 `RULE_INVALID`
 * 再回显 —— 一次往返之后才知道自己那行 `10.0.0.0/40` 不合法。
 *
 * 为什么 15 个类型全校验、而不只校验 10 个自由输入类型：勾选面已被 [`geoPoolOptions`] /
 * [`processPoolOptions`] 用同一个 `validateRuleValue` 过滤过（勾得出来的必然合法），故这里
 * 真正拦下的恰恰是**池类型里手填的那部分**——而那正是 `allowFreeInput` 敞开的口子。
 */
export function invalidCondValues(conds: readonly Cond[], androidApps = false): Array<{ type: RuleType; value: string }> {
  const out: Array<{ type: RuleType; value: string }> = [];
  for (const c of conds) {
    for (const v of conditionValues(c)) {
      if (!validateRuleValue(c.t, v, androidApps)) out.push({ type: c.t, value: v });
    }
  }
  return out;
}

/** 按检索词过滤（空词 = 原样副本）。语料在投影时就按描述符的 `searchFields` 算好了。 */
export function matchRuleValueOptions(
  options: readonly RuleValueOption[],
  query: string
): RuleValueOption[] {
  const exact = query.trim();
  if (!exact) return options.slice();
  const q = exact.toLowerCase();
  return options.filter((o) => o.sourceUrl === exact || o.search.some((s) => s.includes(q)));
}

/** 测试匹配（客户端启发式，对齐原型 ruleTest :5090；权威匹配在内核，仅即时反馈）。 */
export type TestResult = 'empty' | 'hit' | 'miss' | 'untestable';

/** 被测输入像不像 IP（v4 点分 / 含冒号的 v6，允许带掩码）。 */
/** Tri-state composition: unavailable context is retained, not erased. */
type PreviewCondition = { readonly type: RuleType; readonly values: readonly string[] };
type KnownMatch = boolean | null;
const MAX_CONDITIONS = 64;
const MAX_VALUES = 256;
function boundedConditions(conds: readonly PreviewCondition[], input: string): boolean {
  return input.length <= 4096 && conds.length <= MAX_CONDITIONS &&
    conds.reduce((n, c) => n + c.values.length, 0) <= MAX_VALUES &&
    conds.every(c => c.values.every(v => v.length <= 1024));
}
function combineMatches(matches: KnownMatch[], logic: 'and' | 'or'): TestResult {
  if (!matches.length) return 'untestable';
  if (logic === 'and' && matches.includes(false)) return 'miss';
  if (logic === 'or' && matches.includes(true)) return 'hit';
  if (matches.includes(null)) return 'untestable';
  return logic === 'and' ? 'hit' : 'miss';
}
function conditionMatch(c: PreviewCondition, raw: string): KnownMatch {
  const tokens = c.values.map(s => s.trim().toLowerCase()).filter(Boolean);
  const spec = RULE_TYPES[c.type]?.test;
  if (!tokens.length || !spec || (spec.axis === 'ip') !== isIpLiteral(raw)) return null;
  if (tokens.some(token => !validateRuleValue(c.type, token))) return null;
  if (c.type === 'ipCidr' && tokens.some(token => !cidrsOverlap(token, token))) return null;
  return spec.match(tokens, { raw, lower: raw.toLowerCase() });
}
export function matchConditionValues(
  conds: readonly PreviewCondition[], logic: 'and' | 'or', input: string
): TestResult {
  const raw = input.trim();
  if (!raw) return 'empty';
  if (!boundedConditions(conds, input)) return 'untestable';
  return combineMatches(conds.map(c => conditionMatch(c, raw)), logic);
}

/** Native regex is a bounded subset preview, not a second routing engine.
 * Missing source/port/process/resource context remains unknown in AND/OR.
 * The UI owns debounce and stale-response cancellation. No kernel/network I/O.
 */
export async function computeTestMatchAsync(
  conds: readonly Cond[], logic: 'and' | 'or', input: string,
  previewRegex = rulesApi.previewRegex,
): Promise<TestResult> {
  const raw = input.trim();
  if (!raw) return 'empty';
  if (conds.length > MAX_CONDITIONS || input.length > 4096 || conds.some(c => c.v.length > 32768)) return 'untestable';
  const values = conds.map(c => ({ type: c.t, values: conditionValues(c) }));
  if (!boundedConditions(values, input)) return 'untestable';
  const regexConditions = values.filter(c => c.type === 'domainRegex');
  const patterns = regexConditions.flatMap(c => c.values);
  if (!patterns.length || isIpLiteral(raw)) return matchConditionValues(values, logic, raw);
  if (patterns.length > 32) return 'untestable';
  let results: (boolean | null)[];
  try { results = await previewRegex(patterns, raw); } catch { return 'untestable'; }
  if (results.length !== patterns.length || results.some(x => x !== null && typeof x !== 'boolean')) return 'untestable';
  let index = 0;
  const matches = values.map(c => {
    if (c.type !== 'domainRegex') return conditionMatch(c, raw);
    const part = results.slice(index, index += c.values.length);
    return part.includes(true) ? true : part.length === 0 || part.includes(null) ? null : false;
  });
  return combineMatches(matches, logic);
}

/** 草稿态（多值串）的「测试匹配」——拆值后交给 [`matchConditionValues`]，合成逻辑不重写第二份。 */
export function computeTestMatch(conds: readonly Cond[], logic: 'and' | 'or', input: string): TestResult {
  if (conds.length > MAX_CONDITIONS || input.length > 4096 || conds.some(c => c.v.length > 32768)) return 'untestable';
  return matchConditionValues(
    conds.map((c) => ({ type: c.t, values: conditionValues(c) })),
    logic,
    input
  );
}
