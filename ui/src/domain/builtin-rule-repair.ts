import type { ProxyStatus } from '@/contracts/types';
import i18n from '@/i18n';
import { api } from '@/ipc';
import { IpcError } from '@/ipc/ipc-client';
import { toast } from '@/lib/error-handler';
import { builtinRuleRepairErrorText } from './action-error-text';
import type { ConfirmText } from './confirm-text';

interface RepairPrompt {
  title: ConfirmText;
  message: ConfirmText;
  confirmLabel: ConfirmText;
  onConfirm: (close: () => void) => Promise<void>;
}

type OpenRepairPrompt = (prompt: RepairPrompt) => () => boolean;
type ReadProxyStatus = () => Promise<ProxyStatus | null>;

let openPrompt: (() => void) | undefined;
let isPromptOpen: (() => boolean) | undefined;
let currentTags: string[] = [];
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

export function attachBuiltinRuleRepair(
  t: (key: string) => string,
  open: OpenRepairPrompt,
  readProxyStatus: ReadProxyStatus,
): () => void {
  const show = () => {
    isPromptOpen = open({
      title: (translate) => translate('resources.repairBuiltinTitle'),
      message: (translate) => translate('resources.repairBuiltinMessage'),
      confirmLabel: (translate) => translate('resources.resetBuiltin'),
      onConfirm: async (close) => {
        if (repairing) return;
        const submitted = currentTags;
        if (submitted.length) {
          try {
            const outcome = await resetBuiltinRuleResources(readProxyStatus, submitted);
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

function isSettledOffline(status: ProxyStatus): boolean {
  return !status.running && status.starting !== true && status.lifecycleBusy !== true
    && status.iosSystemVpn === undefined && status.androidSystemVpn === undefined;
}

/** A live repair needs the exact resource transaction's durable runtime readback. */
export async function resetBuiltinRuleResources(
  readProxyStatus: ReadProxyStatus,
  tags?: readonly string[],
): Promise<'offline' | 'online' | 'unconfirmed'> {
  if (repairing) return 'unconfirmed';
  const submitted = tags ?? currentTags;
  repairing = true;
  try {
    const result = await api.ruleResources.resetBuiltin('all', tags);
    if (!result?.ok) throw new Error(i18n.t('resources.resetBuiltinFailed'));
    // The post-reset read shares the ordering of all lifecycle/event reads.
    const status = await readProxyStatus();
    if (!status || status.builtinRuleTags?.length !== 0) return 'unconfirmed';
    const repaired = result.repairedTags;
    if (!repaired?.length || tags?.some((tag) => !repaired.includes(tag))) return 'unconfirmed';
    const receipt = result.runtimeApply;
    if (!receipt) return isSettledOffline(status) ? 'offline' : 'unconfirmed';
    return status.running && receipt.ok && receipt.status === 'hotApplied' && receipt.configurationDurable === true
      && receipt.runtimeGeneration !== undefined && receipt.runtimeGeneration === status.mainGeneration
      ? 'online' : 'unconfirmed';
  } finally {
    repairing = false;
    if (currentTags.some((tag) => !submitted.includes(tag))) present();
  }
}
