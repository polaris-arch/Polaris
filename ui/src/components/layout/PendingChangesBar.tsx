// HOT receipts settle directly; only explicit restart scheduling uses the existing attributed lifecycle path.
/**
 * 全局待应用/待保存操作条（原型 `.pending-bar`：CSS prototype.css:551-564 / markup L2447-2455 / 行为 L3277-3310）。
 *
 * **为什么在 layout 而不在 Home**（P2，spec §2.6 P1 / U-6）：待应用差集是**全局**语义 —— 规则页、设置页、
 * 节点页都能产生它。此前它是 `HomeScreen` 的内联卡片（靠 `screens.css` 的 `#s-home > .pending-bar`
 * override 掉 docked 专有属性），后果是「在设置页改完东西看不到任何反馈」。现挂 `AppShell` 的 `<main>` 内、
 * `.main-scroll` 与 `<StatusBar />` 之间 —— 与 `AppUpdateBanner`（`main` 顶）分居 flex 列两端，中间
 * `.main-scroll` 吸收剩余高度，两者互不挤压。因是 `main` 的直接子元素，**结构上不可能跨到侧栏上**（原型注释）。
 *
 * # 条的态 = 两个正交维度的合成，不是一个状态机（spec §2.4）
 *
 * - **A：staged**（前端，磁盘之前）—— 来自 `staged-config-store`，「重置 / 保存」作用于它。
 * - **B：pending**（磁盘 vs 运行核）—— 来自 `store.pendingChanges` + 本次 apply 的生命周期，「立即应用」作用于它。
 *
 * 硬塞成一个状态机会得到 16 个态里 8 个不可达（spec 原话）。故文案与按钮集全部由纯函数
 * `composeBarView(A, B)` 派生，本组件只负责「取两个维度的值 + 把动作接回去」。
 *
 * `.show` uses the content height so localized labels and actions can wrap.
 *
 * # 「应用中…」的收场不由 `applyPendingChanges` 的返回值定（C-8 / spec §2.5 Q8）
 *
 * `applied` 只意味着 `schedule_restart()` 已排程，**重启到底成没成走的是另一条通道**。故点完「立即应用」
 * 后条进 `applying`、不报成功。
 *
 * **收场只接受 `event:proxyLifecycle` 的本次 applyId + 有效 generation**：
 * restart 的中间 stopped 不收场；匹配的 terminal ready/failed 才决定结果。
 * 较新的显式 stop 中性取消本次等待。无归属的 started/error 广播不能证明本次 Apply 完成。
 * 监听先注册，早于命令回执到达的事件先有界缓存，再绑定回执里的 force_restart_seq。
 *
 * `.err` 态（原型 `:531`/`:534`，此前是**零使用点的死 CSS**）：toast 是 fire-and-forget（2.2s 自动消失），
 * 失败信息一闪即逝；条本身转红才是持续可见的那一份。重试 / 忽略即清红 —— 条只反映**最近一次**尝试的
 * 结果，不累积历史失败。
 */

import { useEffect, useLayoutEffect, useRef, useState, type Dispatch, type SetStateAction } from 'react';
import { useTranslation } from 'react-i18next';
import { useAppStore } from '@/store/app-store';
import { dispatchSavedApply, useStagedConfigStore, type ApplyNowResult } from '@/store/staged-config-store';
import { StagedConflictDialog } from '@/components/dialogs/StagedConflictDialog';
import { api } from '@/ipc';
import { useRuntimeApplyReconciliation } from '@/components/layout/use-runtime-apply-reconciliation';
import { RestartApplyDialog, type RestartPrompt } from '@/components/dialogs/RestartApplyDialog';
import { ImpactApplyDialog } from '@/components/dialogs/ImpactApplyDialog';
import { useImpactConfirmation } from '@/components/dialogs/use-impact-confirmation';
import { toast } from '@/lib/error-handler';
import { cn } from '@/lib/utils';
import { useConfirmTwice } from '@/lib/confirm-twice';
import type { PendingApplyResult, ProxyLifecycleEvent, TakeoverApplyOwner } from '@/contracts/types';
import type { ProxyErrorTranslate } from '@/domain/proxy-error-text';
import {
  APPLY_CONFIRM_TIMEOUT_MS,
  advanceRestartReadbackFloor,
  restartEvidenceSurvivesReadback,
  applyOutcome,
  applyReceiptState,
  mergeNativeRetirements,
  nativeRetirementsAfterLifecycle,
  preserveNativeRetirements,
  dismissApplyState,
  settleAppliedFailure,
  runtimePersistenceRetryAvailable,
  runtimePersistenceRecoveryEnded,
  applyStateOnLifecycle,
  composeBarView,
  hasPendingWork,
  pendingChangesCount,
  pendingConfigDetails,
  pendingNodeGroups,
  pendingPhaseOf,
  stagedPhaseOf,
  type ApplyState,
  type BarActionId,
} from './pending-bar-logic';

