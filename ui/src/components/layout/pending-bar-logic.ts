import type { NativeRetirementDebt, PendingApplyResult, PendingNodeChanges, ProxyLifecycleEvent, ServerConfig } from '@/contracts/types';
import { runtimeApplyRejectionReasonKey, tunRollbackKey } from '@/domain/action-error-text';
import { nativeRetirementDebts, mergeNativeRetirementDebts, nativeRetirementEndGeneration } from '@/domain/native-retirement';
import { STAGED_SETTING_LABELS } from '@/components/screens/settings/settings-logic';
import type { TFunction } from 'i18next';
export { nativeRetirementDebts } from '@/domain/native-retirement';
import {
  proxyErrorReason,
  type ProxyErrorTranslate,
} from '@/domain/proxy-error-text';

/**
 * 待应用差集操作条纯逻辑（抽出以便 node 环境 vitest 直测，同 connect-button-state.ts / status-bar-display.ts）。
 *
 * 与组件同居 `components/layout/`：条已从 Home 内联卡片迁到 `AppShell` 的 docked 全局位（P2），
 * 本文件是它的唯一消费方。
 */

/**
 * 操作条计数「N 项待应用」= added + modified + removed —— 三个集合都是「运行核尚未吃进去的差异」，
 * 都能被「立即应用」那颗按钮解决，故都该计入；漏计哪一类，条上的数字就与明细 popover 的行数对不上。
 *
 * 缺字段（核未运行/IPC 降级时的畸形对象）→ 该项按 0 降级，绝不抛。
 */
export function pendingChangesCount(pending: PendingNodeChanges): number {
  return (
    (pending?.added?.length ?? 0) +
    (pending?.modified?.length ?? 0) +
    (pending?.removed?.length ?? 0)
  );
}

/**
 * 条该不该出现 —— **不等于** `pendingChangesCount(pending) > 0`。
 *
 * `restartDeferred` 是「保存只持久化」延后的非节点结构性变更（`mixedPort` / TUN / DNS …）：
 * 它一个节点都不动，三个数组恒空，但确实需要重启才生效。只按计数判可见性，
 * 「保存」在 UI 上就完全无痕 —— 用户保存了、什么也没发生、也没人说还差一步。
 */
export function hasPendingWork(pending: PendingNodeChanges): boolean {
  return pendingChangesCount(pending) > 0 || pending?.restartDeferred === true;
}

/**
 * 明细里的三组节点（桌面 popover 与移动端明细共用，同一份口径）。三组顺序 = 计数口径顺序
 * （`pendingChangesCount`），保证「条上的数字 = 明细行数」逐项对得上；空组不出。
 *
 * 差集里存的是 serverId。节点可能刚被删（差集是快照、servers 是当下）→ 回落显 id 而非空行：
 * 「有一项待应用但说不出是哪个」也比凭空少一行诚实。
 */
export function pendingNodeGroups(
  pending: PendingNodeChanges,
  servers: readonly Pick<ServerConfig, 'id' | 'name'>[],
): { key: string; labelKey: string; rows: { id: string; name: string }[] }[] {
  return [
    { key: 'added', labelKey: 'home.pendingGroupAdded', ids: pending?.added ?? [] },
    { key: 'modified', labelKey: 'home.pendingGroupModified', ids: pending?.modified ?? [] },
    { key: 'removed', labelKey: 'home.pendingGroupRemoved', ids: pending?.removed ?? [] },
  ].filter((g) => g.ids.length > 0).map((g) => ({
    key: g.key,
    labelKey: g.labelKey,
    rows: g.ids.map((id) => ({ id, name: servers.find((s) => s.id === id)?.name ?? id })),
  }));
}

const PENDING_FIELD_LABELS: Readonly<Record<string, string>> = {
  ...STAGED_SETTING_LABELS,
  proxyMode: 'home.pendingConfigRoutingMode',
  proxyModeType: 'home.pendingConfigTakeover',
  httpPort: 'home.pendingConfigHttpPort',
  selectedServerId: 'home.exitNode',
  selectionIntent: 'autoSelect.choose',
  appRoutingEnabled: 'sidebar.appPolicy',
  logLevel: 'logs.currentLevel',
  trafficRules: 'sidebar.rules',
  dnsRules: 'settings.backup.catDnsRules',
  appRules: 'sidebar.appPolicy',
};

const PENDING_MODE_LABELS: Readonly<Record<string, string>> = {
  direct: 'home.routingDirect', smart: 'home.routingSmart', global: 'home.routingGlobal',
  tun: 'settings.section.tun', systemProxy: 'settings.tun.interceptSystemProxy',
  manual: 'settings.tun.interceptManual',
};

