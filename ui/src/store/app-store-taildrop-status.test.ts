import { beforeEach, describe, expect, it } from 'vitest';
import type { TailscaleStatusEvent } from '@/contracts/tailscale-status';
import { useAppStore } from './app-store';
const frame: TailscaleStatusEvent = { serverId: 'ts', backendState: 'Running', loggedIn: true, expired: false, tailscaleIPs: [], peers: [], canShareFiles: false, waitingFileCount: 0, receivingFileCount: 0, unreadFileCount: 0 };
beforeEach(() => useAppStore.setState({ tailscaleStatuses: {} }));
describe('independent Taildrop status publication', () => {
  it('publishes a changed recipient ID or file capability even when presence is unchanged', () => {
    const peer = {
      hostName: 'peer', ip: '100.64.0.5', stableID: 'previous', online: true,
      active: false, exitNode: false, exitNodeOption: false,
      details: { dnsName: '', os: '', tailscaleIPs: [], rxBytes: 0, txBytes: 0, keyExpiry: 0,
        expired: false, sshHostKeys: [], shareeNode: false, lastSeen: 0, canReceiveFiles: false },
    };
    const send = useAppStore.getState().setTailscaleStatus;
    send({ ...frame, peers: [peer] });
    const next = { ...peer, stableID: 'next' };
    send({ ...frame, peers: [next] });
    expect(useAppStore.getState().tailscaleStatuses.ts?.peers[0]?.stableID).toBe('next');
    send({ ...frame, peers: [{ ...next, details: { ...next.details, canReceiveFiles: true } }] });
    expect(useAppStore.getState().tailscaleStatuses.ts?.peers[0]?.details?.canReceiveFiles).toBe(true);
  });
  it.each(['canShareFiles', 'waitingFileCount', 'receivingFileCount', 'unreadFileCount'] as const)('publishes only %s changed', (key) => {
    useAppStore.getState().setTailscaleStatus(frame);
    const before = useAppStore.getState().tailscaleStatuses;
    useAppStore.getState().setTailscaleStatus({ ...frame, [key]: key === 'canShareFiles' ? true : 1 });
    expect(useAppStore.getState().tailscaleStatuses).not.toBe(before);
    const after = useAppStore.getState().tailscaleStatuses;
    useAppStore.getState().setTailscaleStatus({ ...after.ts!, peers: [] });
    expect(useAppStore.getState().tailscaleStatuses).toBe(after);
  });
});
