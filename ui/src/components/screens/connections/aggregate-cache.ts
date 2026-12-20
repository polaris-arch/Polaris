/** 桌面 TOP 和移动概览共用最后一帧排行。活动、已结束列表始终用各自的新快照。 */
import { useEffect, useState } from 'react';
import type { ConnectionsAggregate, ProxyStatus } from '@/contracts/types';
import { iosMeasurementSession } from '@/domain/actual-exit';
import { api } from '@/ipc';
import { createTopicSubscription } from '@/lib/topic-subscription';
import { useAppStore } from '@/store/app-store';

let last: ConnectionsAggregate | null = null;

// 普通会话按主核代次，iOS 宿主重附按已确认的测量代次。null 表示已停，undefined 尚未就绪。
function sessionOf(status: ProxyStatus | null) {
  if (!status) return undefined;
  if (status.running) return status.mainGeneration;
  if (status.iosSystemVpn) return iosMeasurementSession(status)?.epoch;
  return status.starting || status.androidSystemVpn ? undefined : null;
}

function belongsTo(frame: ConnectionsAggregate | null, session: ReturnType<typeof sessionOf>) {
  return session != null && (frame?.iosMeasurementEpoch ?? frame?.mainGeneration) === session;
}

export function rememberAggregate(status: ProxyStatus | null, frame: ConnectionsAggregate) {
  if (!belongsTo(frame, sessionOf(status))) return false;
  last = frame;
  return true;
}

export function useConnectionAggregate(visible: boolean) {
  const session = useAppStore((s) => sessionOf(s.proxyStatus));
  const [frame, setFrame] = useState(() => belongsTo(last, session) ? last : null);
  useEffect(() => {
    if (!visible || session == null) return;
    const sub = createTopicSubscription<ConnectionsAggregate>(
      {
        onFrame: (cb) => api.stats.onConnectionsAggregate(cb),
        subscribe: () => api.stats.subscribe('aggregate'),
        unsubscribe: () => api.stats.unsubscribe('aggregate'),
      },
      (value) => {
        if (rememberAggregate(useAppStore.getState().proxyStatus, value)) setFrame(value);
      },
    );
    sub.setWanted(true);
    return () => sub.dispose();
  }, [visible, session]);

  const aggregate = belongsTo(frame, session) ? frame : null;
  // 后订阅者不一定收到已去重的停核空帧。
  return { aggregate, aggregateLoaded: aggregate !== null || session === null };
}