/** Only display the safe fields and values projected by the same pending snapshot. */
export function pendingConfigDetails(pending: PendingNodeChanges, t: TFunction): { heading?: string; rows: string[] } {
  const rows = new Set<string>();
  for (const change of pending.configChanges ?? []) {
    if (change.kind === 'scopedExitRoute') {
      rows.add(t('home.pendingScopedExitRoute'));
      continue;
    }
    if (change.kind === 'exit') {
      const exit = (value: typeof change.before) => {
        switch (value.kind) {
          case 'direct': return t('home.routingDirect');
          case 'block': return t('home.routingBlock');
          case 'auto': return t('autoSelect.choose');
          case 'unselected': return t('mobileHome.noNodeSelected');
          case 'node': return value.name ?? t('vpnAuth.unknownNode');
        }
      };
      rows.add(t('home.pendingConfigTransition', {
        label: t('home.exitNode'), before: exit(change.before), after: exit(change.after),
      }));
      continue;
    }
    const labelKey = PENDING_FIELD_LABELS[change.field];
    if (!labelKey) continue;
    const label = t(labelKey);
    if (change.kind === 'rules') {
      const count = (key: string, n: number, name?: string) =>
        n > 0 && (name ? `${t(key, { n })} (${name})` : t(key, { n }));
      const pieces = [
        count('home.pendingRulesAdded', change.added, change.addedName),
        count('home.pendingRulesModified', change.modified, change.modifiedName),
        count('home.pendingRulesRemoved', change.removed, change.removedName),
        change.reordered && t('home.pendingRulesReordered'),
      ].filter(Boolean);
      rows.add(`${label} · ${pieces.join(' · ')}`);
      continue;
    }
    const display = (value: typeof change.before) => {
      if (value === null) return t('common.default');
      if (typeof value === 'boolean') return t(value ? 'home.pendingValueEnabled' : 'home.pendingValueDisabled');
      const modeLabel = PENDING_MODE_LABELS[value];
      return modeLabel ? t(modeLabel) : String(value);
    };
    rows.add(change.before === null && change.after === null
      ? t('home.pendingConfigFieldChanged', { label })
      : t('home.pendingConfigTransition', { label, before: display(change.before), after: display(change.after) }));
  }
  return rows.size > 0
    ? { heading: t('home.pendingGroupConfig'), rows: [...rows] }
    : { rows: [t('home.pendingConfigDetailsUnavailable')] };
}

/** HOT receipt outcomes plus the backward-compatible explicit restart scheduling states. */
export type ApplyStatus = PendingApplyResult['status'];

/** 条的 B 维度里由「这一次 apply」驱动的那部分（§2.4 维度 B 的 applying / applyFailed 两态）。 */
export type ApplyPhase = 'idle' | 'applying' | 'failed' | 'durabilityPending';

export interface ApplyOutcome {
  phase: ApplyPhase;
  /** 顺带的 toast；`null` = 不弹。 */
  toast: { kind: 'info' | 'error'; key: string } | null;
}

/**
 * apply 排程结果 → 条的下一态 + 是否顺带 toast。
 *
 * **`applied` 不再报「已应用」**（spec §2.5 Q8 的第三行）：C-8 —— `apply_pending` 的返回值只表达
 * **排程结果**，`applied` 仅意味着 `schedule_restart()` 已排程，重启到底成没成走的是另一条通道
 * （带 applyId 的 `event:proxyLifecycle`）。此前直接报 success 的写法会在「排程了但核没起来」时
 * 说谎。applied 跟随 applyId 等待重连结果，deferred 留给后端重试，按实际差集显示。
 *
 * `skipped`（核未运行）不是失败，也不进 applying —— 没有重启在飞，下次起核自然纳入，给一次 info 即可。
 * `null`/`undefined`（IPC 失败或未知态）→ 失败态 + error toast，绝不静默吞（点了「立即应用」没反应
 * 与按钮失灵不可区分）。
 */
/**
 * 「应用中…」等多久就去查一次真运行态（兜底出口）。
 *
 * 存在的理由不是「重启可能慢」，而是**有真实失败路径一个事件都不发** —— TUN 模式下重启撞上提权
 * 助手安装门、用户取消时，`runtime/proxy.rs` 那类极早期失败自陈「无 emitter」，分类只随 `invoke`
 * 返回值出栈，而 `applyPendingChanges` 早已返回。没有这条兜底，条会永远停在「应用中…」。
 *
 * 取 12s：起核正常路径（含 TUN 建栈 + 系统代理设置）实测在数秒内；给慢盘/首次授权留一倍余量，
 * 又不至于让用户对着转圈干等太久。到点后重读状态；没有本次归属的完成证据，仍必须保守报未确认失败。
 */
export const APPLY_CONFIRM_TIMEOUT_MS = 12_000;

/** Only the trusted code/path pair selects this restart-source explanation. */
export function runtimeApplyConflictKey(reasons?: PendingApplyResult['reasons']): string {
  return reasons?.some(reason => reason.code === 'OWNER_STATE_SUPERSEDED' && reason.path === 'desired')
    ? 'home.pendingHotOwnerSuperseded' : 'home.pendingHotConflict';
}

