import type { SubscriptionConfig } from './types';
import type { SubscriptionErrorKind } from './subscription-preview';

/** Renderer-independent, backend-owned “create subscription and fetch nodes” operation. */
export type SubscriptionCreatePhase =
  | 'queued'
  | 'fetching'
  | 'parsing'
  | 'committing'
  | 'succeeded'
  | 'failed'
  | 'cancelled';

export interface SubscriptionCreateError {
  /** IPC 字段与 subscription preview/update 统一为 errorKind。 */
  errorKind?: SubscriptionErrorKind;
  httpStatus?: number;
  /** Stable backend outcome code, e.g. `SUBSCRIPTION_CREATE_PROXY_REQUIRED`. */
  code?: string;
  /** Diagnostics are log-only; UI maps `errorKind` / `code` to localized copy. */
  message?: string;
}

export interface SubscriptionCreateResult {
  subscription: SubscriptionConfig;
  nodeCount: number;
  addedServers: number;
  updatedServers?: number;
  deletedServers?: number;
  warnings?: string[];
  partial?: boolean;
  recovered?: boolean;
}

export interface SubscriptionCreateSnapshot {
  operationId: string;
  /** Monotonic backend revision lets reattached renderers ignore late event frames. */
  revision: number;
  phase: SubscriptionCreatePhase;
  terminal: boolean;
  startedAtMs?: number;
  updatedAtMs?: number;
  /** Provider fan-out progress, when the backend has one to report. */
  providers?: { done?: number; total?: number };
  result?: SubscriptionCreateResult;
  error?: SubscriptionCreateError;
}

export type SubscriptionCreateInput = Omit<SubscriptionConfig, 'id' | 'createdAt'>;

export function subscriptionCreateIsCancellable(snapshot: SubscriptionCreateSnapshot): boolean {
  return !snapshot.terminal && (snapshot.phase === 'queued' || snapshot.phase === 'fetching' || snapshot.phase === 'parsing');
}

export type SubscriptionCreateCompletion =
  /** 强刷之后 store 里仍没有这条订阅：不关、不报成功，终态留着给重试。 */
  | { status: 'unpublished' }
  /** 面板已卸载：终态留给下一次水合重试发布，少一条成功回执可以接受。 */
  | { status: 'gone' }
  /** 已发布且面板还在：调用方清终态并关闭；`toastKey` 为 null 表示回执已被别的面板抢占。 */
  | { status: 'finalized'; toastKey: 'sub.added' | 'sub.addedPartial' | null };

/**
 * 创建成功后的收尾判定：发布核验 → 面板仍在 → 抢占公告 → 选文案。
 * 清终态、关闭和导航仍由调用方做；`onPublished` 在抢占前触发（桌面/移动表单的 `onAdded`）。
 * `partial` 只取后端的显式字段，不从 warnings 文案推断。
 */
export function settleSubscriptionCreateCompletion(input: {
  result: SubscriptionCreateResult;
  publishedSubscriptions: readonly { id: string }[] | undefined;
  hasInstance: () => boolean;
  claimAnnouncement: () => boolean;
  onPublished?: () => void;
}): SubscriptionCreateCompletion {
  const { result, publishedSubscriptions, hasInstance, claimAnnouncement, onPublished } = input;
  if (publishedSubscriptions?.some((sub) => sub.id === result.subscription.id) !== true) {
    return { status: 'unpublished' };
  }
  if (!hasInstance()) return { status: 'gone' };
  onPublished?.();
  if (!claimAnnouncement()) return { status: 'finalized', toastKey: null };
  return { status: 'finalized', toastKey: result.partial ? 'sub.addedPartial' : 'sub.added' };
}
