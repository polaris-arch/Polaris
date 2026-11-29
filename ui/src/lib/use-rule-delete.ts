/**
 * `useRuleDelete` —— 删一条自定义规则的**唯一**执行腿。
 *
 * # 为什么是一个共用 hook，而不是两处各写一遍
 *
 * 删规则今天有两个语境：**列表里删一条**（`RulesScreen` 的行内垃圾桶，原型 :4097 `rule-del`）与
 * **编辑到一半决定不要了**（`RuleDialog` footer 左侧，原型 :4095 `rule-del-dlg`）。两个入口、
 * 一条腿：暂存分流（`splitStagedOnly('rule.delete', …)` → 撤销条目 / 暂存一条 `nextValue: null` /
 * 直落盘）是**同一件事**，复制一份的代价不是重复几行，而是两份会漂 —— 而漂出来的症状是
 * 「暂存态下从列表删会写盘、从弹窗删不会」这种没有任何门会抓、真机也极难复现的不一致。
 *
 * ⇒ `api.rules.delete` 全仓**只此一个**调用点（`entity-action-wiring.test.ts` 的登记表钉住这件事：
 * 该行的 `file` 就指向本文件）。
 *
 * # 为什么 staged-only 差集在本 hook 内部算，而不是由调用方传进来
 *
 * 差集的两个入参（展示面 `useEffectiveRules()` + 操作面磁盘镜像 `s.rules`）是这条腿**自己的**判据，
 * 不是调用方的关切。更要紧的是接线守卫的判据面 = 「文件里出现 `useEffectiveRules`」：把差集当参数
 * 收进来，本文件就落到判据面**之外**，那个 `api.rules.delete` 调用点会从 `entity-action-wiring`
 * 的对账里整个消失 —— 抽函数就成了绕开计数的手段。自持读点让它留在灯下。
 *
 * # 错误处理不收进来
 *
 * 抛出去，由调用点自己接：弹窗要把消息落在 `.err-line` 上（不关窗、让用户改），列表要 toast。
 * 收进来只会变成又一层要绕开的抽象（同 `confirm-twice.ts` 头注的那条理由）。
 * 成功后的收尾动作同理留给调用点（弹窗要 `close()`，列表什么都不用做 —— 行自己会消失）。
 */