/** Only a verified obsolete desired owner ends original-transaction recovery. */
export function runtimePersistenceRecoveryEnded(status: ApplyStatus | null | undefined, reasons?: PendingApplyResult['reasons']): boolean {
  return status === 'conflict' && reasons?.some(reason => reason.code === 'OWNER_STATE_SUPERSEDED' && reason.path === 'desired') === true;
}

export function runtimeApplyRejectedKey(reasons?: PendingApplyResult['reasons']): string {
  return runtimeApplyRejectionReasonKey(reasons) ?? 'home.pendingHotRejected';
}

export function applyOutcome(status: ApplyStatus | null | undefined, reasons?: PendingApplyResult['reasons']): ApplyOutcome {
  switch (status) {
    case 'applied':
      return { phase: 'applying', toast: null };
    case 'deferred':
      // Native retry owns the saved edit. Keep displaying the authoritative
      // pending snapshot until it settles.
      return { phase: 'idle', toast: null };
    case 'hotApplied':
      // The manual receipt settles the bar. Exact Save receipts supply their
      // own operation summary through the shared reconciliation hook.
      return { phase: 'idle', toast: null };
    case 'hotDurabilityPending':
      return { phase: 'durabilityPending', toast: null };
    case 'nativeCleanupUnknown':
      return { phase: 'idle', toast: null };
    case 'hostEffectsPending':
    case 'hostEffectsFailed':
      return { phase: 'idle', toast: null };
    case 'restartRequired':
      return { phase: 'idle', toast: null };
    case 'conflict':
      return { phase: 'failed', toast: { kind: 'error', key: runtimeApplyConflictKey(reasons) } };
    case 'rejected':
      return { phase: 'failed', toast: { kind: 'error', key: runtimeApplyRejectedKey(reasons) } };
    case 'unconfirmed':
      if (reasons?.some(reason => reason.code === 'TAILSCALE_SCOPED_EXIT_UNCONFIRMED')) {
        return { phase: 'failed', toast: { kind: 'error', key: 'home.pendingScopedExitRoute' } };
      }
      return { phase: 'failed', toast: { kind: 'error', key:
        reasons?.some(reason => reason.code === 'CORE_BUNDLE_MISMATCH' && reason.path === 'runtime.protocol')
          ? 'errors.coreBundleMismatch' : tunRollbackKey(reasons) ?? 'home.pendingHotUnconfirmed' } };
    case 'skipped':
      return { phase: 'idle', toast: null };
    default:
      return { phase: 'failed', toast: { kind: 'error', key: 'home.pendingApplyFailed' } };
  }
}

/** 条里由「这一次 apply」驱动的那部分状态（`phase` + 失败原因）。 */
export interface RuntimeCoreRecovery {
  transactionId: string;
  runtimeGeneration: number;
  /** Undefined until the original Core endpoint supplies its own intent; never copied from a HostOnly receipt. */
  selectionIntentGeneration?: number;
  persistenceRetryable?: boolean;
}

export interface HostApplyState {
  executionId: string;
  runtimeGeneration: number;
  selectionIntentGeneration: number;
  phase: 'pending' | 'failed' | 'settled';
  effects?: PendingApplyResult['hostEffects'];
  coreState?: PendingApplyResult['coreState'];
  superseded?: boolean;
}

export interface ApplyState {
  phase: ApplyPhase;
  applyId?: number;
  /** Only a status read may resolve an ambiguous or durability-pending transaction. */
  reconciling?: boolean;
  transactionId?: string;
  /** Preserve persistence-only recovery across ambiguous/failed replies. */
  persistenceOnly?: boolean;
  /** Core persistence and host acceptance have separate original owners. */
  coreRecovery?: RuntimeCoreRecovery;
  configurationDurable?: boolean;
  coreState?: PendingApplyResult['coreState'];
  host?: HostApplyState;
  hostReconciling?: boolean;
  nativeRetirements?: NativeRetirementDebt[];
  nativeChecking?: boolean;
  /** The failure cannot prove the apply did not land (UNKNOWN cleanup, ownerless host effects). */
  outcomeUnknown?: boolean;
  /** Set only after a terminal lifecycle event and its matching live status confirm teardown. */
  nativeEndedBeforeGeneration?: number;
  persistenceRetrying?: boolean;
  /** Confirmed regeneration supersession ends this original recovery, not durability. */
  persistenceRecoveryEnded?: boolean;
  mainGeneration?: number;
  /** 只在 `failed` 时有意义。 */
  reason: string | null;
}

export function runtimePersistenceRetryAvailable(apply: ApplyState): boolean {
  if (apply.coreRecovery) return apply.coreRecovery.persistenceRetryable !== false;
  return apply.configurationDurable !== true && !!apply.transactionId
    && (apply.persistenceOnly === true || apply.phase === 'durabilityPending');
}

