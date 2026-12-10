import type { ProxyStatus } from '@/contracts/types';
import i18n from '@/i18n';
import { api } from '@/ipc';
import { IpcError } from '@/ipc/ipc-client';
import { toast } from '@/lib/error-handler';
import { builtinRuleRepairErrorText } from './action-error-text';

interface RepairPrompt {
  title: string;
  message: string;
  confirmLabel: string;
  onConfirm: (close: () => void) => Promise<void>;
}

type OpenRepairPrompt = (prompt: RepairPrompt) => () => boolean;

let openPrompt: (() => void) | undefined;
let isPromptOpen: (() => boolean) | undefined;
let currentTags: string[] = [];
let lastObservedStatus: ProxyStatus | undefined;
let shownKey: string | undefined;
let repairing = false;
let lifecycleBusy = false;

function present(): void {
  if (!openPrompt || lifecycleBusy || repairing || !currentTags.length || isPromptOpen?.()) return;
  const key = JSON.stringify(currentTags);
  if (shownKey === key) return;
  shownKey = key;
  openPrompt();
}

/** The same status read confirms the damage and that the Core has settled. */
export function observeBuiltinRuleRepair(status: ProxyStatus): void {
  lastObservedStatus = status;
  lifecycleBusy = status.lifecycleBusy === true || status.starting === true;
  if (!status.builtinRuleTags) return;
  const next = [...new Set(status.builtinRuleTags)].sort();
  if (next.length !== currentTags.length || next.some((tag, index) => currentTags[index] !== tag)) {
    currentTags = next;
  }
  if (!currentTags.length) {
    shownKey = undefined;
  } else if (!repairing && isPromptOpen?.()) {
    // The open prompt covers the current damage, including updates since it opened.
    shownKey = JSON.stringify(currentTags);
  }
  present();
}

export function hasBuiltinRuleRepairNotice(): boolean {
  return currentTags.length > 0;
}

/** The next explicit Connect can reoffer the same unresolved damage. */
export function rearmBuiltinRuleRepair(): void {
  if (!isPromptOpen?.()) shownKey = undefined;
}

export function attachBuiltinRuleRepair(t: (key: string) => string, open: OpenRepairPrompt): () => void {
  const show = () => {
    isPromptOpen = open({
      title: t('resources.repairBuiltinTitle'),
      message: t('resources.repairBuiltinMessage'),
      confirmLabel: t('resources.resetBuiltin'),
      onConfirm: async (close) => {
        if (repairing) return;
        const submitted = currentTags;
        if (submitted.length) {
          try {
            const outcome = await resetBuiltinRuleResources(submitted);
            if (outcome === 'online') toast.success(t('resources.resetBuiltinDone'));
            else if (outcome === 'unconfirmed') toast.warning(t('resources.repairBuiltinUnconfirmed'));
          } catch (error) {
            toast.error(builtinRuleRepairErrorText(error, t));
            // A transition can claim the lifecycle after the snapshot that opened this prompt.
            if (error instanceof IpcError && error.code === 'RESOURCE_LIFECYCLE_BUSY') return;
          }
        }
        close();
        if (currentTags.some((tag) => !submitted.includes(tag))) present();
      },
    });
  };
  openPrompt = show;
  present();
  return () => {
    if (openPrompt === show) openPrompt = undefined;
  };
}

function hasLiveTunnel(status: ProxyStatus): boolean {
  return status.running || status.starting === true || status.iosSystemVpn !== undefined
    || status.androidSystemVpn !== undefined;
}

/** A live repair needs the exact resource transaction's durable runtime readback. */
export async function resetBuiltinRuleResources(tags?: readonly string[]): Promise<'offline' | 'online' | 'unconfirmed'> {
  if (repairing) return 'unconfirmed';
  const submitted = tags ?? currentTags;
  repairing = true;
  try {
    const result = await api.ruleResources.resetBuiltin('all', tags);
    if (!result?.ok) throw new Error(i18n.t('resources.resetBuiltinFailed'));
    const beforeRead = lastObservedStatus;
    const status = await api.proxy.getStatus().catch(() => null);
    if (!status) return 'unconfirmed';
    // The reset itself emits a status refresh. Accept matching confirmation
    // without overwriting an observation that arrived during this read.
    const observedDuringRead = lastObservedStatus !== beforeRead ? lastObservedStatus : undefined;
    if (!observedDuringRead) observeBuiltinRuleRepair(status);
    const repaired = result.repairedTags;
    if (!repaired?.length || tags?.some((tag) => !repaired.includes(tag))) return 'unconfirmed';
    const receipt = result.runtimeApply;
    if (receipt && (!receipt.ok || receipt.status !== 'hotApplied' || receipt.configurationDurable !== true
      || receipt.runtimeGeneration === undefined)) return 'unconfirmed';
    const observations = observedDuringRead ? [status, observedDuringRead] : [status];
    const confirmed = observations.every((observation) => observation.builtinRuleTags?.length === 0
      && (receipt ? observation.running && observation.mainGeneration === receipt.runtimeGeneration
        : !hasLiveTunnel(observation)));
    return confirmed ? (receipt ? 'online' : 'offline') : 'unconfirmed';
  } finally {
    repairing = false;
    if (currentTags.some((tag) => !submitted.includes(tag))) present();
  }
}
