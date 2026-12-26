import { useEffect, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { useTranslation } from 'react-i18next';
import type { PendingApplyResult, ProxyLifecycleEvent, TakeoverApplyOwner } from '@/contracts/types';
import type { ProxyErrorTranslate } from '@/domain/proxy-error-text';
import { api } from '@/ipc';
import { toast } from '@/lib/error-handler';
import { useAppStore } from '@/store/app-store';
import { dispatchSavedApply, useStagedConfigStore, type ApplyNowResult } from '@/store/staged-config-store';
import type { RestartPrompt } from '@/components/dialogs/restart-apply-reasons';
import { useImpactConfirmation } from '@/components/dialogs/use-impact-confirmation';
import { useRuntimeApplyReconciliation } from './use-runtime-apply-reconciliation';
import {
  APPLY_CONFIRM_TIMEOUT_MS,
  applyOutcome,
  applyReceiptState,
  mergeNativeRetirements,
  nativeRetirementsAfterLifecycle,
  preserveNativeRetirements,
  settleAppliedFailure,
  runtimePersistenceRetryAvailable,
  runtimePersistenceRecoveryEnded,
  applyStateOnLifecycle,
  composeBarView,
  hasPendingWork,
  pendingChangesCount,
  pendingPhaseOf,
  stagedPhaseOf,
  dismissApplyState,
  type BarActionId,
  type ApplyState,
} from './pending-bar-logic';

/** One owner for lifecycle events and saved-config retries in each mounted app shell. */
export function usePendingApply() {
  const { t } = useTranslation();
  const pending = useAppStore((s) => s.pendingChanges);
  /** 「立即应用」保存后请求 HOT；仅确认重启时允许中断连接。核没在跑时没有应用对象，故那颗整颗不渲染（见 BarInput.coreRunning）。 */
  const coreRunning = useAppStore((s) => s.proxyStatus?.running ?? false);
  const coreGeneration = useAppStore((s) => s.proxyStatus?.mainGeneration);
  const stagedEntries = useStagedConfigStore((s) => s.entries);
  const saveStatus = useStagedConfigStore((s) => s.saveStatus);

  const [apply, setApplyState] = useState<ApplyState>({
    phase: 'idle',
    reason: null,
  });
  const latestApply = useRef(apply);
  latestApply.current = apply;
  // Receipts can race a delayed native-debt push. Preserve both original owners at the setter boundary.
  const setApply = useRef<Dispatch<SetStateAction<ApplyState>>>((update) => setApplyState((state) => {
    const next = typeof update === 'function' ? update(state) : update;
    const folded = next === state ? state : preserveNativeRetirements(state, next);
    latestApply.current = folded;
    return folded;
  })).current;
  const [restartPrompt, setRestartPrompt] = useState<RestartPrompt | null>(null);
  const impactChoice = useImpactConfirmation();
  const applyRequest = useRef<{
    awaitingReply: boolean;
    cancelled: boolean;
    intentGeneration: number | undefined;
    runtimeGeneration: number | undefined;
    precedingSave: PendingApplyResult | null;
    early: ProxyLifecycleEvent[];
    earlyGeneration: number | undefined;
    earlyStopped: boolean;
  } | null>(null);
  const lifecycleReady = useRef<Promise<void> | null>(null);
  // Adapt the existing minimal translator contract without widening its optional argument.
  const simpleT: ProxyErrorTranslate = (key, fallback) =>
    fallback === undefined ? t(key) : t(key, fallback);
  const translateRef = useRef(simpleT);
  translateRef.current = simpleT;

  const reconciliation = useRuntimeApplyReconciliation(apply, setApply, applyRequest, simpleT);

  // Await actual listener registration before issuing Apply; plain start/error broadcasts have
  // no action ownership and therefore must not decide this request's outcome.
  useEffect(() => {
    let disposed = false;
    let offLifecycle: (() => void) | undefined;
    const ready = api.proxy.onLifecycleReady((data) => {
      if (data.terminal === true && (data.phase === 'ready' || data.kind === 'stop' && data.phase === 'stopped')) {
        void api.proxy.getStatus().then((live) => {
          if (!disposed) {
            useAppStore.getState().confirmNativeRetirementEnd(data, live);
            setApply((state) => nativeRetirementsAfterLifecycle(state, data, live));
          }
        }).catch(() => undefined);
      }
      const request = applyRequest.current;
      if (!request) return;
      if (data.kind === 'stop' && data.terminal === true && data.phase === 'stopped'
          && Number.isSafeInteger(data.mainGeneration)
          && data.mainGeneration >= (request.earlyGeneration ?? Number.POSITIVE_INFINITY)) {
        request.cancelled = true;
        setApply((state) => state.reconciling || state.hostReconciling
          ? { ...state, reconciling: false, hostReconciling: false,
            ...(state.host && state.host.phase !== 'settled'
              ? { host: { ...state.host, phase: 'failed', superseded: true } } : {}) } : state);
      }
      if (request.awaitingReply) {
        // Payload retention is bounded, but generation knowledge must never be evicted.
        // Observe explicit Stop against the floor at arrival, before raising it: replaying
        // later from the maximum floor alone would hide an already-observed neutral cancel.
        if (Number.isSafeInteger(data.mainGeneration) && data.mainGeneration > 0) {
          const previous = request.earlyGeneration;
          if (data.kind === 'stop' && data.terminal === true && data.phase === 'stopped'
              && previous !== undefined && data.mainGeneration > previous) {
            request.earlyStopped = true;
          }
          if (data.mainGeneration > (previous ?? 0)) request.earlyGeneration = data.mainGeneration;
        }
        request.early = [...request.early, data].slice(-32);
        return;
      }
      setApply((state) => applyStateOnLifecycle(state, data, translateRef.current) ?? state);
    }).then((off) => {
      if (disposed) off();
      else offLifecycle = off;
    });
    lifecycleReady.current = ready;
    void ready.catch(() => undefined); // onApply reports the registration failure, no unhandled rejection.
    return () => {
      disposed = true;
      offLifecycle?.();
      applyRequest.current = null;
      lifecycleReady.current = null;
    };
  }, []);

  // A running core alone may be a successor or the old generation. A lost attributed event
  // therefore ends as unconfirmed/failed, preserving the existing retry path without false success.
  useEffect(() => {
    if (apply.phase !== 'applying' || apply.applyId === undefined) return;
    const request = applyRequest.current;
    const timer = setTimeout(() => {
      void api.proxy.getStatus().catch(() => null).then(() => {
        if (applyRequest.current !== request) return;
        setApply((state) => state.phase === 'applying' && state.applyId === apply.applyId
          ? preserveNativeRetirements(state, { phase: 'failed', reason: null }) : state);
      });
    }, APPLY_CONFIRM_TIMEOUT_MS);
    return () => clearTimeout(timer);
  }, [apply.phase, apply.applyId]);

  // A Home exit switch publishes without this bar; its success clears only the pending set.
  const pendingDebt = hasPendingWork(pending) || !!pending.nativeRetirements?.length;
  useEffect(() => {
    setApply((state) => settleAppliedFailure(state, pendingDebt));
  }, [pendingDebt, apply]);

  const pendingPhase = pendingPhaseOf(apply.phase, pending);
  const view = composeBarView({
    stagedPhase: stagedPhaseOf(saveStatus, stagedEntries.length),
    pendingPhase,
    reconnectScheduled: apply.applyId !== undefined,
    stagedCount: stagedEntries.length,
    pendingCount: pendingChangesCount(pending),
    applyError: apply.reason,
    coreRunning,
    coreGeneration,
    persistenceRetryAvailable: runtimePersistenceRetryAvailable(apply),
    host: apply.host,
    nativeRetirements: mergeNativeRetirements(apply, pending.nativeRetirements).nativeRetirements,
    nativeChecking: apply.nativeChecking,
    configurationDurable: apply.configurationDurable,
    coreCommitted: coreRunning && apply.mainGeneration === coreGeneration && apply.coreState === 'committed',
    configurationPending: pending.restartDeferred,
    savedSettingsRevertAvailable: !!pending.savedSettingsRevertToken,
    persistenceRetrying: apply.persistenceRetrying,
    persistenceOwnerPending: !!apply.coreRecovery && apply.coreRecovery.selectionIntentGeneration === undefined,
    persistenceOnly: apply.persistenceOnly,
    persistenceRecoveryEnded: apply.persistenceRecoveryEnded,
  });

  const onApply = async (restartConfirmation?: string, persistenceTransactionId?: string, impactConfirmation?: string, hostRetry = false, takeoverOwner?: TakeoverApplyOwner): Promise<void> => {
    if (applyRequest.current?.awaitingReply || apply.phase === 'applying'
        || apply.host?.phase === 'pending' && !apply.host.superseded) return;
    if (hostRetry && useStagedConfigStore.getState().entries.length > 0) return;
    const hostDebt = apply.host !== undefined && apply.host.phase !== 'settled';
    const hostCandidate = hostRetry ? { draft: useStagedConfigStore.getState().entries,
      config: useAppStore.getState().config } : null;
    const sameHostCandidate = () => hostCandidate !== null
      && useStagedConfigStore.getState().entries === hostCandidate.draft
      && useAppStore.getState().config === hostCandidate.config;
    const retainingRecovery = persistenceTransactionId !== undefined
      && apply.coreRecovery?.transactionId === persistenceTransactionId;
    setRestartPrompt(null);
    if (impactConfirmation === undefined) impactChoice.dismiss();
    else impactChoice.hide();
    const generation = useAppStore.getState().proxyStatus?.mainGeneration;
    const initial: ApplyState = preserveNativeRetirements(mergeNativeRetirements(apply, pending.nativeRetirements), { ...(hostDebt || retainingRecovery ? apply : {}), phase: 'applying', reason: null,
      ...(hostDebt || retainingRecovery ? { reconciling: false } : {}),
      ...(hostDebt ? { host: { ...apply.host!, superseded: true }, hostReconciling: false } : {}),
      persistenceOnly: persistenceTransactionId !== undefined || (hostDebt && apply.persistenceOnly === true),
      transactionId: persistenceTransactionId ?? (hostDebt ? apply.transactionId : undefined),
      ...(Number.isSafeInteger(generation) && (generation ?? 0) > 0 ? { mainGeneration: generation } : {}) });
    const request = { awaitingReply: true, cancelled: false,
      intentGeneration: undefined as number | undefined,
      runtimeGeneration: initial.mainGeneration,
      precedingSave: useStagedConfigStore.getState().savedRuntimeApply,
      early: [] as ProxyLifecycleEvent[],
      earlyGeneration: initial.mainGeneration, earlyStopped: false };
    applyRequest.current = request;
    setApply(initial);
    try {
      if (!lifecycleReady.current) throw new Error('APPLY_LIFECYCLE_LISTENER_UNAVAILABLE');
      await lifecycleReady.current;
      if (applyRequest.current !== request) return;
      if (request.cancelled) {
        request.awaitingReply = false;
        setApply({ ...initial, phase: initial.coreRecovery ? 'durabilityPending' : 'idle',
          reason: null, reconciling: false, hostReconciling: false });
        return;
      }
      if (hostRetry && !sameHostCandidate()) {
        request.awaitingReply = false;
        setApply({ ...initial, phase: initial.coreRecovery ? 'durabilityPending' : 'idle',
          reason: null, reconciling: !!initial.coreRecovery });
        return;
      }
      const onDispatch = (precedingSave: PendingApplyResult | null) => {
        request.precedingSave = precedingSave;
        return applyRequest.current === request && !request.cancelled && (!hostRetry || sameHostCandidate());
      };
      const dispatch = (invoke: () => Promise<PendingApplyResult>) => dispatchSavedApply(invoke, onDispatch)
        .then<ApplyNowResult>((receipt) => receipt
          ? { ...receipt, saved: true, applyId: receipt.applyId ?? undefined }
          : { status: null, saved: false });
      const result = hostRetry || takeoverOwner
        ? await dispatch(() => takeoverOwner
          ? api.proxy.applyPendingChanges(undefined, takeoverOwner)
          : api.proxy.applyPendingChanges())
        : persistenceTransactionId === undefined
          ? await (impactConfirmation === undefined
            ? useStagedConfigStore.getState().applyNow(restartConfirmation, undefined, onDispatch)
            : useStagedConfigStore.getState().applyNow(undefined, impactConfirmation, onDispatch))
          : await dispatch(() => api.proxy.retryRuntimePersistence(persistenceTransactionId));
      if (applyRequest.current !== request) return;
      request.awaitingReply = false;
      if (!result.saved) {
        setApply(hostDebt ? { ...initial, phase: initial.coreRecovery ? 'durabilityPending' : 'idle',
          reason: null, reconciling: !!initial.coreRecovery } : preserveNativeRetirements(initial, { phase: 'idle', reason: null }));
        return;
      }
      // Every saved receipt may report older native owners, including a rejected or superseded new attempt.
      setApply((state) => mergeNativeRetirements(state, result.nativeRetirements));
      if ((result.status === 'hotApplied' || result.status === 'hotDurabilityPending' || result.status === 'unconfirmed'
          || result.status === 'hostEffectsPending' || result.status === 'hostEffectsFailed' || result.status === 'nativeCleanupUnknown')
          && (request.cancelled || (request.earlyGeneration ?? 0) > (initial.mainGeneration ?? 0))) {
        request.early = [];
        setApply({ ...initial, phase: 'failed', reason: t('home.pendingHotUnconfirmed') });
        return;
      }
      if (persistenceTransactionId !== undefined
          && (result.transactionId !== persistenceTransactionId
            || !['hotApplied', 'hotDurabilityPending', 'hostEffectsPending', 'hostEffectsFailed', 'nativeCleanupUnknown', 'conflict', 'rejected', 'unconfirmed'].includes(result.status ?? ''))) {
        request.early = [];
        setApply({ ...initial, phase: 'failed', reason: t('home.pendingHotUnconfirmed') });
        return;
      }
      if (result.status === 'impactConfirmationRequired') {
        request.early = [];
        if (hostRetry && !sameHostCandidate()) {
          if (result.impactConfirmation) void api.proxy.cancelRuntimeImpact(result.impactConfirmation).catch(() => null);
          setApply({ ...initial, phase: 'failed', reason: t('home.pendingHotConflict'),
            reconciling: !!initial.coreRecovery });
          return;
        }
        if (request.cancelled || !impactChoice.offer(result)) {
          if (result.impactConfirmation) void api.proxy.cancelRuntimeImpact(result.impactConfirmation).catch(() => null);
          setApply({ ...initial, phase: 'failed', reason: t('home.pendingHotUnconfirmed') });
          return;
        }
        setApply(hostDebt ? { ...initial, phase: initial.coreRecovery ? 'durabilityPending' : 'idle',
          reason: null, reconciling: !!initial.coreRecovery } : preserveNativeRetirements(initial, { phase: 'idle', reason: null }));
        return;
      }
      if (result.status === 'restartRequired') {
        request.early = [];
        // Missing/empty token must never turn into implicit restart permission.
        if (!result.restartConfirmation) {
          setApply({ ...initial, phase: 'failed', reason: t('home.pendingHotUnconfirmed') });
          return;
        }
        // The user already accepted the interruption in the originating dialog: use this exact token, no second prompt.
        if (takeoverOwner) return void onApply(result.restartConfirmation);
        setRestartPrompt({ token: result.restartConfirmation, reasons: result.reasons ?? [] });
        setApply(hostDebt ? { ...initial, phase: initial.coreRecovery ? 'durabilityPending' : 'idle',
          reason: null, reconciling: !!initial.coreRecovery } : preserveNativeRetirements(initial, { phase: 'idle', reason: null }));
        return;
      }
      const reconcileOwnerKnown = Number.isSafeInteger(result.runtimeGeneration) && (result.runtimeGeneration ?? 0) > 0
        && Number.isSafeInteger(result.selectionIntentGeneration) && (result.selectionIntentGeneration ?? -1) >= 0;
      request.intentGeneration = result.selectionIntentGeneration;
      request.runtimeGeneration = result.runtimeGeneration ?? initial.mainGeneration;
      const outcome = applyOutcome(result.status, result.reasons);
      let next: ApplyState = { ...initial, phase: outcome.phase,
        reason: outcome.phase === 'failed' && outcome.toast ? t(outcome.toast.key) : null,
        transactionId: result.transactionId ?? initial.transactionId,
        persistenceRecoveryEnded: persistenceTransactionId !== undefined
          && runtimePersistenceRecoveryEnded(result.status, result.reasons),
        mainGeneration: result.runtimeGeneration ?? initial.mainGeneration,
        reconciling: !request.cancelled && (initial.coreRecovery !== undefined
          || reconcileOwnerKnown && !!result.transactionId && (result.status === 'hotDurabilityPending' || result.status === 'unconfirmed')) };
      // Legacy hotApplied already confirmed durability; an explicit false never borrows that meaning.
      const receipt = result.status === 'hotApplied' && result.transactionId !== undefined && result.configurationDurable !== false
        ? { ...result, configurationDurable: true } : result;
      next = applyReceiptState(next, receipt, true);
      if (result.status === 'nativeCleanupUnknown' && !next.nativeRetirements?.length) {
        next = { ...next, phase: 'failed', reason: t('home.pendingHotUnconfirmed') };
      }
      next.hostReconciling = !request.cancelled && reconcileOwnerKnown && next.host?.phase === 'pending';
      if ((result.status === 'hostEffectsPending' || result.status === 'hostEffectsFailed')
          && (!result.hostExecutionId || !reconcileOwnerKnown)) {
        next = { ...next, phase: 'failed', reason: t('home.pendingHotUnconfirmed'), hostReconciling: false, outcomeUnknown: true };
      }
      if (outcome.phase === 'applying') {
        if (typeof result.applyId !== 'number' || !Number.isSafeInteger(result.applyId) || result.applyId <= 0) {
          next = preserveNativeRetirements(initial, { phase: 'failed', reason: null });
        } else {
          next.applyId = result.applyId;
          if (request.earlyStopped) {
            next = preserveNativeRetirements(initial, { phase: 'idle', reason: null });
          } else {
            // A retained old terminal cannot settle below a newer observation that overflow
            // evicted. Missing payload remains pending for a future owned event or timeout.
            next.mainGeneration = request.earlyGeneration;
            for (const event of request.early) next = applyStateOnLifecycle(next, event, translateRef.current) ?? next;
          }
        }
      }
      request.early = [];
      next = preserveNativeRetirements(mergeNativeRetirements(latestApply.current, useAppStore.getState().pendingChanges.nativeRetirements), next);
      setApply(next);
      if (outcome.toast) toast[outcome.toast.kind](t(outcome.toast.key));
    } catch (error) {
      if (applyRequest.current !== request) return;
      request.awaitingReply = false;
      request.early = [];
      setApply({ ...initial, phase: 'failed', reason: null, reconciling: !request.cancelled && !!initial.coreRecovery });
      console.error('[PendingChangesBar] Apply failed:', error);
    }
  };

  const clearFailure = () => setApply(state => state.phase === 'failed' ? dismissApplyState(state) : state);

  const applyTakeover = (owner: TakeoverApplyOwner) => {
    const current = applyRequest.current;
    void onApply(undefined, undefined, undefined, false, owner);
    if (applyRequest.current !== current && useAppStore.getState().applyRequested === owner) {
      useAppStore.getState().setApplyRequested(null);
    }
  };

  const runApplyAction = (id: Exclude<BarActionId, 'reset' | 'revertSaved' | 'save' | 'retrySave'>) => {
    switch (id) {
      case 'apply':
      case 'retryApply':
        void onApply();
        return;
      case 'retryPersistence':
        if (reconciliation.hasSaveRecovery || apply.host && (apply.coreRecovery || apply.host.phase !== 'settled')) void reconciliation.retryPersistence();
        else if (apply.transactionId) void onApply(undefined, apply.transactionId);
        return;
      case 'retryHost':
        void onApply(undefined, undefined, undefined, true);
        return;
      case 'checkHost':
        reconciliation.checkHost();
        return;
      case 'checkNative':
        void reconciliation.checkNative();
        return;
      case 'dismissApply':
        setApply(dismissApplyState);
        return;
    }
  };

  return {
    t, pending, stagedEntries, saveStatus, pendingPhase, view,
    apply, clearFailure, runApplyAction, onApply, applyTakeover,
    restartPrompt, setRestartPrompt, impactChoice,
  };
}