/** Missing, empty or later-success receipts cannot erase an original UNKNOWN. */
export function mergeNativeRetirements(current: ApplyState, raw: PendingApplyResult['nativeRetirements'], endedBeforeGeneration = 0): ApplyState {
  const floor = Math.max(current.nativeEndedBeforeGeneration ?? 0, endedBeforeGeneration);
  const debts = mergeNativeRetirementDebts(current.nativeRetirements, raw, floor);
  return debts === current.nativeRetirements && floor === (current.nativeEndedBeforeGeneration ?? 0) ? current : { ...current,
    ...(debts === undefined ? {} : { nativeRetirements: debts }),
    ...(floor > 0 ? { nativeEndedBeforeGeneration: floor } : {}) };
}

/** Keep this independent account through ordinary Apply, save and restart result classification. */
export function preserveNativeRetirements(current: ApplyState, next: ApplyState): ApplyState {
  const floor = Math.max(current.nativeEndedBeforeGeneration ?? 0, next.nativeEndedBeforeGeneration ?? 0);
  if (!current.nativeRetirements?.length && floor === 0) return next;
  const base: ApplyState = { ...next, nativeRetirements: [],
    ...(floor > 0 ? { nativeEndedBeforeGeneration: floor } : {}) };
  return mergeNativeRetirements(mergeNativeRetirements(base, current.nativeRetirements), next.nativeRetirements);
}

/** mainGeneration and runtimeGeneration share LifecycleGate, which advances BEFORE teardown.
 * A number or running flag alone is insufficient: require a real terminal event and matching status.
 */
export function nativeRetirementsAfterLifecycle(
  current: ApplyState, event: ProxyLifecycleEvent, live: { running: boolean; mainGeneration?: number } | null | undefined,
): ApplyState {
  const generation = nativeRetirementEndGeneration(event, live);
  return generation === undefined ? current : mergeNativeRetirements(current, undefined, generation);
}

/** Exiting an obsolete Core recovery never discards outstanding host or native acceptance. */
export function dismissApplyState(current: ApplyState): ApplyState {
  if (!current.host || current.host.phase === 'settled') return preserveNativeRetirements(current, { phase: 'idle', reason: null });
  if (current.persistenceRecoveryEnded) return { ...current, phase: 'idle', reason: null,
    coreRecovery: undefined, transactionId: undefined, persistenceOnly: false,
    reconciling: false, persistenceRecoveryEnded: false };
  return { ...current, phase: current.coreRecovery ? 'durabilityPending' : 'idle', reason: null };
}

/** A publish outside this bar can clear every pending item; a known failure that owes nothing then ends. */
export function settleAppliedFailure(current: ApplyState, pendingDebt: boolean): ApplyState {
  return current.phase === 'failed' && !pendingDebt
    && !current.reconciling && !current.transactionId && !current.outcomeUnknown
    && !current.coreRecovery && !current.persistenceOnly
    && (!current.host || current.host.phase === 'settled')
    && !current.nativeRetirements?.length
    ? dismissApplyState(current) : current;
}

export function hostEffectsAccepted(effects: PendingApplyResult['hostEffects']): boolean {
  return effects !== undefined && effects.length > 0
    && effects.every(effect => effect.cleanupPending === false && (effect.outcome === 'applied' || effect.outcome === 'unchanged'));
}

export function hostRetryAvailable(host: HostApplyState | undefined): boolean {
  return host?.phase === 'failed' && (host.superseded === true
    || (host.effects !== undefined && host.effects.length > 0 && host.effects.every(effect =>
      effect.cleanupPending === false && (effect.outcome === 'applied' || effect.outcome === 'unchanged' || effect.retryable))));
}