const ACTION_LABEL: Record<BarActionId, string> = {
  reset: 'home.pendingResetBtn',
  revertSaved: 'home.pendingRevertSavedSettings',
  save: 'home.pendingSaveBtn',
  apply: 'home.pendingApplyBtn',
  retryApply: 'home.pendingRetryBtn',
  dismissApply: 'home.pendingIgnoreBtn',
  retrySave: 'home.pendingRetrySaveBtn',
  retryPersistence: 'home.pendingRetryPersistenceBtn',
  retryHost: 'home.pendingRetryHostBtn',
  checkHost: 'home.pendingCheckHostBtn',
  checkNative: 'home.pendingCheckNativeBtn',
};

/** 实心主按钮与其他动作区分。断流的那颗永远是主按钮。 */
const PRIMARY_ACTIONS: ReadonlySet<BarActionId> = new Set<BarActionId>(['apply', 'retryApply', 'retryPersistence', 'retryHost']);

/**
 * 「重置」的原地二次确认 key（原型 :4070 `reset-pending` → `confirmTwice(t,'放弃全部待应用改动？',…)`）。
 *
 * 为什么只有这一颗要闸：本条常驻主界面底部，重置与「保存」「立即应用」并排且同尺寸，一次误点
 * **丢光全部未保存编辑**；而 popover 里的逐条 `pd-x` 撤销（:296-303）只丢一条，不设闸。
 * 其余动作（保存/应用/重试/忽略）都不销毁用户输入，不该分摊弹窗疲劳。
 */
const RESET_KEY = 'reset-pending';
const REVERT_SAVED_KEY = 'revert-saved-proxy-settings:';

