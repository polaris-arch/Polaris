import { useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactElement } from 'react';
import { NavRulesIcon, PlusIcon } from '@/components/Icons';
import { RuleValueRemoveIcon } from '@/icons/RuleValueRemoveIcon';
import { revealElement } from '@/components/reveal';
import { useDismissableLayer } from '../back-stack';
import { ChevronDownIcon, DuplicateIcon, EditIcon, SearchIcon } from '../screens/rules/Primitives';

export type RuleActionStatus = { readonly kind: 'added' | 'removed' | 'staged' | 'alert'; readonly text: string };
export interface ConnectionRuleTarget {
  readonly id: string;
  readonly ruleId: string;
  readonly snapshot: string;
  readonly label: string;
  readonly description: string;
  readonly search: readonly string[];
  readonly disabled: boolean;
  readonly containsStatus?: 'added' | 'staged';
  readonly removalPending?: boolean;
  readonly onConfirm?: () => Promise<RuleActionStatus>;
  readonly onEdit?: () => boolean;
}
export interface ConnectionActionSubject {
  readonly id: string;
  readonly label: string;
  readonly value: string;
  readonly copyLabel: string;
  readonly onCopy: () => void;
  readonly onNewRule?: () => void;
  readonly targets: readonly ConnectionRuleTarget[];
  readonly removalTargets: readonly ConnectionRuleTarget[];
}
export interface ConnectionRowActionsVM {
  readonly subjects: readonly ConnectionActionSubject[];
  readonly subjectLabel: string;
  readonly rulesLabel: string;
  readonly createLabel: string;
  readonly existingLabel: string;
  readonly unavailableLabel: string;
  readonly emptyLabel: string;
  readonly searchLabel: string;
  readonly noMatchLabel: string;
  readonly confirmLabel: string;
  readonly addedLabel: string;
  readonly stagedLabel: string;
  readonly copyBusy: boolean;
  readonly removeLabel: string;
  readonly removeTargetsLabel: string;
  readonly removeEmptyLabel: string;
  readonly removeConfirmLabel: string;
  readonly editRuleLabel: string;
  readonly ruleChangedLabel: string;
}

type RuleMode = 'add' | 'remove';

// Mirrors the existing node picker threshold for offering a search field.
const SEARCH_MIN_OPTIONS = 8;
const savedRemovalKey = (subject: ConnectionActionSubject, target: ConnectionRuleTarget) =>
  JSON.stringify([subject.id, subject.value, target.id, target.snapshot]);