/** Fold a receipt without borrowing success from the other ledger. */
export function applyReceiptState(
  current: ApplyState,
  result: { status: ApplyStatus | null | undefined } & Pick<PendingApplyResult, 'transactionId' | 'persistenceTransactionId' | 'hostExecutionId' | 'hostEffects'
    | 'runtimeGeneration' | 'selectionIntentGeneration' | 'coreState' | 'configurationDurable' | 'persistenceRetryable' | 'retirementState' | 'nativeRetirements'>,
  allowNewHost = false,
): ApplyState {
  const next = { ...mergeNativeRetirements(current, result.nativeRetirements) };
  if (result.status === 'rejected' && !current.persistenceOnly && !current.coreRecovery) {
    next.transactionId = undefined;
  }
  const generation = result.runtimeGeneration;
  const intent = result.selectionIntentGeneration;
  const ownerKnown = Number.isSafeInteger(generation) && (generation ?? 0) > 0
    && Number.isSafeInteger(intent) && (intent ?? -1) >= 0;
  if (allowNewHost && ownerKnown && result.coreState !== undefined) next.coreState = result.coreState;
  const persistenceId = result.persistenceTransactionId ?? result.transactionId;
  const publishedNewCore = allowNewHost && !!result.transactionId && ownerKnown && result.coreState === 'committed'
    && ['hotApplied', 'hostEffectsPending', 'hostEffectsFailed', 'nativeCleanupUnknown'].includes(result.status ?? '');
  if (publishedNewCore || result.transactionId !== undefined
      && result.transactionId === current.coreRecovery?.transactionId) next.transactionId = result.transactionId;
  if (result.configurationDurable === true
      && (!current.coreRecovery || persistenceId === current.coreRecovery.transactionId || publishedNewCore)) {
    next.configurationDurable = true;
    next.coreRecovery = undefined;
    next.reconciling = false;
    if (next.phase === 'durabilityPending') next.phase = 'idle';
  } else if (persistenceId && ownerKnown
      && (result.status === 'hotDurabilityPending' || result.configurationDurable === false)
      && !(current.configurationDurable === true && current.transactionId === persistenceId)
      && (!current.coreRecovery || current.coreRecovery.transactionId === persistenceId || result.transactionId === persistenceId)) {
    next.configurationDurable = false;
    if (result.transactionId) next.transactionId = result.transactionId;
    next.coreRecovery = current.coreRecovery?.transactionId === persistenceId ? current.coreRecovery
      : { transactionId: persistenceId, runtimeGeneration: generation!,
        ...(result.transactionId === persistenceId ? { selectionIntentGeneration: intent! } : {}) };
    next.phase = 'durabilityPending';
    next.persistenceOnly = true;
    next.reconciling = true;
  }
  if (result.hostExecutionId && ownerKnown
      && (allowNewHost || !current.host || (current.host.executionId === result.hostExecutionId
        && current.host.runtimeGeneration === generation && current.host.selectionIntentGeneration === intent))) {
    const same = current.host?.executionId === result.hostExecutionId
      && current.host.runtimeGeneration === generation && current.host.selectionIntentGeneration === intent;
    const settled = hostEffectsAccepted(result.hostEffects)
      && (result.status === 'hotApplied' || result.status === 'hotDurabilityPending' || result.status === 'nativeCleanupUnknown');
    const phase = settled ? 'settled' : ['hostEffectsFailed', 'conflict', 'rejected', 'skipped', 'cancelled'].includes(result.status ?? '') ? 'failed'
      : result.status === 'hostEffectsPending' || result.status === 'unconfirmed' ? 'pending'
        : !same && (result.status === 'hotApplied' || result.status === 'hotDurabilityPending' || result.status === 'nativeCleanupUnknown') ? 'failed' : undefined;
    if (phase && !(same && (current.host?.phase === 'settled'
        || current.host?.phase === 'failed' && phase === 'pending'))) {
      next.host = {
        executionId: result.hostExecutionId, runtimeGeneration: generation!, selectionIntentGeneration: intent!,
        phase, effects: result.hostEffects ?? (same ? current.host?.effects : undefined),
        coreState: result.coreState ?? (same ? current.host?.coreState : undefined),
      };
      next.hostReconciling = phase === 'pending';
    }
  }
  if (next.coreRecovery && next.phase === 'idle') next.phase = 'durabilityPending';
  if (result.persistenceRetryable === false && next.coreRecovery
      && result.transactionId === next.coreRecovery.transactionId
      && generation === next.coreRecovery.runtimeGeneration && intent === next.coreRecovery.selectionIntentGeneration) {
    next.coreRecovery = { ...next.coreRecovery, persistenceRetryable: false };
  }
  if (result.status === 'nativeCleanupUnknown' && !next.nativeRetirements?.length) {
    next.phase = 'failed';
    next.outcomeUnknown = true;
  }
  return next;
}

/** Only an attributed terminal event may conclude this Apply request. */
export function applyStateOnLifecycle(
  current: ApplyState,
  event: ProxyLifecycleEvent,
  t: ProxyErrorTranslate
): ApplyState | null {
  if (current.phase !== 'applying' || !Number.isSafeInteger(current.applyId) || (current.applyId ?? 0) <= 0) return null;
  if (!Number.isSafeInteger(event.mainGeneration) || event.mainGeneration <= 0) return null;
  if (event.mainGeneration < (current.mainGeneration ?? 0)) return null;
  // Delivery order across lifecycle producers is not globally ordered. Even an unrelated
  // operation advances the observed floor before ownership filtering, otherwise a delayed
  // owned terminal frame could incorrectly complete against an already superseded core.
  const observed = event.mainGeneration > (current.mainGeneration ?? 0)
    ? { ...current, mainGeneration: event.mainGeneration } : current;
  // A newer explicit user stop cancels neutrally; an old stop cannot cancel a newer Apply.
  if (event.kind === 'stop' && event.terminal === true && event.phase === 'stopped'
      && current.mainGeneration !== undefined && event.mainGeneration > current.mainGeneration) {
    return preserveNativeRetirements(current, { phase: 'idle', reason: null, mainGeneration: event.mainGeneration });
  }
  if (event.applyId !== current.applyId || event.kind !== 'restart') {
    return observed === current ? null : observed;
  }
  if (event.terminal !== true) return observed;
  if (event.phase === 'failed') return preserveNativeRetirements(current, { phase: 'failed', reason: proxyErrorReason(event, t), mainGeneration: event.mainGeneration });
  if (event.phase === 'ready') return preserveNativeRetirements(current, { phase: 'idle', reason: null, mainGeneration: event.mainGeneration });
  return observed === current ? null : observed;
}

