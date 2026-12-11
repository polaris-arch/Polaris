import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from '@/lib/error-handler';
import type { SubscriptionCreateInput } from '@/contracts/subscription-create-operation';
import { settleSubscriptionCreateCompletion, subscriptionCreateIsCancellable } from '@/contracts/subscription-create-operation';
import { subscriptionErrorDetail } from '@/domain/subscription-error-text';
import { useAppStore } from '@/store/app-store';
import { useSubscriptionCreateOperationStore } from '@/store/subscription-create-operation-store';
import { useDialogStore } from './dialog-store';
import {
  clearSubscriptionCreateOperationIdAfterTerminal,
  retainSubscriptionCreateOperationIdAfterStartError,
} from './subscription-create-operation-id';
import { openTrackedSubscriptionCreateRecovery } from '@/store/subscription-create-recovery';

interface Options {
  instanceId: string;
  onAdded?: (subId: string) => void;
  /** The form's dirty-state close path when this is not an active create operation. */
  requestFormClose: () => void;
  /** Edit-save is also a close-critical direct write, but has no operation snapshot. */
  externalCloseLocked: boolean;
}

/** A failed publication must be handed to a visible retry surface before the form may leave. */
export function subscriptionCreateNeedsVisiblePublicationRecovery(
  phase: string | undefined,
  completionFailed: boolean,
): boolean {
  return phase === 'succeeded' && completionFailed;
}

/** Shared close gate consumed by Modal (X/ESC/scrim) and the footer action. */
export function subscriptionCreateCloseLocked({
  starting, cancelling, phase, externalCloseLocked, completionFailed,
}: {
  starting: boolean;
  cancelling: boolean;
  phase?: string;
  externalCloseLocked: boolean;
  completionFailed?: boolean;
}): boolean {
  // succeeded is still close-critical until loadConfig has published the committed subscription
  // and the continuation selects its tab. It is not user-cancellable at that point either.
  return starting || cancelling || phase === 'committing' || (phase === 'succeeded' && !completionFailed) || externalCloseLocked;
}

