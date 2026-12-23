import { useEffect, useMemo, useState } from 'react';
import { taildropRecipients } from '@/domain/taildrop';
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

/** Keep existing transfers visible on first paint. Never redirect a send when peers reorder. */
export function useTaildropRecipient(serverId: string) {
  const status = useAppStore((s) => s.proxyStatus?.running === false ? undefined : s.tailscaleStatuses[serverId]);
  const peerOptions = useMemo(() => taildropRecipients(status?.peers), [status?.peers]);
  const [selected, setPeerStableId] = useState('');
  useEffect(() => {
    if (!selected) setPeerStableId(peerOptions.find((peer) => !peer.disabled)?.value ?? '');
  }, [peerOptions, selected]);
  const peer = peerOptions.find((item) => item.value === selected);
  return {
    status, peerOptions, setPeerStableId,
    selectedPeer: peer?.value ?? '',
    peerStableId: peer && !peer.disabled ? peer.value : '',
  };
}