// ─────────────────────── §2.4 两个正交维度的合成（不是一个状态机）───────────────────────

/**
 * 维度 A：staged（前端，磁盘之前）。`clean` / `staged` 由条目数派生，另两个是「保存」这一次动作的生命周期。
 */
export type StagedPhase = 'clean' | 'staged' | 'saving' | 'saveFailed';

/** 维度 B：pending（磁盘 vs 运行核）。 */
export type PendingPhase = 'none' | 'pending' | 'applying' | 'applyFailed' | 'durabilityPending';

export type BarActionId = 'reset' | 'revertSaved' | 'save' | 'apply' | 'retryApply' | 'dismissApply' | 'retrySave' | 'retryPersistence' | 'retryHost' | 'checkHost' | 'checkNative';

export const ACTION_LABEL: Record<BarActionId, string> = {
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

/** `disabled` 与「不出现」是两回事：表里的「禁用」要求按钮仍在位（否则条会在重启期间抖一下）。 */
export interface BarAction {
  id: BarActionId;
  disabled: boolean;
}

export interface BarView {
  visible: boolean;
  /** `.pending-bar.err` 红态。 */
  err: boolean;
  titleKey: string;
  titleVars: Record<string, string | number>;
  /** 副标题（`.pb-tx div`）。空串 = 该行不渲染。 */
  detailKey: string;
  actions: BarAction[];
  /** Independently proven configuration/save and host facts beside native cleanup guidance. */
  accountDetailKeys?: string[];
}

export interface BarInput {
  stagedPhase: StagedPhase;
  pendingPhase: PendingPhase;
  reconnectScheduled?: boolean;
  /** staged 条目数（= stagedDiff 大小，Q5：不需要后端算）。 */
  stagedCount: number;
  /** 待应用节点差集计数。0 而 `pendingPhase==='pending'` ⇒ 只有 `restartDeferred` 那笔欠账。 */
  pendingCount: number;
  applyError: string | null;
  /**
   * 内核当前在跑没有。
   *
   * 决定「立即应用」这颗**出不出现**：它的语义是「保存 + 强制重启内核让改动即刻生效」。
   * 核没在跑时后半句无对象 —— 改动本来就会在下次起核时带上，此时把这颗摆出来，
   * 用户点它得到的要么是一次空转、要么是一次莫名其妙的起核（陈先生 2026-07-30 报）。
   * 故 `false` 时整颗**不渲染**（而非禁用）：禁用是「现在不能点」，不渲染才是「这件事此刻不存在」。
   * 「保存」不受影响 —— 落盘在两种运行态下语义完全相同。
   */
  coreRunning: boolean;
  coreGeneration?: number;
  /** Exact original receipt is available for an explicit persistence-only retry. */
  persistenceRetryAvailable?: boolean;
  persistenceRetrying?: boolean;
  persistenceOwnerPending?: boolean;
  host?: HostApplyState;
  nativeRetirements?: NativeRetirementDebt[];
  nativeChecking?: boolean;
  configurationDurable?: boolean;
  coreCommitted?: boolean;
  configurationPending?: boolean;
  savedSettingsRevertAvailable?: boolean;
  persistenceOnly?: boolean;
  /** Confirmed regeneration supersession ends this original recovery, not durability. */
  persistenceRecoveryEnded?: boolean;
}

const HIDDEN: BarView = {
  visible: false,
  err: false,
  titleKey: '',
  titleVars: {},
  detailKey: '',
  actions: [],
};

const act = (id: BarActionId, disabled = false): BarAction => ({ id, disabled });

/**
 * §2.4 的「合成呈现规则」表逐行落地。
 *
 * **不能塞成一个状态机**（spec 原话）：A×B 是 16 格，硬塞会得到 8 个不可达态。这里按表分派：
 * saving 优先显示。saveFailed 仅让位给原事务的持久化重试，恢复后再显示草稿重试。
 *
 * 表里没有 `staged × applyFailed` 那一格 —— 它可达（保存成功清空 staged → apply 失败 → 用户又改了别的），
 * 落法按两个维度**各自贡献**推出：A=staged 给 [重置][保存][立即应用]，B=applyFailed 额外给 [忽略]
 * 并把条点红（「立即应用」本身就是那格里的[重试]，不重复出一颗）。**此格属 spec 缺口，已在交付里单列。**
 */
export function composeBarView(input: BarInput): BarView {
  const { stagedPhase, pendingPhase, stagedCount, pendingCount, applyError, coreRunning } =
    input;

  /** 核没在跑 ⇒ 抹掉全部「重启核」类动作（见 `BarInput.coreRunning`）。收在一处，别逐格判。 */
  const gateApply = (actions: BarAction[]): BarAction[] =>
    coreRunning ? actions : actions.filter((a) => a.id !== 'apply' && a.id !== 'retryApply' && a.id !== 'retryPersistence' && a.id !== 'retryHost' && a.id !== 'checkHost');

  // ── A 的动作生命周期态覆盖整行 B ──
  if (stagedPhase === 'saving') {
    return {
      visible: true,
      err: false,
      titleKey: 'home.pendingSaving',
      titleVars: {},
      detailKey: '',
      // 保存包含热应用探测。收到回执前，短暂的磁盘与运行态差异不需要用户介入。
      actions: [act('reset', true), act('save', true)],
    };
  }
  const recoverFirst = coreRunning && input.persistenceRetryAvailable && !input.persistenceRecoveryEnded
    && (pendingPhase === 'durabilityPending' || (pendingPhase === 'applyFailed' && input.persistenceOnly));
  if (stagedPhase === 'saveFailed' && !recoverFirst) {
    return {
      visible: true,
      err: true,
      // NFR-1：staged 一条不丢，故这里给的是 [重置][重试保存]，没有「忽略」——
      // 忽略一次失败的保存 = 让用户以为改动还在路上，而它其实哪也没去。
      titleKey: 'home.pendingSaveFailed',
      titleVars: {},
      detailKey: 'home.pendingDetailTipStaged',
      actions: [act('reset'), act('retrySave')],
    };
  }

  const newCandidate = stagedPhase !== 'saveFailed' && (stagedCount > 0 || pendingCount > 0);
  if (nativeRetirementDebts(input.nativeRetirements).length > 0) {
    const busy = pendingPhase === 'applying';
    const host = input.host;
    const hostUnsettled = host && host.phase !== 'settled';
    const drafts = stagedPhase === 'staged' ? [act('reset'), act('save')] : [];
    const persistence = input.persistenceRetryAvailable && input.persistenceRecoveryEnded ? [act('dismissApply', busy)]
      : input.persistenceRetryAvailable ? [act('retryPersistence', busy || input.persistenceRetrying === true || input.persistenceOwnerPending === true)] : [];
    const hostActions = stagedCount === 0 && pendingCount === 0 && hostUnsettled && host.phase !== 'pending'
      ? [act(hostRetryAvailable(host) ? 'retryHost' : 'checkHost', busy || host.superseded === true && !hostRetryAvailable(host))] : [];
    const candidate = newCandidate
      || input.configurationPending === true && !hostUnsettled && !input.persistenceRetryAvailable ? [act('apply', busy)] : [];
    return { visible: true, err: true, titleKey: 'home.pendingNativeCleanupUnknown', titleVars: {},
      detailKey: 'home.pendingNativeCleanupDetail',
      accountDetailKeys: [
        ...(input.coreCommitted === true ? [input.configurationDurable === true ? 'home.pendingNativeSavedActive' : 'home.pendingNativeActive'] : []),
        ...(input.configurationDurable === false ? ['home.pendingNativeSaveUnconfirmed'] : []),
        ...(host ? [host.phase === 'settled' ? 'home.pendingNativeHostSettled'
          : host.phase === 'pending' ? 'home.pendingHostEffectsPending' : 'home.pendingHostEffectsFailed'] : []),
      ],
      actions: gateApply([...drafts, ...persistence, ...candidate, ...hostActions, act('checkNative', busy || input.nativeChecking === true)]) };
  }

  if (input.host && input.host.phase !== 'settled') {
    const host = input.host;
    const waiting = host.phase === 'pending' && !host.superseded;
    const coreCommitted = host.coreState === 'committed' && !host.superseded
      && coreRunning && input.coreGeneration === host.runtimeGeneration;
    const persistence = input.persistenceRetryAvailable && input.persistenceRecoveryEnded ? [act('dismissApply', pendingPhase === 'applying')]
      : input.persistenceRetryAvailable ? [act('retryPersistence', input.persistenceRetrying === true || input.persistenceOwnerPending === true || pendingPhase === 'applying')] : [];
    // A scalar pending flag may itself be host debt; only drafts/node diffs identify another candidate here.
    const hostActions = waiting || stagedPhase === 'saveFailed' ? [] : newCandidate
      ? [act('apply', pendingPhase === 'applying')]
      : hostRetryAvailable(host) ? [act('retryHost', pendingPhase === 'applying')]
        : [act('checkHost', host.superseded === true || pendingPhase === 'applying')];
    const drafts = stagedPhase === 'staged' ? [act('reset'), act('save')] : [];
    return {
      visible: true, err: !waiting,
      titleKey: waiting ? coreCommitted ? 'home.pendingHostCoreCommitted' : 'home.pendingHostEffectsPending'
        : coreCommitted ? 'home.pendingHostCoreCommittedFailed' : 'home.pendingHostEffectsFailed',
      titleVars: {},
      detailKey: host.superseded ? 'home.pendingHostSuperseded'
        : input.persistenceRetryAvailable && !input.persistenceRecoveryEnded ? 'home.pendingHostAndDurabilityPending'
          : waiting ? 'home.pendingHostWaitDetail' : 'home.pendingHostFailedDetail',
      actions: gateApply([...drafts, ...persistence, ...hostActions]),
    };
  }

  // Persistence recovery is a distinct original-transaction action, never Apply.
  if (pendingPhase === 'durabilityPending') {
    return { visible: true, err: false, titleKey: 'home.pendingHotDurabilityPending',
      titleVars: {}, detailKey: '', actions: input.persistenceRetryAvailable ? gateApply([act('retryPersistence', input.persistenceRetrying === true || input.persistenceOwnerPending === true)]) : [] };
  }

  const applyFailedTitle: Pick<BarView, 'titleKey' | 'titleVars'> = {
    titleKey: applyError === null ? 'home.pendingApplyFailed' : 'home.pendingApplyFailedReason',
    titleVars: applyError === null ? {} : { reason: applyError },
  };

  if (pendingPhase === 'applyFailed' && input.persistenceOnly) {
    return { visible: true, err: true, ...applyFailedTitle, detailKey: '',
      actions: input.persistenceRecoveryEnded ? [act('dismissApply')]
        : input.persistenceRetryAvailable ? gateApply([act('retryPersistence', input.persistenceOwnerPending === true)]) : [] };
  }

  if (stagedPhase === 'clean') {
    switch (pendingPhase) {
      case 'none':
        return HIDDEN;
      case 'pending':
        return {
          visible: true,
          err: false,
          // 计数为 0 却在 pending ⇒ 只有 `restartDeferred`：条上不能说「0 项待应用」。
          titleKey: pendingCount === 0 ? 'home.pendingBarConfigOnly' : 'home.pendingBarTitle',
          titleVars: pendingCount === 0 ? {} : { count: pendingCount },
          detailKey: 'home.pendingDetailTip',
          actions: gateApply([...(coreRunning && input.savedSettingsRevertAvailable ? [act('revertSaved')] : []), act('apply')]),
        };
      case 'applying':
        return {
          visible: true,
          err: false,
          titleKey: input.reconnectScheduled ? 'home.pendingReconnectScheduled' : 'home.pendingApplying',
          titleVars: {},
          detailKey: 'home.pendingDetailTip',
          actions: gateApply([act('apply', true)]),
        };
      case 'applyFailed':
        return {
          visible: true,
          err: true,
          ...applyFailedTitle,
          detailKey: 'home.pendingDetailTip',
          actions: gateApply([...(coreRunning && input.savedSettingsRevertAvailable ? [act('revertSaved')] : []), act('retryApply'), act('dismissApply')]),
        };
    }
  }

  // ── A = staged ──
  const stagedActions = gateApply([act('reset'), act('save'), act('apply')]);
  switch (pendingPhase) {
    case 'none':
      return {
        visible: true,
        err: false,
        titleKey: 'home.pendingStagedTitle',
        titleVars: { count: stagedCount },
        detailKey: 'home.pendingDetailTipStaged',
        actions: [act('reset'), act('save')],
      };
    case 'pending':
      return {
        visible: true,
        err: false,
        // 「另有 0 项待应用」是假话：pendingCount===0 时那笔欠账是非节点结构性变更（restartDeferred）。
        titleKey:
          pendingCount === 0 ? 'home.pendingStagedAndConfig' : 'home.pendingStagedAndPending',
        titleVars:
          pendingCount === 0
            ? { count: stagedCount }
            : { staged: stagedCount, pending: pendingCount },
        detailKey: 'home.pendingDetailTipStaged',
        actions: stagedActions,
      };
    case 'applying':
      return {
        visible: true,
        err: false,
        titleKey: input.reconnectScheduled ? 'home.pendingReconnectScheduledWithStaged' : 'home.pendingApplyingWithStaged',
        titleVars: { count: stagedCount },
        detailKey: 'home.pendingDetailTipStaged',
        // 「立即应用」禁用：在飞的重启被第二次 force-restart 打断没有意义（后端 `gate.is_busy()`
        // 会返 deferred，功能上安全），禁用是为了挡住用户连点。
        actions: gateApply([act('reset'), act('save'), act('apply', true)]),
      };
    case 'applyFailed':
      return {
        visible: true,
        err: true,
        ...applyFailedTitle,
        detailKey: 'home.pendingDetailTipStaged',
        actions: [...stagedActions, act('dismissApply')],
      };
  }
}

/** A 维度取值：`saving`/`saveFailed` 来自「保存」这次动作，其余由条目数派生。 */
export function stagedPhaseOf(
  saveStatus: 'idle' | 'saving' | 'saveFailed',
  entryCount: number
): StagedPhase {
  if (saveStatus !== 'idle') return saveStatus;
  return entryCount > 0 ? 'staged' : 'clean';
}

/** B 维度取值：本次 apply 的生命周期优先于「磁盘 vs 运行核」的静态差集。 */
export function pendingPhaseOf(applyPhase: ApplyPhase, pending: PendingNodeChanges): PendingPhase {
  if (applyPhase === 'durabilityPending') return 'durabilityPending';
  if (applyPhase === 'failed') return 'applyFailed';
  if (applyPhase === 'applying') return 'applying';
  return hasPendingWork(pending) ? 'pending' : 'none';
}
