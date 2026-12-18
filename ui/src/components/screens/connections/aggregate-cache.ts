/**
 * 连接排行的最后一帧，按连接会话留存（桌面连接页 TOP 视图与移动端概览共用）。
 *
 * 排行页每次挂载都重新订阅 aggregate；离开的那一页先退订，后端随即停掉连接流并清空活动表，
 * 新订阅要等新流的首个快照才出帧。挂载时先画同一会话的最后一帧，首帧就不是「加载中」；
 * 新帧到达后原地替换。停核、核重启或 iOS 测量换代都算换了会话，旧排行不跨会话复用。
 */
import type { ConnectionsAggregate, ProxyStatus } from '@/contracts/types';
import { iosMeasurementSession } from '@/domain/actual-exit';

let last: { session: string; aggregate: ConnectionsAggregate } | null = null;

function sessionOf(status: ProxyStatus | null | undefined): string | null {
  if (status?.running) return `core:${status.mainGeneration}`;
  const epoch = iosMeasurementSession(status)?.epoch;
  return epoch === undefined ? null : `ios:${epoch}`;
}

/** 当前会话的最后一帧；会话不同或从未收到过帧时为 `null`。 */
export function lastAggregate(status: ProxyStatus | null | undefined): ConnectionsAggregate | null {
  const session = sessionOf(status);
  return session !== null && last?.session === session ? last.aggregate : null;
}

/** 记下刚收到并显示的一帧。 */
export function rememberAggregate(status: ProxyStatus | null | undefined, aggregate: ConnectionsAggregate): void {
  const session = sessionOf(status);
  last = session === null ? null : { session, aggregate };
}