export default function PendingChangesBar() {
  const { t } = useTranslation();
  const pending = useAppStore((s) => s.pendingChanges);
  /** 「立即应用」保存后请求 HOT；仅确认重启时允许中断连接。核没在跑时没有应用对象，故那颗整颗不渲染（见 BarInput.coreRunning）。 */
  const coreRunning = useAppStore((s) => s.proxyStatus?.running ?? false);
  const coreGeneration = useAppStore((s) => s.proxyStatus?.mainGeneration);
  const servers = useAppStore((s) => s.servers);
  const stagedEntries = useStagedConfigStore((s) => s.entries);
  const saveStatus = useStagedConfigStore((s) => s.saveStatus);
  const conflict = useStagedConfigStore((s) => s.conflict);
  const applyRequested = useAppStore((s) => s.applyRequested);
  /** B 维度里属于「这一次 apply」的那部分。`reason` 只在 `failed` 时有意义。 */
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
    earlyStoppedGeneration: number | undefined;
    restartReadbackFloor: number | undefined;
  } | null>(null);
  const lifecycleReady = useRef<Promise<void> | null>(null);
  // Adapt the existing minimal translator contract without widening its optional argument.
  const simpleT: ProxyErrorTranslate = (key, fallback) =>
    fallback === undefined ? t(key) : t(key, fallback);
  const translateRef = useRef(simpleT);
  translateRef.current = simpleT;
  /** 明细 popover 开合（原型 `.pd-pop`）。 */
  const [detailOpen, setDetailOpen] = useState(false);
  const { armed, confirmTwice } = useConfirmTwice();
  const barRef = useRef<HTMLDivElement>(null);
  const n = pendingChangesCount(pending);
  const configDetails = detailOpen && pending.restartDeferred ? pendingConfigDetails(pending, t) : null;

  /* 点外部 / Esc 关闭（对齐首页出口选单、节点页 add-menu 的既有模式）。 */
  useEffect(() => {
    if (!detailOpen || typeof document === 'undefined') return;
    const onDown = (e: MouseEvent) => {
      if (!barRef.current?.contains(e.target as Node)) setDetailOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setDetailOpen(false);
    };
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onKey);
    };
  }, [detailOpen]);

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
      request.restartReadbackFloor = advanceRestartReadbackFloor(
        request.restartReadbackFloor, useAppStore.getState().proxyStatus?.mainGeneration,
      );
      if (restartEvidenceSurvivesReadback(data.mainGeneration, request.restartReadbackFloor)
          && data.kind === 'stop' && data.terminal === true && data.phase === 'stopped'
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
            request.earlyStoppedGeneration = data.mainGeneration;
          }
          if (data.mainGeneration > (previous ?? 0)) request.earlyGeneration = data.mainGeneration;
        }
        request.early = [...request.early, data].slice(-32);
        return;
      }
      setApply((state) => {
        if (applyRequest.current !== request || state.phase !== 'applying') return state;
        const floor = advanceRestartReadbackFloor(
          request.restartReadbackFloor, useAppStore.getState().proxyStatus?.mainGeneration,
        );
        if (!restartEvidenceSurvivesReadback(data.mainGeneration, floor)) return state;
        return applyStateOnLifecycle(state, data, translateRef.current) ?? state;
      });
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

  const view = composeBarView({
    stagedPhase: stagedPhaseOf(saveStatus, stagedEntries.length),
    pendingPhase: pendingPhaseOf(apply.phase, pending),
    reconnectScheduled: apply.applyId !== undefined,
    stagedCount: stagedEntries.length,
    pendingCount: n,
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
  /* 冲突弹窗（Q8-b 第 4 步）。挂在条上而不是 DialogHost 栈里：它的生命周期完全由 store 的
     `conflict` 字段决定（保存那一步开、裁决/取消关），走命令式 push/pop 会多出一个能与该字段
     分叉的真值。渲染位置无所谓 —— `Modal` 是原生 `<dialog>` + top-layer。
     **必须排在 `view.visible` 早退之前**：条被隐藏时弹窗也得能显示，否则用户会遇到
     「点了保存什么也没发生」。 */
  const conflictDialog =
    conflict === null ? null : (
      <StagedConflictDialog
        conflicts={conflict}
        onResolve={(ids) => void useStagedConfigStore.getState().resolveConflict(ids)}
        onDismiss={() => useStagedConfigStore.getState().dismissConflict()}
      />
    );

  const onSave = async () => {
    await useStagedConfigStore.getState().save();
  };

  const onApply = async (restartConfirmation?: string, persistenceTransactionId?: string, impactConfirmation?: string, hostRetry = false, takeoverOwner?: TakeoverApplyOwner) => {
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
      earlyGeneration: initial.mainGeneration, earlyStoppedGeneration: undefined as number | undefined,
      restartReadbackFloor: initial.mainGeneration };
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
          request.restartReadbackFloor = advanceRestartReadbackFloor(
            request.restartReadbackFloor, useAppStore.getState().proxyStatus?.mainGeneration,
          );
          if (request.earlyStoppedGeneration !== undefined
              && restartEvidenceSurvivesReadback(request.earlyStoppedGeneration, request.restartReadbackFloor)) {
            next = preserveNativeRetirements(initial, { phase: 'idle', reason: null });
          } else {
            // A retained terminal below a newer event or independent Core status
            // cannot end this Apply. Status itself is never completion evidence.
            next.mainGeneration = request.earlyGeneration;
            for (const event of request.early) {
              if (restartEvidenceSurvivesReadback(event.mainGeneration, request.restartReadbackFloor)) {
                next = applyStateOnLifecycle(next, event, translateRef.current) ?? next;
              }
            }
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

  const runAction = (id: BarActionId): void => {
    switch (id) {
      case 'reset':
        // 原地二次点击（`lib/confirm-twice.ts`），不弹窗 —— 见 RESET_KEY 头注。
        confirmTwice(RESET_KEY, () => useStagedConfigStore.getState().reset());
        return;
      case 'revertSaved': {
        const token = pending.savedSettingsRevertToken;
        if (!token) return;
        confirmTwice(REVERT_SAVED_KEY + token, () => {
          void api.proxy.revertSavedSettings(token).then(
            reverted => {
              if (reverted) setApply(state => state.phase === 'failed' ? dismissApplyState(state) : state);
              else toast.error(t('common.saveFailed'));
            },
            () => toast.error(t('common.saveFailed')),
          );
        });
        return;
      }
      case 'save':
      case 'retrySave':
        void onSave();
        return;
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

  // 确认框已确认「立即生效」的一次性请求：直接应用已保存候选（不保存草稿），跳过「立即应用」与重启二次确认。
  // onApply 守卫不放行（已有 apply 在飞等）时不换 applyRequest，意图保留到守卫状态变化后再消费。
  useEffect(() => {
    if (!applyRequested) return;
    const current = applyRequest.current;
    void onApply(undefined, undefined, undefined, false, applyRequested);
    if (applyRequest.current !== current && useAppStore.getState().applyRequested === applyRequested) {
      useAppStore.getState().setApplyRequested(null);
    }
  }, [applyRequested, apply.phase, apply.host?.phase, apply.host?.superseded]);
  const barVisible = view.visible || restartPrompt !== null || impactChoice.prompt !== null;
  useLayoutEffect(() => {
    const bar = barRef.current;
    const win = bar?.closest<HTMLElement>('.win');
    if (!bar || !win) return;

    const syncHeight = () => win.style.setProperty('--pending-bar-h', `${bar.getBoundingClientRect().height}px`);
    syncHeight();
    const observer = new ResizeObserver(syncHeight);
    observer.observe(bar, { box: 'border-box' });
    return () => {
      observer.disconnect();
      win.style.removeProperty('--pending-bar-h');
    };
  }, [barVisible]);
  if (!barVisible) return conflictDialog;

  /** 转圈只挂在「正在跑的那颗」上：保存在飞 → 保存钮，重启在飞 → 立即应用钮。 */
  const spins = (id: BarActionId): boolean =>
    (id === 'save' && saveStatus === 'saving') || (id === 'apply' && apply.phase === 'applying');

  return (
    <div
      className={cn('pending-bar show', view.err && 'err')}
      role="status"
      aria-live="polite"
      ref={barRef}
    >
      <span className="pb-ic" aria-hidden>
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
          <path d="M10.3 3.9 2.4 18a1.9 1.9 0 0 0 1.7 2.9h15.8A1.9 1.9 0 0 0 21.6 18L13.7 3.9a1.9 1.9 0 0 0-3.4 0Z" strokeLinejoin="round" />
          <path d="M12 9v4" strokeLinecap="round" />
          <circle cx="12" cy="16.6" r="0.9" fill="currentColor" stroke="none" />
        </svg>
      </span>
      {/* `.pb-tx` 一直带着 `cursor:pointer`（prototype.css:564）却没有任何 onClick —— 假可点。
          真正缺的不是把手型去掉，而是它本该开的那个明细：「3 项待应用」不说是哪三项，用户没法判断
          现在重启值不值。接上 popover 后手型才名副其实。 */}
      <button
        type="button"
        className="pb-tx"
        aria-expanded={detailOpen}
        aria-haspopup="true"
        data-tip={t('home.pendingDetailTip')}
        onClick={() => setDetailOpen((v) => !v)}
      >
        <b>{t(view.titleKey, view.titleVars)}</b>
        {view.accountDetailKeys?.map(key => <div key={key}>{t(key)}</div>)}
        {view.detailKey !== '' && <div>{t(view.detailKey)}</div>}
      </button>
      <div className="pb-acts" data-revert-pair={view.actions.length === 2 && view.actions[0].id === 'revertSaved'}>
        {view.actions.map((a) => {
          // 武装态：翻实心红（`.btn.confirming`）+ 换文案，与原型 confirmTwice 对文字按钮的两条动作一致。
          const arming = (a.id === 'reset' && armed === RESET_KEY)
            || (a.id === 'revertSaved' && armed === REVERT_SAVED_KEY + pending.savedSettingsRevertToken);
          return (
            <button
              key={a.id}
              type="button"
              className={cn(
                'btn sm',
                a.id === 'revertSaved' ? 'warn-action' : PRIMARY_ACTIONS.has(a.id) ? 'flow' : 'ghost',
                arming && 'confirming',
              )}
              disabled={a.disabled}
              onClick={() => runAction(a.id)}
            >
              {spins(a.id) && <span className="spinner" />}
              {arming ? t(a.id === 'reset' ? 'home.pendingResetConfirm' : 'common.confirm')
                : t(a.id === 'dismissApply' && apply.persistenceRecoveryEnded ? 'home.pendingExitPersistenceRecoveryBtn' : ACTION_LABEL[a.id])}
            </button>
          );
        })}
      </div>
      {detailOpen && (
        <div className="pd-pop" role="group">
          {view.titleKey === 'home.pendingNativeCleanupUnknown' && (
            <div className="card-sub" style={{ padding: '6px 8px', whiteSpace: 'normal', overflowWrap: 'anywhere' }}>
              <b>{t(view.titleKey)}</b>
              {view.accountDetailKeys?.map(key => <p key={key}>{t(key)}</p>)}
              <p>{t('home.pendingNativeCleanupDetail')}</p>
            </div>
          )}
          {/* 待保存组：逐条可撤销（FR-3）+ 逐条标生效类别（FR-9）。撤销走「移除后重放」，
              效果等价于「这一条从未加入过」。 */}
          {stagedEntries.length > 0 && (
            <div>
              <div className="pd-h">{t('home.pendingGroupStaged')}</div>
              {stagedEntries.map((e) => (
                <div className="pd-row" key={e.id}>
                  <span className="dot idle" aria-hidden />
                  <span className="pd-l" data-tip={e.label}>
                    {e.label}
                  </span>
                  <button
                    type="button"
                    className="pd-x"
                    data-tip={t('home.pendingRevertOne')}
                    aria-label={t('home.pendingRevertOne')}
                    onClick={() => {
                      // 原型 `:4072` 撤销后 notify「已撤销该项改动」。缺它时唯一反馈是「这一行消失了」——
                      // 与「点歪了、点到别的行」在观感上无从区分，而这条动作不可撤销（撤销没有撤销）。
                      useStagedConfigStore.getState().revert(e.id);
                      toast.success(t('home.pendingRevertedOne'));
                    }}
                  >
                    <svg viewBox="0 0 24 24" width="13" height="13" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round">
                      <path d="M5 5l14 14M19 5L5 19" />
                    </svg>
                  </button>
                </div>
              ))}
            </div>
          )}
          {configDetails && (
            <div>
              {configDetails.heading && <div className="pd-h">{configDetails.heading}</div>}
              {configDetails.rows.map(row => (
                <div className="pd-row" key={row}>
                  <span style={{ overflowWrap: 'anywhere' }}>{row}</span>
                </div>
              ))}
            </div>
          )}
          {/* 三组的顺序、标签与 id 回落与移动端明细同一份；只在 popover 开着时推导。 */}
          {pendingNodeGroups(pending, servers).map((g) => (
            <div key={g.key}>
              <div className="pd-h">{t(g.labelKey)}</div>
              {g.rows.map((r) => (
                <div className="pd-row" key={r.id}>
                  <span className="dot idle" aria-hidden />
                  <span className="pd-l" data-tip={r.name}>
                    {r.name}
                  </span>
                </div>
              ))}
            </div>
          ))}
        </div>
      )}
      {conflictDialog}
      {impactChoice.prompt !== null && (
        <ImpactApplyDialog prompt={impactChoice.prompt}
          onDismiss={impactChoice.dismiss}
          onConfirm={() => { if (impactChoice.prompt) void onApply(undefined, undefined, impactChoice.prompt.token); }} />
      )}
      {restartPrompt !== null && (
        <RestartApplyDialog prompt={restartPrompt}
          onDismiss={() => {
            setRestartPrompt(null);
            void api.proxy.cancelRuntimeRestart(restartPrompt.token)
              .catch(() => toast.error(t('errors.operationFailed')));
          }}
          onConfirm={() => void onApply(restartPrompt.token)} />
      )}
    </div>
  );
}
