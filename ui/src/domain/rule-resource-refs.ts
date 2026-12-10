/**
 * 同步呈现规则资源引用：规则和应用的缺失提示，以及资源页的引用详情。
 * 两端共用同一 tag 判定。IPC 的 referencedBy、删除确认及运行时配置由 Rust 计算。
 * 页面根据 store 内的规则派生引用明细，无需调用 IPC。
 */
import type { Rule, AppRule, CustomAppPreset, RuleResourceRef, UserConfig } from '../contracts/types';
import { ruleConditions } from './rules';
import { getAppPreset, type AppPreset } from './app-rules-preset';

export type { RuleResourceRef };

/** 归一 resId 为 geo tag：`builtin:geosite-x` → `geosite-x`；其余原样（`geosite-amazon` / `res_xxx`）。
 *
 * 导出（原为模块私有）：规则弹窗的「规则集」选择器要按同一口径判「引用的资源本地是否可用」
 * （`dialogs/rule-set-pick.ts`）。**不许它自己再写一遍归一** —— 两份归一必然在 `builtin:` 前缀这一
 * 处漂移，而漂移的形态就是「弹窗说缺、列表角标说不缺」。 */
export function geoTagOf(resId: string): string {
  return resId.startsWith('builtin:') ? resId.slice('builtin:'.length) : resId;
}

/**
 * 「本地可用资源」正向判断（与 ProxyManager 运行期 fail-closed 口径一致）——回答「某条规则 / 某个应用引用的规则资源是否
 * 本地缺失（已删除或文件丢失）」，供路由规则页 / 应用分流页就地标注「资源缺失」角标。
 *
 * 与 Rust 侧 enumerate_resource_refs（反向：资源 → 引用它的规则）互补：删除会把资源整条移出
 * config.ruleResources，反向枚举便无从命中已删项；正向以「规则引用的 tag 是否在本地可用集合内」
 * 判定，删除态与文件缺失态统一收口。
 *
 * tag 口径严格对齐 generateCustomRules / getRequiredGeoCategories：
 *   - ruleSet `res:<id>` → geoTagOf(id)（builtin:geosite-cn→geosite-cn；geosite-amazon / res_x 原样）
 *   - geosite 裸 tag → `geosite-<tag>`；geoip 裸 tag → `geoip-<tag>`（trim + lowercase 归一）
 *   - 应用分流 preset.geositeTags/geoipTags → `geosite-/geoip-<tag>`
 * 可用集合 = 列表项中 fileExists 为真者的 geoTagOf(id)；仅判已启用规则 / 应用（与运行期一致，禁用规则不下发本就无效果）。
 */
export function availableResourceTagSet(
  // `readonly`：本函数只读不写，收窄成可变数组会白白拒掉 readonly 入参（`rule-set-pick.ts` 的
  // 纯判据签名即是）。既有可变数组调用点不受影响（可变可赋给 readonly，反之不行）。
  resources: readonly { id: string; fileExists: boolean }[]
): Set<string> {
  return new Set((resources || []).filter((r) => r.fileExists).map((r) => geoTagOf(r.id)));
}

/** 单条路由规则引用的全部资源 tag（口径同 generateCustomRules 的条件解析）。 */
export function ruleResourceTags(rule: Rule): string[] {
  const tags: string[] = [];
  for (const c of ruleConditions(rule)) {
    if (c.type === 'ruleSet') {
      for (const v of c.values || []) {
        const s = v.trim();
        if (s.startsWith('res:')) tags.push(geoTagOf(s.slice('res:'.length)));
      }
    } else if (c.type === 'geosite' || c.type === 'geoip') {
      for (const v of c.values || []) {
        const t = v.trim().toLowerCase();
        if (t) tags.push(`${c.type}-${t}`);
      }
    }
  }
  return tags;
}

/** 该路由规则是否引用了「本地不可用」资源（缺失 / 已删除）。仅判已启用规则。 */
export function ruleHasMissingResource(rule: Rule, available: Set<string>): boolean {
  if (!rule.enabled) return false;
  return ruleResourceTags(rule).some((t) => !available.has(t));
}

/** 引用了缺失资源的路由规则 id 集合（供路由规则列表就地角标）。 */
export function missingResourceRuleIds(rules: Rule[], available: Set<string>): Set<string> {
  const s = new Set<string>();
  for (const r of rules || []) if (ruleHasMissingResource(r, available)) s.add(r.id);
  return s;
}

