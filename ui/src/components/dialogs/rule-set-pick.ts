/**
 * 桌面和移动规则集选择器共用的引用、提示状态和缺失判定。
 *
 * # 分区判据是**唯一真值的前端投影**，不是新判据
 *
 * 「随包内置」在 Rust 侧只有一个判据：`config-engine/user_config/builtin_geo_rulesets.rs`
 * 的 `is_bundled_geo_tag(tag)`（= 随包表 `builtin_geo_rulesets()` 全量 tag 的集合判定）。
 * `rule_resources_list`（`src-tauri/src/commands/rules/resources.rs`）把该表逐条投影成列表项时写
 * `builtin: Some(true)`，用户下载的那批写 `builtin: None` ⇒ 前端 `item.builtin === true`
 * **就是**那个判据的投影，不得另立门户（例如按 id 前缀猜、按 category 猜）。
 *
 * ⚠️ **id 形态两套，勿混**：
 *  - 随包行 id = `builtin:<tag>`（`builtin_id_for`），如 `builtin:geosite-cn`；
 *  - 资源库 catalog / 已下载资源 id = 裸 `<tag>`，如 `geosite-youtube`。
 * 引用值一律 `res:<id>`（原样带上上面那两种形态之一）—— 生成端
 * `config-engine/builder/custom_rules.rs:139` 只认 `res:` 前缀，其余 warn + 跳过（fail-closed）。
 * 归一到 geo tag 的口径复用 `domain/rule-resource-refs.geoTagOf`，不在此重写。
 */
import type { RuleResourceListItem } from '@/contracts/types';
import { availableResourceTagSet, geoTagOf } from '@/domain/rule-resource-refs';

/** 引用前缀（生成端唯一认得的形态）。 */
export const RULE_SET_REF_PREFIX = 'res:';

/** 资源 id → 条件值里的引用形态。 */
export function ruleSetRef(id: string): string {
  return `${RULE_SET_REF_PREFIX}${id}`;
}

/**
 * 「挑不出来」的三种原因 + 正常态。**文案与提示行的分派唯一依据**。
 *
 * - `loading` —— 清单还在飞（`resItems === null`，惰性拉取有真实空窗期）。不是「没有」。
 * - `failed`  —— 拉过且失败了（`resItems === []`）。成功的 `rule_resources_list` **恒非空**：
 *   它无条件把随包表（`builtin_geo_rulesets()`）逐条投影进结果 ⇒ 空数组只可能来自 catch 腿。
 *   这条不变式是本判据能区分 `failed` 与 `noMatch` 的全部依据，改动 command 时要一起看。
 * - `noMatch` —— 清单拿到了，但检索把所有条目滤掉了。**只有这一态该说「无匹配」**。
 * - `ok`      —— 至少挑得出一条。
 */
export type RuleSetPickState = 'loading' | 'failed' | 'noMatch' | 'ok';

/** 命中数取候选池的检索结果，在分组、仅看已选及合并池外条目前计数。 */
export function ruleSetPickState(
  items: readonly RuleResourceListItem[] | null,
  matchedCount: number,
): RuleSetPickState {
  if (items === null) return 'loading';
  if (items.length === 0) return 'failed';
  return matchedCount === 0 ? 'noMatch' : 'ok';
}

/**
 * 本条件里引用了、但**本地不可用**的规则集引用（`res:<id>` 原样返回，去重保序）。
 *
 * 可用判据复用 `availableResourceTagSet`（= 列表项中 `fileExists` 为真者的 geo tag 集合）——
 * 与路由规则列表 / 应用分流卡片上那个「资源缺失」角标**同一条线**，不另立标准：同一条规则在
 * 弹窗里说「缺 1 个」、在列表上不标角标，比两处都不提示更糟。
 *
 * 为什么这个提示必须存在：`res:` 引用指向的资源被删/文件丢失后，生成 sing-box 配置时
 * `custom_rules.rs` 会 fail-closed 剪掉该条件且**只留一行 warn**（2026-07-30 真机反馈），
 * 规则静默不生效。这是唯一能在编辑期把它说出来的位置。
 */
export function missingRuleSetRefs(
  values: readonly string[],
  items: readonly RuleResourceListItem[],
): string[] {
  const available = availableResourceTagSet(items);
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of values) {
    const v = raw.trim();
    if (!v.startsWith(RULE_SET_REF_PREFIX) || seen.has(v)) continue;
    seen.add(v);
    if (!available.has(geoTagOf(v.slice(RULE_SET_REF_PREFIX.length)))) out.push(v);
  }
  return out;
}