/** Keeps backend-owned create lifecycle out of the subscription field form. */
export function useSubscriptionCreateDialogOperation({
  instanceId, onAdded, requestFormClose, externalCloseLocked,
}: Options) {
  const { t } = useTranslation();
  // This state must precede every selector that closes over it. In production TDZ is observable
  // during the very first render, before any effect or event handler can run.
  const [operationId, setOperationId] = useState<string | null>(null);
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((s) => s.closeInstance);
  const hasInstance = useDialogStore((s) => s.hasInstance);
  const createStart = useSubscriptionCreateOperationStore((s) => s.start);
  const createCancel = useSubscriptionCreateOperationStore((s) => s.cancel);
  const clearTerminal = useSubscriptionCreateOperationStore((s) => s.clearTerminal);
  const claimTerminalAnnouncement = useSubscriptionCreateOperationStore((s) => s.claimTerminalAnnouncement);
  const loadConfig = useAppStore((s) => s.loadConfig);
  const [starting, setStarting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [completionFailed, setCompletionFailed] = useState(false);
  const startInFlight = useRef(false);
  const cancelInFlight = useRef(false);
  const handledTerminal = useRef<{ operationId: string; revision: number } | null>(null);
  const activeOperation = useSubscriptionCreateOperationStore((s) =>
    operationId ? s.snapshots[operationId] ?? null : null,
  );
  const operationBusy = activeOperation != null && !activeOperation.terminal;
  const closeLocked = subscriptionCreateCloseLocked({
    starting,
    cancelling,
    phase: activeOperation?.phase,
    externalCloseLocked,
    completionFailed,
  });

  useEffect(() => {
    if (!activeOperation?.terminal) return;
    if (handledTerminal.current?.operationId === activeOperation.operationId
        && handledTerminal.current.revision === activeOperation.revision) return;
    handledTerminal.current = { operationId: activeOperation.operationId, revision: activeOperation.revision };
    if (activeOperation.phase === 'cancelled') {
      clearTerminal(activeOperation.operationId);
      if (clearSubscriptionCreateOperationIdAfterTerminal(activeOperation.phase)) setOperationId(null);
      closeInstance(instanceId);
      return;
    }
    if (activeOperation.phase === 'failed') {
      const shouldToast = claimTerminalAnnouncement(activeOperation.operationId, activeOperation.revision);
      clearTerminal(activeOperation.operationId);
      // Terminal attempts are not idempotency candidates. A later form submit must own a new id;
      // only an explicitly uncertain start response keeps its id for status/list reattachment.
      if (clearSubscriptionCreateOperationIdAfterTerminal(activeOperation.phase)) setOperationId(null);
      setCancelling(false);
      cancelInFlight.current = false;
      if (shouldToast) toast.error(subscriptionErrorDetail(activeOperation.error ?? {}, t, 'sub.previewFail'));
      return;
    }
    if (activeOperation.phase !== 'succeeded' || !activeOperation.result) return;
    void (async () => {
      await loadConfig(true);
      // A vanished form must leave the terminal available to the next renderer hydrate. Marking
      // handled before this point would make a successful backend commit invisible forever.
      const completion = settleSubscriptionCreateCompletion({
        result: activeOperation.result!,
        publishedSubscriptions: useAppStore.getState().config?.subscriptions,
        hasInstance: () => hasInstance(instanceId),
        claimAnnouncement: () => claimTerminalAnnouncement(activeOperation.operationId, activeOperation.revision),
        onPublished: () => onAdded?.(activeOperation.result!.subscription.id),
      });
      if (completion.status === 'unpublished') {
        // Do not close or toast success after a force-load that did not actually publish this
        // atomic commit. Keeping the tracked terminal enables a later renderer recovery retry.
        console.error('[subscription-create] committed subscription was not published to app store');
        toast.error(t('common.configLoadFail'));
        setCompletionFailed(true);
        return;
      }
      if (completion.status === 'gone') return;
      clearTerminal(activeOperation.operationId);
      closeInstance(instanceId);
      if (completion.toastKey) toast.success(t(completion.toastKey));
    })().catch((error) => {
      console.error('[subscription-create] completion refresh failed:', error);
      setCompletionFailed(true);
    });
  }, [activeOperation, claimTerminalAnnouncement, clearTerminal, closeInstance, hasInstance, instanceId, loadConfig, onAdded, t]);

  const start = async (subscription: SubscriptionCreateInput) => {
    if (starting || cancelling || operationBusy || startInFlight.current) return;
    startInFlight.current = true;
    setStarting(true);
    // A response-lost retry must use the exact caller-owned id. The backend then returns the
    // existing snapshot idempotently instead of registering a second writer.
    const nextOperationId = operationId ?? crypto.randomUUID();
    setOperationId(nextOperationId);
    try {
      await createStart(nextOperationId, subscription);
    } catch (error) {
      // `UncertainSubscriptionCreateStartError` retains the id in the store and must be retried
      // idempotently. A definitive start failure (including status/list absence) is safe to retry
      // as a brand-new operation instead.
      if (!retainSubscriptionCreateOperationIdAfterStartError(error)) setOperationId(null);
      throw error;
    } finally {
      startInFlight.current = false;
      setStarting(false);
    }
  };

  const requestClose = () => {
    if (closeLocked) return;
    if (activeOperation && subscriptionCreateNeedsVisiblePublicationRecovery(activeOperation.phase, completionFailed)) {
      // The form can now leave, but only by handing the still-tracked terminal to a visible task
      // which offers publication retry. It must never become recoverable only after a renderer
      // restart.
      openTrackedSubscriptionCreateRecovery(activeOperation);
      requestFormClose();
      return;
    }
    if (!activeOperation || !subscriptionCreateIsCancellable(activeOperation)) {
      requestFormClose();
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('sub.cancelCreateTitle'),
        message: (t) => t('sub.cancelCreateMsg'),
        confirmLabel: (t) => t('sub.cancelCreate'),
        danger: true,
        onConfirm: async () => {
          if (cancelInFlight.current) return;
          cancelInFlight.current = true;
          setCancelling(true);
          closeInstance(confirmId);
          try {
            const next = await createCancel(activeOperation.operationId);
            if (!next.terminal) {
              cancelInFlight.current = false;
              setCancelling(false);
            }
          } catch (error) {
            console.error('[subscription-create] cancel failed:', error);
            cancelInFlight.current = false;
            setCancelling(false);
            toast.error(t('sub.previewFail'));
          }
        },
      },
    });
  };

  return { start, requestClose, activeOperation, operationBusy, starting, cancelling, closeLocked };
}