import { useCallback, useLayoutEffect, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { Rule } from '@/contracts/types';
import { api } from '@/ipc';
import { effectiveCollection, useAppStore, useEffectiveRules } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { getStagingActive } from '@/store/use-staging-active';
import type { ConfirmTwice } from '@/lib/confirm-twice';
import { configCanonicalText, editRoute, splitStagedOnly, stagedOnlyIds } from '@/lib/staged-config';

type RulePlane = 'route' | 'dns';

const ruleDeleteKey = (plane: RulePlane, rule: Rule) => `rule-del:${plane}:${configCanonicalText(rule)}`;

/** Keep the screen's single confirmation slot, tied to the full rule that was shown. */
export function useRuleDeleteConfirmation(
  { armed, confirmTwice, reset }: ConfirmTwice,
  plane: RulePlane | undefined,
  visibleRules: readonly Rule[] | undefined,
) {
  const [target, setTarget] = useState<{ key: string; plane: RulePlane; rule: Rule } | null>(null);
  const armedRule = useMemo(() => {
    if (!target || armed !== target.key || plane !== target.plane) return undefined;
    const rule = visibleRules?.find(({ id }) => id === target.rule.id);
    if (rule === target.rule || (rule && armed === ruleDeleteKey(plane, rule))) return rule;
    return undefined;
  }, [armed, plane, target, visibleRules]);

  useLayoutEffect(() => {
    if (!target || armedRule) return;
    if (armed === target.key) reset();
    setTarget(null);
  }, [armed, armedRule, reset, target]);

  const confirmRuleDelete = useCallback((rulePlane: RulePlane, rule: Rule, action: () => void) => {
    const key = ruleDeleteKey(rulePlane, rule);
    setTarget({ key, plane: rulePlane, rule });
    confirmTwice(key, action);
  }, [confirmTwice]);

  return { armedRule, confirmRuleDelete };
}

/** Returns false when the existing staged transaction declines the deletion. */
export type DeleteRuleFn = (rule: Rule) => Promise<boolean>;

export function useRuleDelete(plane: RulePlane = 'route'): DeleteRuleFn {
  const { t } = useTranslation();
  const loadConfig = useAppStore((s) => s.loadConfig);
  const submitEdit = useStagedConfigStore((s) => s.submit);
  /** 撤销腿的入参（`ENTITY_ACTION_TABLE` 的 `revert` 策略）。总开关关着时两者恒空 ⇒ 走直落盘那条路径。 */
  const stagedEntries = useStagedConfigStore((s) => s.entries);
  const revertStaged = useStagedConfigStore((s) => s.revert);
  /** staged-only 差集的两个入参（展示面 effective + 操作面磁盘镜像），判据与节点卡同一函数。 */
  const effectiveRules = useEffectiveRules(plane);
  const diskRules = useAppStore((s) => (plane === 'dns' ? s.dnsRules : s.rules));
  const collectionKey = plane === 'dns' ? 'dnsRules' : 'trafficRules';
  const stagedOnlyRuleIds = useMemo(
    () => stagedOnlyIds(effectiveRules, diskRules),
    [effectiveRules, diskRules]
  );

  return useCallback(
    async (rule: Rule) => {
      const state = useAppStore.getState();
      const disk = plane === 'dns' ? state.dnsRules : state.rules;
      const staged = useStagedConfigStore.getState();
      const entries = staged.entries;
      const stagingEnabled = getStagingActive();
      const effective = effectiveCollection(collectionKey, disk, entries);
      const current = effective.find((candidate) => candidate.id === rule.id);
      if (!current || (current !== rule && configCanonicalText(current) !== configCanonicalText(rule))) {
        throw new Error('RULE_CONFLICT');
      }
      // 配置暂存闸门（与 NodeDialog 同形）。规则删除是纯配置变更；节点/资源等带磁盘或远端清理的
      // 删除也走暂存，但由后端 Apply journal 在旧核退出后执行副作用，二者不再靠 UI 特判分叉。
      // 集合实体的「删除」= `nextValue: null`（见 `staged-config.ts` 的 `upsertById`）。
      // `revert`（ENTITY_ACTION_TABLE）先判：删一条**还没保存的新规则** = 撤销那条条目本身。
      // 不走下面那条「暂存一条 nextValue: null 的删除条目」——盘上根本没有它，重放是空操作，
      // 却会在条上多留一条「删除规则 X」，用户看到一条指向不存在实体的待保存项。
      const split = splitStagedOnly(
        'rule.delete',
        [rule.id],
        stagedOnlyIds(effective, disk),
        entries,
        collectionKey
      );
      for (const entryId of split.revertEntryIds) revertStaged(entryId);
      if (split.backend.length === 0) return true;
      const stageRule =
        plane === 'dns'
          ? editRoute('dnsRules', stagingEnabled) === 'staged'
          : editRoute('trafficRules', stagingEnabled) === 'staged';
      if (stageRule) {
        const outcome = await submitEdit({
          id: `rule:${rule.id}`,
          kind: 'rule',
          label: `${t('rules.deleteRule')} ${rule.remarks || rule.type}`,
          entityPath: [collectionKey, rule.id],
          nextValue: null,
        });
        return outcome !== 'ignored';
      }
      await api.rules.delete(rule.id, plane, rule);
      // 写后端即刷 store，否则列表里被删的那条还在（store.rules 只由 loadConfig/saveConfig 写）。
      void loadConfig(true);
      return true;
    },
    [t, loadConfig, submitEdit, stagedEntries, revertStaged, stagedOnlyRuleIds, collectionKey, plane]
  );
}