/** 应用分流预设引用的全部 geo tag（口径同 generateRouteConfig 的 app 分支 / getRequiredGeoCategories）。 */
export function appPresetResourceTags(preset: {
  geositeTags: string[];
  geoipTags?: string[];
}): string[] {
  return [
    ...(preset.geositeTags || []).map((t) => `geosite-${t.trim().toLowerCase()}`),
    ...(preset.geoipTags || []).map((t) => `geoip-${t.trim().toLowerCase()}`),
  ];
}

/**
 * 引用了缺失 geo 的应用 id 集合（进程名仍生效；仅判已启用 appRule）。
 *
 * `builtinPresets` 由调用方从 `useAppPresetsStore` 传入（Rust 下发的内置表）—— 本模块不再能隐式
 * 读到模块级 APP_PRESETS 常量，表已移交 Rust。
 */
export function missingResourceAppIds(
  appRules: AppRule[],
  available: Set<string>,
  builtinPresets: AppPreset[],
  customAppPresets?: CustomAppPreset[]
): Set<string> {
  const s = new Set<string>();
  for (const ar of appRules || []) {
    if (!ar.enabled) continue;
    const preset = getAppPreset(ar.appId, builtinPresets, customAppPresets);
    if (!preset) continue;
    if (appPresetResourceTags(preset).some((t) => !available.has(t))) s.add(ar.appId);
  }
  return s;
}

export interface ResourceRef {
  kind: 'route' | 'dns' | 'app' | 'system';
  label: string;
  /** kind==='app' 时：该应用是否自定义（决定 label 是否需要过 t()，见 appPresetLabel）；
   *  规则和系统引用的 label 已是最终展示文案，恒为 undefined，渲染层不查该字段。 */
  isCustom?: boolean;
}

/** 规则摘要文案：备注优先，否则首条件 `type: value`（截 24 字符），口径对齐 Rust enumerate_resource_refs。 */
function ruleRefLabel(rule: Rule): string {
  const remarks = rule.remarks?.trim();
  if (remarks) return remarks;
  const c0 = ruleConditions(rule)[0];
  if (!c0) return rule.type;
  const v0 = (c0.values[0] ?? '').slice(0, 24);
  return `${c0.type}: ${v0}`;
}

/** Shared legacy rules are already counted by the traffic plane. An explicit
 * traffic plane, however, can coexist with a DNS fallback to the legacy rules. */
export function dnsResourceRules(
  config: Partial<Pick<UserConfig, 'dnsRules' | 'trafficRules' | 'policyRules' | 'customRules'>> | null,
  effectiveDnsRules: readonly Rule[],
): readonly Rule[] {
  if (config?.dnsRules != null || effectiveDnsRules.length > 0) return effectiveDnsRules;
  return config?.trafficRules != null ? config.policyRules ?? config.customRules ?? [] : [];
}

/**
 * 引用本资源（resId）的已启用流量/DNS 规则与应用分流（对齐 Rust resource_refs：
 * ruleSet `res:<id>` 精确引用 / geosite·geoip 裸 tag 条件 / 应用预设 geositeTags·geoipTags 间接引用）。
 */
export function resourceRefs(
  resId: string,
  rules: Rule[],
  appRules: AppRule[],
  builtinPresets: AppPreset[],
  customPresets?: CustomAppPreset[],
  dnsRules: readonly Rule[] = [],
): ResourceRef[] {
  const tag = geoTagOf(resId);
  const out: ResourceRef[] = [];
  for (const [kind, source] of [['route', rules], ['dns', dnsRules]] as const) {
    for (const rule of source) {
      if (rule.enabled && ruleResourceTags(rule).includes(tag)) out.push({ kind, label: ruleRefLabel(rule) });
    }
  }
  for (const ar of appRules) {
    if (!ar.enabled) continue;
    const preset = getAppPreset(ar.appId, builtinPresets, customPresets);
    if (!preset) continue;
    if (appPresetResourceTags(preset).includes(tag)) {
      // 内置预设的 label 是翻译键，由呈现层按当前语言翻译。
      const isCustom = !builtinPresets.some((bp) => bp.id === preset.id);
      out.push({ kind: 'app', label: preset.labelKey || ar.appId, isCustom });
    }
  }
  return out;
}