/** Add or remove exactly one condition value using separate, explicit row commands. */
export function ConnectionRowActions({ vm }: { vm: ConnectionRowActionsVM }): ReactElement | null {
  const id = useId();
  const [kind, chooseKind] = useState(vm.subjects[0]?.id);
  const [mode, setMode] = useState<RuleMode | null>(null);
  const [query, setQuery] = useState('');
  const [failure, setFailure] = useState<string | null>(null);
  const [committing, setCommitting] = useState(false);
  const [adding, setAdding] = useState<string | null>(null);
  const [addReceipts, setAddReceipts] = useState<ReadonlyMap<string, { snapshot: string; kind: 'added' | 'staged' }>>(new Map());
  const [actionStatus, setActionStatus] = useState<string | null>(null);
  const [removedReceipts, setRemovedReceipts] = useState<ReadonlySet<string>>(new Set());
  const [removing, setRemoving] = useState<string | null>(null);
  const commitLock = useRef(false);
  const focusAfterAction = useRef<{ mode: RuleMode; id: string } | null>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const removeTrigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const subject = vm.subjects.find((choice) => choice.id === kind) ?? vm.subjects[0];
  const activeMenu = mode !== null && subject?.onNewRule !== undefined;
  const revealRemove = subject?.onNewRule && (subject.removalTargets.length > 0 || mode === 'remove');
  const focusTrigger = (returnMode: RuleMode | null) =>
    (returnMode === 'remove' ? removeTrigger.current ?? trigger.current : trigger.current)?.focus({ preventScroll: true });
  const closeMenu = (restoreFocus = true) => {
    setMode(null);
    setQuery('');
    setActionStatus(null);
    setAddReceipts((current) => current.size ? new Map() : current);
    if (restoreFocus) focusTrigger(mode);
  };
  // System Back closes the disclosure first without hiding the sheet's UIKit Close.
  useDismissableLayer(activeMenu, closeMenu, 'top', 'inline');
  useLayoutEffect(() => {
    if (!activeMenu) return;
    const first = menu.current?.querySelector<HTMLElement>('button:not(:disabled)');
    if (!first) return;
    first.focus({ preventScroll: true });
    revealElement(first);
  }, [activeMenu, mode]);
  useLayoutEffect(() => {
    if (!subject || !addReceipts.size) return;
    const observed = new Map(subject.targets.map((target) => [target.id, target]));
    const outstanding = new Map(addReceipts);
    for (const [id, receipt] of addReceipts) {
      const target = observed.get(id);
      if (!target || target.containsStatus || target.snapshot !== receipt.snapshot) outstanding.delete(id);
    }
    if (outstanding.size !== addReceipts.size) setAddReceipts(outstanding);
  }, [subject, addReceipts]);
  useLayoutEffect(() => {
    if (!removedReceipts.size) return;
    const outstanding = new Set(vm.subjects.flatMap(subject =>
      subject.removalTargets.map(target => savedRemovalKey(subject, target))
        .filter(key => removedReceipts.has(key))));
    if (outstanding.size !== removedReceipts.size) setRemovedReceipts(outstanding);
  }, [vm.subjects, removedReceipts]);
  useLayoutEffect(() => {
    const focus = focusAfterAction.current;
    if (committing || !focus) return;
    focusAfterAction.current = null;
    if (focus.mode !== mode) return;
    const rowAttribute = mode === 'add' ? 'data-conn-add-row' : 'data-conn-remove-row';
    const actionAttribute = mode === 'add' ? 'data-conn-add-action' : 'data-conn-remove-action';
    const rows = menu.current?.querySelectorAll<HTMLElement>('[' + rowAttribute + ']');
    const row = rows && Array.from(rows).find((item) => item.getAttribute(rowAttribute) === focus.id);
    const next = row?.querySelector<HTMLElement>('[' + actionAttribute + ']') ?? row
      ?? menu.current?.querySelector<HTMLElement>('[' + actionAttribute + ']')
      ?? (mode === 'remove' ? removeTrigger.current : trigger.current);
    next?.focus({ preventScroll: true });
  }, [committing, mode]);
  if (!subject) return null;

  const multiple = vm.subjects.length > 1;
  const receiptKey = (target: ConnectionRuleTarget) => savedRemovalKey(subject, target);
  const hideAfterSave = subject.removalTargets.filter(target => removedReceipts.has(receiptKey(target)));
  const hideRuleIds = new Set(hideAfterSave.map(target => target.ruleId));
  const hiddenTargets = new Set(hideAfterSave.map(target => target.id));
  const removeTargets = subject.removalTargets.filter(target => !hiddenTargets.has(target.id));
  const menuTargets = mode === 'remove' ? removeTargets : subject.targets.filter(target => !hideRuleIds.has(target.ruleId));
  const hasSearch = menuTargets.length >= SEARCH_MIN_OPTIONS;
  const needle = hasSearch ? query.trim().toLowerCase() : '';
  const shown = needle
    ? menuTargets.filter((target) => target.label.toLowerCase().includes(needle) ||
      target.search.some((term) => term.includes(needle)))
    : menuTargets;
  const addKind = (target: ConnectionRuleTarget) => {
    const receipt = addReceipts.get(target.id);
    return target.containsStatus ?? (receipt?.snapshot === target.snapshot ? receipt?.kind : undefined);
  };
  const enabled = shown.filter((target) => !target.disabled || (mode === 'add' && addKind(target) !== undefined));
  const enabledIds = new Set(enabled.map((target) => target.id));
  const blocked = shown.filter((target) => !enabledIds.has(target.id));
  const selectSubject = (next: ConnectionActionSubject) => {
    if (commitLock.current || subject.id === next.id) return;
    chooseKind(next.id);
    setFailure(null);
    closeMenu(false);
  };
  const moveTab = (event: KeyboardEvent<HTMLDivElement>) => {
    if (committing) return;
    const index = vm.subjects.findIndex((choice) => choice.id === subject.id);
    const rtl = getComputedStyle(event.currentTarget).direction === 'rtl';
    const step = event.key === 'ArrowRight' ? rtl ? -1 : 1 : event.key === 'ArrowLeft' ? rtl ? 1 : -1 : 0;
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? vm.subjects.length - 1
      : step ? (index + step + vm.subjects.length) % vm.subjects.length : -1;
    if (next < 0) return;
    event.preventDefault();
    const choice = vm.subjects[next];
    selectSubject(choice);
    document.getElementById(`${id}-tab-${choice.id}`)?.focus();
  };
  const menuKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape' && activeMenu) {
      event.preventDefault();
      event.stopPropagation();
      closeMenu();
      return;
    }
    const editing = event.target === search.current;
    if (editing && event.key !== 'ArrowDown') return;
    const optionSelector = mode === 'add' ? '[data-conn-add-action]' : '[data-conn-remove-action]';
    const options = event.currentTarget.querySelectorAll<HTMLButtonElement>(optionSelector + ':not(:disabled)');
    if (options.length === 0 || !['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    const current = Array.from(options).indexOf(event.target as HTMLButtonElement);
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? options.length - 1
      : event.key === 'ArrowDown' ? (current + 1) % options.length
      : current <= 0 ? options.length - 1 : current - 1;
    options[next]?.focus({ preventScroll: true });
    if (options[next]) revealElement(options[next]);
  };
  const remove = async (target: ConnectionRuleTarget) => {
    if (mode !== 'remove' || commitLock.current || !subject.onNewRule || target.disabled ||
        target.removalPending || removedReceipts.has(receiptKey(target))) return;
    setFailure(null);
    setActionStatus(null);
    if (target.onEdit) {
      if (!target.onEdit()) setFailure(vm.ruleChangedLabel);
      return;
    }
    if (!target.onConfirm) return;
    commitLock.current = true;
    setCommitting(true);
    setRemoving(target.id);
    try {
      const status = await target.onConfirm();
      if (status.kind === 'removed') {
        // Direct/automatic admission may precede store readback. Hide only the
        // accepted old snapshot, never a later version of the rule.
        setRemovedReceipts(current => new Set(current).add(receiptKey(target)));
        setActionStatus(status.text);
      } else if (status.kind === 'staged') {
        setActionStatus(status.text);
      } else if (status.kind === 'alert') {
        setFailure(status.text);
      }
    } finally {
      commitLock.current = false;
      focusAfterAction.current = { mode: 'remove', id: target.id };
      setCommitting(false);
      setRemoving(null);
    }
  };
  const add = async (target: ConnectionRuleTarget) => {
    if (mode !== 'add' || commitLock.current || !subject.onNewRule || target.disabled || hideRuleIds.has(target.ruleId) ||
        addKind(target) || !target.onConfirm) return;
    commitLock.current = true;
    setCommitting(true);
    setAdding(target.id);
    setFailure(null);
    setActionStatus(null);
    try {
      const status = await target.onConfirm();
      if (status.kind === 'added' || status.kind === 'staged') {
        const kind = status.kind;
        // Normally the refreshed rule supplies its badge. The admitted result
        // also covers the exact old snapshot while its readback is catching up.
        setAddReceipts((current) => new Map(current).set(target.id, { snapshot: target.snapshot, kind }));
        setActionStatus(status.text);
      } else if (status.kind === 'alert') {
        setFailure(status.text);
      }
    } finally {
      commitLock.current = false;
      focusAfterAction.current = { mode: 'add', id: target.id };
      setCommitting(false);
      setAdding(null);
    }
  };

  const addOptions = (label: string, targets: readonly ConnectionRuleTarget[], showHeading: boolean) => targets.length > 0 && (
    <div className="mc-conn-target-group" role={showHeading ? 'group' : undefined} aria-label={showHeading ? label : undefined}>
      {showHeading && <div className="mc-sheet-grp" aria-hidden="true">{label}</div>}
      {targets.map((target) => {
        const kind = addKind(target);
        const targetLabel = id + '-rule-' + encodeURIComponent(target.id);
        const actionLabel = targetLabel + '-add';
        return (
          <div key={target.id} className="mc-conn-choice-row mc-conn-add-row" data-conn-add-row={target.id} data-rule-result={kind}
            role="group" aria-labelledby={targetLabel} tabIndex={kind ? -1 : undefined}>
            <span className="mc-sheet-item-tx">
              <span className="mc-conn-target-title" id={targetLabel}>{target.label}</span>
            </span>
            {kind ? <span className={kind === 'staged' ? 'mc-pill warn' : 'mc-pill ok'} data-conn-add-result="">
              {kind === 'staged' ? vm.stagedLabel : vm.addedLabel}
            </span> : !target.disabled && !hideRuleIds.has(target.ruleId) && target.onConfirm ? (
              <button type="button" className="mc-sheet-item mc-conn-rule-confirm" data-conn-add-action=""
                data-sheet-escape="local" aria-labelledby={actionLabel + ' ' + targetLabel}
                aria-busy={adding === target.id || undefined} disabled={committing}
                onClick={() => void add(target)}>
                <PlusIcon aria-hidden="true" /><span id={actionLabel}>{vm.confirmLabel}</span>
              </button>
            ) : null}
          </div>
        );
      })}
    </div>
  );

  const removeOptions = (targets: readonly ConnectionRuleTarget[]) => (
    <div className="mc-conn-target-group">
      <div className="mc-sheet-grp" aria-hidden="true">{vm.removeTargetsLabel}</div>
      {targets.map((target) => {
        const targetLabel = id + '-rule-' + encodeURIComponent(target.id);
        const actionLabel = targetLabel + '-remove';
        return (
          <div key={target.id} className="mc-conn-choice-row" data-conn-remove-row={target.id}
            data-rule-result={target.removalPending ? 'staged' : undefined}
            role="group" aria-labelledby={targetLabel} tabIndex={target.removalPending ? -1 : undefined}>
            <span className="mc-sheet-item-tx">
              <span className="mc-conn-target-title" id={targetLabel}>{target.label}</span>
              {target.description && <span className="mc-sheet-item-sub">{target.description}</span>}
            </span>
            {target.removalPending ? <span className="mc-pill warn">{vm.stagedLabel}</span> : (
              <button type="button" className={`mc-sheet-item mc-conn-rule-confirm${target.onEdit ? '' : ' danger'}`}
                data-conn-remove-action="" data-sheet-escape="local" aria-labelledby={actionLabel + ' ' + targetLabel}
                aria-busy={removing === target.id || undefined} disabled={target.disabled || committing}
                onClick={() => void remove(target)}>
                {target.onEdit ? <EditIcon /> : <RuleValueRemoveIcon />}
                <span id={actionLabel}>{target.onEdit ? vm.editRuleLabel : vm.removeConfirmLabel}</span>
              </button>
            )}
          </div>
        );
      })}
    </div>
  );

  const toggleMenu = (next: RuleMode) => {
    if (mode === next) closeMenu(false);
    else {
      setQuery('');
      setFailure(null);
      setActionStatus(null);
      setAddReceipts((current) => current.size ? new Map() : current);
      setMode(next);
    }
  };

  const menuContent = activeMenu ? (
    <div id={`${id}-menu`} ref={menu} className="mc-conn-rule-menu">
      {mode === 'add' && (
        <button type="button" className="mc-sheet-item mc-conn-new-rule" data-sheet-escape="local"
          onClick={subject.onNewRule} disabled={committing}><PlusIcon /><span>{vm.createLabel}</span></button>
      )}
      {hasSearch && <div className="m-toolbar-search-field mc-conn-rule-search">
        <SearchIcon />
        <input ref={search} type="search" value={query} placeholder={vm.searchLabel} aria-label={vm.searchLabel}
          aria-controls={shown.length > 0 ? `${id}-targets` : undefined} enterKeyHint="search"
          data-sheet-escape="local" onChange={(event) => setQuery(event.currentTarget.value)} />
      </div>}
      {shown.length > 0 ? (
        <div id={`${id}-targets`} className="mc-conn-targets" role="group"
          aria-label={mode === 'remove' ? vm.removeTargetsLabel : vm.existingLabel}>
          {mode === 'remove' ? removeOptions(enabled) : <>
            {addOptions(vm.existingLabel, enabled, false)}
            {addOptions(vm.unavailableLabel, blocked, true)}
          </>}
        </div>
      ) : <p className="mc-sheet-item-sub mc-conn-empty-rules" role={needle ? 'status' : undefined}>
        {needle ? vm.noMatchLabel : mode === 'remove' ? vm.removeEmptyLabel : vm.emptyLabel}
      </p>}
    </div>
  ) : null;

  return (
    <div className="mc-conn-actions">
      {multiple && <div className="mc-seg mc-conn-subject-tabs" role="tablist" aria-label={vm.subjectLabel} onKeyDown={moveTab}>
        {vm.subjects.map((choice) => (
          <button key={choice.id} id={`${id}-tab-${choice.id}`} className="mc-seg-item" type="button" role="tab"
            aria-selected={choice.id === subject.id} aria-controls={`${id}-subject`} tabIndex={choice.id === subject.id ? 0 : -1}
            disabled={committing} onClick={() => selectSubject(choice)}>{choice.label}</button>
        ))}
      </div>}
      <div id={`${id}-subject`} className="mc-conn-value-row" role={multiple ? 'tabpanel' : undefined}
        aria-labelledby={multiple ? `${id}-tab-${subject.id}` : undefined}>
        <div className="mc-conn-value-content">
          {!multiple && <span className="mc-sheet-item-sub">{subject.label}</span>}
          <bdi dir="ltr" className="mc-conn-value">{subject.value}</bdi>
        </div>
        <button type="button" className="mc-sheet-item mc-conn-copy" disabled={vm.copyBusy} aria-busy={vm.copyBusy} onClick={subject.onCopy}>
          <DuplicateIcon />
          <span>{subject.copyLabel}</span>
        </button>
      </div>
      {subject.onNewRule && (
        <div className="mc-conn-rule" onKeyDown={menuKey}>
          <button ref={trigger} type="button" className="mc-sheet-item mc-conn-rule-trigger" disabled={committing}
            aria-expanded={mode === 'add'} aria-controls={mode === 'add' ? `${id}-menu` : undefined}
            data-sheet-escape={mode === 'add' ? 'local' : undefined}
            onClick={() => toggleMenu('add')}><NavRulesIcon aria-hidden="true" /><span>{vm.rulesLabel}</span><ChevronDownIcon /></button>
          {mode === 'add' && menuContent}
          {revealRemove && (
            <button ref={removeTrigger} type="button" className="mc-sheet-item mc-conn-rule-trigger" data-rule-action="remove" disabled={committing}
              aria-expanded={mode === 'remove'} aria-controls={mode === 'remove' ? `${id}-menu` : undefined}
              data-sheet-escape={mode === 'remove' ? 'local' : undefined}
              onClick={() => toggleMenu('remove')}><RuleValueRemoveIcon /><span>{vm.removeLabel}</span><ChevronDownIcon /></button>
          )}
          {mode === 'remove' && menuContent}
          <span className="m-sr-only" role="status">{actionStatus}</span>
          {failure && <p className="mc-error" role="alert">{failure}</p>}
        </div>
      )}
    </div>
  );
}
