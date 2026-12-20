import type { TFunction } from 'i18next';
import type { ServerSwitchReceipt } from '@/contracts/server-switch';
import type { ToastImpl } from '@/lib/error-handler';

/** Report only what the backend confirmed about the live core. */
export function switchReceiptFeedback(
  receipt: ServerSwitchReceipt,
  node: string,
  t: TFunction,
): { tone: 'success' | 'info' | 'warning' | 'error'; text: string } | null {
  switch (receipt.status) {
    case 'applied': return { tone: 'success', text: t('home.switchedToast', { node }) };
    case 'pending': return { tone: 'info', text: t('home.switchPending', { node }) };
    case 'restarting': return { tone: 'info', text: t('home.switchRestarting', { node }) };
    case 'notRunning': return null;
    case 'unconfirmed': return { tone: 'warning', text: t('home.switchUnconfirmed', { node }) };
    case 'deferred': return { tone: 'warning', text: t('home.switchRequiresApply', { node }) };
    case 'rejected': return { tone: 'error', text: t('home.switchError') };
    case 'superseded': return null;
  }
}

// Each window owns only its latest local selection, including while the store
// is awaiting config readback. An error from another window cannot match it.
let currentSelection: {
  intent?: number;
  earlyRejection?: number;
  onRejected: () => void;
} | undefined;

export function beginSwitchReceiptFeedback(onRejected: () => void) {
  const selection: NonNullable<typeof currentSelection> = { onRejected };
  currentSelection = selection;
  // True means this receipt is superseded or its rejection was already delivered.
  return (receipt: ServerSwitchReceipt | null): boolean => {
    if (currentSelection !== selection) return true;
    const intent = receipt?.selectionIntentGeneration;
    if (receipt?.status !== 'pending' || intent === undefined) {
      currentSelection = undefined;
      return false;
    }
    selection.intent = intent;
    if (selection.earlyRejection !== intent) return false;
    receiveSwitchRejection(intent);
    return true;
  };
}

export function receiveSwitchRejection(intent: string | number | undefined): void {
  const selection = currentSelection;
  if (!selection || typeof intent !== 'number' || !Number.isSafeInteger(intent)) return;
  if (selection.intent === undefined) {
    selection.earlyRejection = Math.max(selection.earlyRejection ?? intent, intent);
    return;
  }
  if (selection.intent !== intent) return;
  currentSelection = undefined;
  selection.onRejected();
}

export function beginSwitchToast(t: TFunction, toast: ToastImpl) {
  const reconcile = beginSwitchReceiptFeedback(() => toast.error(t('home.switchError')));
  return (receipt: ServerSwitchReceipt | null, node: string): void => {
    if (reconcile(receipt) || !receipt) return;
    const feedback = switchReceiptFeedback(receipt, node, t);
    if (feedback) toast[feedback.tone](feedback.text);
  };
}
