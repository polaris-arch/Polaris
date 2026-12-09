import { useId, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { isObservedIosVpn } from '@/domain/actual-exit';
import { ruleRemovalTargets, type RuleRemovalTarget } from '@/domain/rule-removal';
import { ruleConditions, ruleTypeNameKey, type RuleSubject } from '@/domain/rules';
import { RuleValueRemoveIcon } from '@/icons/RuleValueRemoveIcon';
import { toast } from '@/lib/error-handler';
import { submitRuleRemoval } from '@/lib/use-rule-removal';
import { useAppStore, useEffectiveRules } from '@/store/app-store';
import { configWriteFeedback } from '@/store/config-write-feedback';
import { useNavStore } from '@/store/nav-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { Modal } from './Modal';
import { RuleTargetSearch } from './RuleTargetSearch';
import { useDialogStore } from './dialog-store';
import './rule-pick-dialog.css';

/** Only Connections opts into removal: the existing Add menu is also shared by Home/Topology. */
export function RuleRemoveMenuItem({ subject, onDone }: { subject: RuleSubject; onDone: () => void }) {
  const { t } = useTranslation();
  const rules = useEffectiveRules();
  const readOnly = useAppStore(s => s.privacyMode || isObservedIosVpn(s.proxyStatus));
  const targets = useMemo(() => readOnly ? [] : ruleRemovalTargets(rules, subject), [rules, subject, readOnly]);
  if (!targets.length) return null;
  return (
    <button type="button" className="ctx-i" data-rule-remove-entry onClick={() => {
      onDone();
      useDialogStore.getState().open({ kind: 'rule-removal', subject });
    }}>
      <RuleValueRemoveIcon width={15} />
      {t('rules.removeFromRule')}
    </button>
  );
}

function removalRowKey(target: RuleRemovalTarget): string {
  return target.ruleId + '#' + target.condIndex;
}

export function RuleRemovalDialog({ instanceId, subject }: { instanceId: string; subject: RuleSubject }) {
  const { t } = useTranslation();
  const rules = useEffectiveRules();
  const savedRules = useAppStore(s => s.rules);
  const readOnly = useAppStore(s => s.privacyMode || isObservedIosVpn(s.proxyStatus));
  const stagedEntries = useStagedConfigStore(s => s.entries);
  const titleId = useId();
  const [query, setQuery] = useState('');
  const [announcement, setAnnouncement] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const inFlight = useRef(false);
  const [removed, setRemoved] = useState<ReadonlyMap<string, string>>(() => new Map());
  const [pending, setPending] = useState<ReadonlyMap<string, RuleRemovalTarget>>(() => new Map());
  const targets = useMemo(() => readOnly ? [] : ruleRemovalTargets(rules, subject), [rules, subject, readOnly]);
  const [rowOrder] = useState(() => new Map(targets.map((target, index) => [removalRowKey(target), index])));
  const savedTargets = useMemo(() => readOnly ? [] : ruleRemovalTargets(savedRules, subject), [savedRules, subject, readOnly]);
  const byId = useMemo(() => new Map(rules.map(rule => [rule.id, rule])), [rules]);
  const savedById = useMemo(() => new Map(savedRules.map(rule => [rule.id, rule])), [savedRules]);
  const savedKeys = new Set(savedTargets.map(removalRowKey));
  const activeDraftIds = new Set(stagedEntries.filter(entry => entry.entityPath[0] === 'trafficRules')
    .map(entry => entry.entityPath[1]));
  const effectiveKeys = new Set(targets.map(removalRowKey));
  const pendingTargets = [...pending.values()].filter(target =>
    savedKeys.has(removalRowKey(target)) && activeDraftIds.has(target.ruleId)
    && !effectiveKeys.has(removalRowKey(target)));
  const pendingKeys = new Set(pendingTargets.map(removalRowKey));
  const visibleTargets = [
    ...targets.filter(target => !pendingKeys.has(removalRowKey(target))
      && removed.get(removalRowKey(target)) !== target.snapshot),
    ...pendingTargets,
  ].sort((a, b) => (rowOrder.get(removalRowKey(a)) ?? rowOrder.size)
    - (rowOrder.get(removalRowKey(b)) ?? rowOrder.size));
  const grouped = new Map<string, RuleRemovalTarget[]>();
  for (const target of visibleTargets) {
    const items = grouped.get(target.ruleId);
    if (items) items.push(target);
    else grouped.set(target.ruleId, [target]);
  }
  const search = query.trim().toLowerCase();
  const matching = [...grouped.values()].flatMap(occurrences => {
    const target = occurrences[0];
    const key = removalRowKey(target);
    const isPending = pendingKeys.has(key);
    const rule = (isPending ? savedById : byId).get(target.ruleId);
    if (!rule) return [];
    const label = rule.remarks?.trim() || t(ruleTypeNameKey(rule.type));
    const restriction = occurrences.length > 1 ? t('rules.removeMultipleMatches')
      : target.block ? t('rules.removeLastValue') : undefined;
    const conds = ruleConditions(rule);
    const values = occurrences.flatMap(item => conds[item.condIndex]?.values ?? []);
    return search && ![label, ...values].some(text => text.toLowerCase().includes(search))
      ? [] : [{ key, target, label, restriction, isPending, enabled: rule.enabled }];
  });

  const close = () => {
    if (!inFlight.current) useDialogStore.getState().closeInstance(instanceId);
  };
  const openEditor = (target: RuleRemovalTarget) => {
    if (inFlight.current || !useDialogStore.getState().hasInstance(instanceId)) return;
    close();
    useNavStore.getState().navigate('rules');
    useDialogStore.getState().open({ kind: 'rule', ruleId: target.ruleId, initialPlane: 'route' });
  };
  const remove = async (target: RuleRemovalTarget, label: string, button: HTMLButtonElement) => {
    if (target.block || readOnly || inFlight.current) return;
    const key = removalRowKey(target);
    const scope = button.closest('dialog');
    inFlight.current = true;
    setBusy(key);
    setAnnouncement('');
    try {
      const canAnnounce = configWriteFeedback();
      const result = await submitRuleRemoval(target, subject, t('rules.removeFromRule') + ' · ' + label);
      if (!useDialogStore.getState().hasInstance(instanceId)) return;
      if (result.kind === 'saved' || (result.kind === 'staged' && result.disposition !== 'ignored')) {
        if (result.kind === 'staged' && result.disposition === 'manual') {
          setPending(current => new Map(current).set(key, target));
          setAnnouncement(t('home.stagedOnlyBadge'));
        } else {
          setRemoved(current => new Map(current).set(key, target.snapshot));
          setAnnouncement(t('rules.removeFromRuleDone'));
          if (result.kind === 'saved' && canAnnounce()) toast.success(t('rules.removeFromRuleDone'));
        }
        if (scope?.isConnected && (document.activeElement === button || document.activeElement === document.body)) {
          scope.querySelector<HTMLInputElement>('.pp-tools input')?.focus({ preventScroll: true });
        }
      } else if (result.kind === 'blocked') {
        toast.error(t(result.reason === 'lastValue' ? 'rules.removeLastValue'
          : result.reason === 'readOnly' ? 'connections.privacyHidden' : 'rules.removeRuleConflict'));
      } else if (result.kind === 'failed') {
        toast.error(t('rules.removeFromRuleFail'));
      }
      // The staged writer owns its conflict/error receipt. Keep the card open on ignored.
    } finally {
      inFlight.current = false;
      if (useDialogStore.getState().hasInstance(instanceId)) setBusy(null);
    }
  };

  return (
    <Modal title={t('rules.removeFromRule')} titleId={titleId} className="form-dialog-material rule-removal-picker"
      onClose={close} closeDisabled={busy !== null} icon={<RuleValueRemoveIcon />}
      footer={<button type="button" className="btn ghost" disabled={busy !== null} onClick={close}>
        {t('common.close')}
      </button>}
    >
      {readOnly ? <p className="card-sub">{t('connections.privacyHidden')}</p> : <>
        <div className="card-sub" style={{ marginTop: -4 }}>
          {t(ruleTypeNameKey(subject.type))} · <bdi>{subject.value}</bdi>
        </div>
        <RuleTargetSearch query={query} onChange={setQuery} label={t('rules.pickSearchPh')} />
        <div className="proc-pick-list">
          {matching.length === 0 && <div className="proc-pick-empty">
            {t(visibleTargets.length === 0 ? 'rules.removeRuleEmpty' : 'rules.pickNoMatch')}
          </div>}
          <span className="sr-only" role="status">{announcement}</span>
          {matching.map(({ key, target, label, restriction, isPending, enabled }) => (
            <div key={key} className="proc-pick-row" data-rule-remove-target={target.ruleId}
              data-rule-remove-condition={target.condIndex}>
              <span className="pp-main">
                <span className="pp-nm">{label}</span>
                {restriction && <span className="pp-path">{restriction}</span>}
              </span>
              {!enabled && <span className="pill region">{t('rules.pickDisabledTag')}</span>}
              {isPending ? (
                <span className="pill region" data-rule-remove-status="staged">{t('home.stagedOnlyBadge')}</span>
              ) : restriction ? (
                <button type="button" className="btn ghost sm rule-append-action" data-rule-remove-edit
                  aria-disabled={busy !== null || undefined} onClick={() => openEditor(target)}>
                  {t('rules.editTitle')}
                </button>
              ) : (
                <button type="button" className="btn ghost sm rule-append-action" data-rule-remove-action
                  aria-disabled={busy !== null || undefined} aria-busy={busy === key || undefined}
                  aria-label={`${t('rules.removeValueAction')} · ${label}`}
                  onClick={(event) => { void remove(target, label, event.currentTarget); }}>
                  <RuleValueRemoveIcon width={14} />{t(busy === key ? 'common.saving' : 'rules.removeValueAction')}
                </button>
              )}
            </div>
          ))}
        </div>
      </>}
    </Modal>
  );
}
