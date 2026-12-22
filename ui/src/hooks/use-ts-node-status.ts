import { useEffect, useState } from 'react';
import type { TailscaleStatusEvent, TailscaleStatusSnapshot } from '@/contracts/tailscale-status';
import { tsNodeStatus } from '@/domain/tailscale-conn-state';
import { api } from '@/ipc';
import { useAppStore } from '@/store/app-store';

/** Seed from the native cache. An event arriving during the read or later takes precedence. */
export function useTsNodeStatus(serverId: string | undefined) {
  const generation = useAppStore((s) => s.proxyStatus?.running ? s.proxyStatus.mainGeneration ?? 0 : undefined);
  const stream = useAppStore((s) => serverId ? s.tailscaleStatuses[serverId] : undefined);
  const [initial, setInitial] = useState<{
    serverId: string;
    generation?: number;
    before?: TailscaleStatusEvent;
    snapshot?: TailscaleStatusSnapshot;
  }>();

  useEffect(() => {
    if (!serverId) return;
    let revision = 0;
    const read = () => {
      const request = ++revision;
      const before = useAppStore.getState().tailscaleStatuses[serverId];
      void api.server.tailscaleGetStatus().then((snapshot) => {
        if (request === revision) setInitial({ serverId, generation, before, snapshot });
      }).catch(() => {
        if (request === revision) setInitial({ serverId, generation, before });
      });
    };
    read();
    window.addEventListener('focus', read);
    return () => { ++revision; window.removeEventListener('focus', read); };
  }, [serverId, generation]);

  const seed = initial?.serverId === serverId && initial?.generation === generation ? initial : undefined;
  const snapshot = seed?.snapshot;
  const updated = seed && generation !== undefined && stream !== seed.before;
  const status = updated ? stream : tsNodeStatus(snapshot, serverId);
  return { status, connected: updated ? !!stream : snapshot?.connected, snapshot };
}
