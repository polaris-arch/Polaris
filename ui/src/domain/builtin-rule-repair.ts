import type { ProxyStatus } from '@/contracts/types';
import { api } from '@/ipc';
import { toast } from '@/lib/error-handler';

interface RepairNotice {
  builtinRuleTags?: readonly string[];
}

interface RepairPrompt {
  title: string;
  message: string;
  confirmLabel: string;
  onConfirm: () => Promise<void>;
}

type OpenRepairPrompt = (prompt: RepairPrompt) => () => boolean;

let openPrompt: (() => void) | undefined;
let isPromptOpen: (() => boolean) | undefined;
let currentTags: string[] = [];
let shownKey: string | undefined;
let repairing = false;

function present(): void {
  if (!openPrompt || repairing || !currentTags.length || isPromptOpen?.()) return;
  const key = JSON.stringify(currentTags);
  if (shownKey === key) return;
  shownKey = key;
  openPrompt();
}

/** Only the backend's confirmed built-in tags can open a repair prompt. */
export function observeBuiltinRuleRepair(notice: RepairNotice): void {
  if (!notice.builtinRuleTags) return;
  currentTags = [...new Set(notice.builtinRuleTags)].sort();
  if (!currentTags.length) {
    shownKey = undefined;
  } else if (isPromptOpen?.() || repairing) {
    // A fresh notice can update the retry target without stacking prompts.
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
    const promptedTags = currentTags;
    isPromptOpen = open({
      title: t('resources.repairBuiltinTitle'),
      message: t('resources.repairBuiltinMessage'),
      confirmLabel: t('resources.resetBuiltin'),
      onConfirm: async () => {
        const tags = promptedTags.filter((tag) => currentTags.includes(tag));
        if (repairing || !tags.length) return;
        repairing = true;
        try {
          if (await resetBuiltinRuleResources(tags)) toast.success(t('resources.resetBuiltinDone'));
          else toast.warning(t('resources.repairBuiltinUnconfirmed'));
        } catch {
          toast.error(t('resources.resetBuiltinFailed'));
        } finally {
          repairing = false;
        }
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
export async function resetBuiltinRuleResources(tags?: readonly string[]): Promise<boolean> {
  const result = await api.ruleResources.resetBuiltin('all', tags);
  if (!result?.ok) throw new Error('Built-in rule reset failed');
  const status = await api.proxy.getStatus().catch(() => null);
  if (!status) return false;
  observeBuiltinRuleRepair(status);
  const repaired = result.repairedTags;
  if (!repaired?.length || tags?.some((tag) => !repaired.includes(tag))) return false;
  if (status.builtinRuleTags?.length) return false;
  const receipt = result.runtimeApply;
  if (!receipt) return !hasLiveTunnel(status);
  return status.running && receipt.ok && receipt.status === 'hotApplied' && receipt.configurationDurable === true
    && receipt.runtimeGeneration !== undefined && receipt.runtimeGeneration === status.mainGeneration;
}
