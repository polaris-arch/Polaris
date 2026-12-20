import { prepareRuleAppend } from '@/lib/use-rule-append';
/** `RuleSubjectMenuItems`：连接页与拓扑共用的“把观测对象写入规则”菜单项；追加写入只保留这一条执行腿。 */
import { useCallback, useMemo } from 'react';
import { useTranslation } from 'react-i18next';
import { ruleTypeNameKey, type RuleSubject } from '@/domain/rules';
import { api } from '@/ipc';
import { PlusIcon } from '@/components/Icons';
import type { RuleAppendResult } from './dialogs/RulePickDialog';
import { editRoute } from '@/lib/staged-config';
import { useAppStore, useEffectiveRules } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { getStagingActive } from '@/store/use-staging-active';
import { useDialogStore } from '@/components/dialogs/dialog-store';
import {
  analyzeRuleCoverage,
  type RuleAppendTarget,
} from '@/components/dialogs/rule-append';

function MergeIcon() {
  return (
    <svg viewBox="0 0 24 24" width="15" fill="none" stroke="currentColor" strokeWidth="1.8">
      <path d="M6 3v6a4 4 0 004 4h8M14 9l4 4-4 4" />
    </svg>
  );
}

export function RuleSubjectMenuItems({
  subject,
  onDone,
}: {
  subject: RuleSubject;
  onDone: () => void;
}) {
  const { t } = useTranslation();
  const openDialog = useDialogStore((state) => state.open);
  const loadConfig = useAppStore((state) => state.loadConfig);
  const submitEdit = useStagedConfigStore((state) => state.submit);
  const rules = useEffectiveRules();

  const coverage = useMemo(() => analyzeRuleCoverage(rules, subject), [rules, subject]);
  const covering = useMemo(
    () => (coverage.firstId ? (rules.find((rule) => rule.id === coverage.firstId) ?? null) : null),
    [rules, coverage.firstId],
  );
  const coveringName = covering
    ? covering.remarks?.trim() || t(ruleTypeNameKey(covering.type))
    : '';

  /** 追加到已有规则 —— 全仓唯一的 `api.rules.update` 追加调用点。 */
  const append = useCallback(
    async (target: RuleAppendTarget): Promise<RuleAppendResult> => {
      if (useAppStore.getState().privacyMode) return { kind: 'failed' };
      const { base, next } = prepareRuleAppend(target, subject);
      if (!next) return { kind: 'failed' };
      const conditionIndex = target.condIndex < 0 ? (next.conditions?.length ?? 1) - 1 : target.condIndex;
      const label = next.remarks?.trim() || t(ruleTypeNameKey(next.type));
      try {
        const stagingEnabled = getStagingActive();
        if (editRoute('trafficRules', stagingEnabled) === 'staged') {
          const disposition = await submitEdit({
            id: `rule:${next.id}`,
            kind: 'rule',
            label: `${t('rules.editTitle')} ${label}`,
            entityPath: ['trafficRules', next.id],
            nextValue: next,
          });
          if (disposition === 'ignored') return { kind: 'ignored' };
          return { kind: disposition === 'manual' ? 'staged' : 'added', conditionIndex };
        }
        await api.rules.update(next, 'route', base);
        await loadConfig(true);
        return { kind: 'added', conditionIndex };
      } catch {
        return { kind: 'failed' };
      }
    },
    [subject, t, submitEdit, loadConfig],
  );

  const pickExisting = (
    <button
      key="pick"
      type="button"
      className="ctx-i"
      onClick={() => {
        onDone();
        openDialog({ kind: 'rule-pick', subject, onPick: append });
      }}
      data-tip={covering ? t('rules.subjectAlreadyInRule', { value: subject.value }) : undefined}
    >
      <MergeIcon />
      {t('rules.addExisting')}
      {covering && <span className="ctx-note">{coveringName}</span>}
    </button>
  );

  const createNew = (
    <button
      key="new"
      type="button"
      className="ctx-i"
      onClick={() => {
        onDone();
        openDialog({ kind: 'rule', preset: { type: subject.type, value: subject.value } });
      }}
    >
      <PlusIcon width={15} />
      {t('rules.addNew')}
    </button>
  );

  return <>{covering ? [pickExisting, createNew] : [createNew, pickExisting]}</>;
}

export default RuleSubjectMenuItems;
