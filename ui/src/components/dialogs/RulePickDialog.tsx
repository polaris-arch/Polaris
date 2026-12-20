/** Desktop exact rule target list: only its explicit per-row Add can write. */

import { useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { ruleTypeNameKey, type RuleSubject } from '@/domain/rules';
import { PlusIcon } from '@/components/Icons';
import { useAppStore, useEffectiveRules } from '@/store/app-store';
import { Modal } from './Modal';
import { RuleTargetSearch } from './RuleTargetSearch';
import { useDialogStore } from './dialog-store';
import './rule-pick-dialog.css';
import {
  matchAppendTargets,
  ruleAppendTargets,
  sortAppendTargets,
  type RuleAppendTarget,
} from './rule-append';

type RuleAppendStatus = 'added' | 'staged';
export type RuleAppendResult =
  | { kind: RuleAppendStatus; conditionIndex: number }
  | { kind: 'failed' | 'ignored' };

const appendRowKey = (ruleId: string, index: number) => ruleId + '#' + index;

function RuleIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
      <path d="M12 20h9M16.5 3.5a2.1 2.1 0 013 3L7 19l-4 1 1-4z" />
    </svg>
  );
}

export function RulePickDialog({
  subject,
  onPick,
}: {
  subject: RuleSubject;
  onPick: (target: RuleAppendTarget) => Promise<RuleAppendResult>;
}) {
  const { t } = useTranslation();
  const close = useDialogStore((s) => s.close);
  // 展示面取 effective：暂存中新建/编辑过的规则也必须能当追加目标，否则「刚加的规则挑不到」。
  const rules = useEffectiveRules();
  const savedRules = useAppStore((s) => s.rules);
  const readOnly = useAppStore((s) => s.privacyMode);
  const [query, setQuery] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const inFlight = useRef(false);
  const [receipts, setReceipts] = useState<Record<string, RuleAppendStatus>>({});
  const [error, setError] = useState<string | null>(null);
  const [announcement, setAnnouncement] = useState('');
  const targets = useMemo(() => sortAppendTargets(ruleAppendTargets(rules, subject)), [rules, subject]);
  const [order, setOrder] = useState(() => targets.map(x => appendRowKey(x.ruleId, x.condIndex)));
  const persisted = useMemo(() => new Map(ruleAppendTargets(savedRules, subject)
    .filter(x => x.block === 'contains').map(x => [appendRowKey(x.ruleId, x.condIndex), x.type])), [savedRules, subject]);
  const shown = useMemo(() => {
    const rank = new Map(order.map((key, index) => [key, index]));
    return matchAppendTargets(targets, query).sort((a, b) =>
      (rank.get(appendRowKey(a.ruleId, a.condIndex)) ?? order.length) -
      (rank.get(appendRowKey(b.ruleId, b.condIndex)) ?? order.length));
  }, [targets, query, order]);

  const pick = async (target: RuleAppendTarget, button: HTMLButtonElement) => {
    const key = appendRowKey(target.ruleId, target.condIndex);
    if (target.block !== null || persisted.get(key) === target.type || readOnly || inFlight.current) return;
    const scope = button.closest('dialog');
    inFlight.current = true;
    setAnnouncement('');
    setError(null);
    setBusy(key);
    try {
      const result = await onPick(target);
      if (result.kind === 'added' || result.kind === 'staged') {
        const after = appendRowKey(target.ruleId, result.conditionIndex);
        setReceipts(current => ({ ...current, [key]: result.kind, [after]: result.kind }));
        if (after !== key) setOrder(current => current.map(item => item === key ? after : item));
        setAnnouncement(t(result.kind === 'added' ? 'rules.appendedBadge' : 'home.stagedOnlyBadge'));
        // The Add becomes a passive badge. Keep keyboard focus within this dialog.
        if (scope?.isConnected && (document.activeElement === button || document.activeElement === document.body)) {
          scope.querySelector<HTMLInputElement>('.pp-tools input')?.focus({ preventScroll: true });
        }
      } else if (result.kind === 'failed') {
        setError(key);
      }
      // For ignored staging the writer already publishes its authoritative conflict/error.
    } finally {
      inFlight.current = false;
      setBusy(null);
    }
  };

  return (
    <Modal
      titleId="rule-pick-title"
      title={t('rules.pickTitle')}
      onClose={close}
      closeDisabled={busy !== null}
      className="rule-append-picker"
      icon={<RuleIcon />}
      footer={
        <button type="button" className="btn ghost" disabled={busy !== null} onClick={close}>
          {t('common.close')}
        </button>
      }
    >
      {!readOnly && <div className="card-sub" style={{ marginTop: -4 }}>
        {t(ruleTypeNameKey(subject.type))} · <bdi>{subject.value}</bdi>
      </div>}

      <RuleTargetSearch query={query} onChange={setQuery} label={t('rules.pickSearchPh')} />

      <div className="proc-pick-list">
        {targets.length === 0 && (
          <div className="proc-pick-empty">{t('rules.pickEmpty')}</div>
        )}
        {targets.length > 0 && shown.length === 0 && (
          <div className="proc-pick-empty">{t('rules.pickNoMatch')}</div>
        )}
        <span className="sr-only" role="status">{announcement}</span>
        {shown.map((target) => {
          const key = appendRowKey(target.ruleId, target.condIndex);
          const stillSaved = persisted.get(key) === target.type;
          // A draft removal must not advertise Add until disk readback no longer matches.
          const status = target.block === 'contains'
            ? (stillSaved ? 'added' : 'staged')
            : target.block === null && stillSaved ? 'staged' : receipts[key];
          const name = target.remarks || t(ruleTypeNameKey(target.ruleType));
          return (
            <div key={key} className="proc-pick-row" data-rule-append-target={target.ruleId}
              data-rule-append-condition={target.condIndex}
              aria-disabled={target.block !== null && !status || undefined}
            >
              <span className="pp-main">
                <span className="pp-nm">{name}</span>
                {error === key && <span className="pp-path" role="alert">{t('rules.appendFail')}</span>}
              </span>
              {!target.enabled && (
                <span className="pill region">{t('rules.pickDisabledTag')}</span>
              )}
              {status ? (
                <span className="pill region" data-rule-append-status={status}>
                  {t(status === 'added' ? 'rules.appendedBadge' : 'home.stagedOnlyBadge')}
                </span>
              ) : target.block === null && (
                <button type="button" className="btn ghost sm rule-append-action"
                  data-rule-append-action="" aria-disabled={busy !== null || readOnly || undefined}
                  aria-busy={busy === key || undefined}
                  aria-label={`${t('common.add')} · ${name}`}
                  onClick={(event) => { void pick(target, event.currentTarget); }}
                >
                  <PlusIcon width={14} />
                  {t(busy === key ? 'common.saving' : 'common.add')}
                </button>
              )}
            </div>
          );
        })}
      </div>
    </Modal>
  );
}

export default RulePickDialog;
