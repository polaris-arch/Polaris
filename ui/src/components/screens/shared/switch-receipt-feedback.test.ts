import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { TFunction } from 'i18next';
import type { ServerSwitchReceipt } from '@/contracts/server-switch';
import { beginSwitchToast, receiveSwitchRejection, switchReceiptFeedback } from './switch-receipt-feedback';

const toast = { success: vi.fn(), info: vi.fn(), error: vi.fn(), warning: vi.fn() };

const t = ((key: string) => key) as TFunction;

describe('server switch receipt feedback', () => {
  beforeEach(() => vi.clearAllMocks());
  it.each([
    [{ status: 'applied' }, 'success', 'home.switchedToast'],
    [{ status: 'pending' }, 'info', 'home.switchPending'],
    [{ status: 'restarting' }, 'info', 'home.switchRestarting'],
    [{ status: 'unconfirmed' }, 'warning', 'home.switchUnconfirmed'],
    [{ status: 'deferred', reason: 'nodeRequiresApply' }, 'warning', 'home.switchRequiresApply'],
    [{ status: 'rejected' }, 'error', 'home.switchError'],
  ] as const)('%s reports only its confirmed state', (receipt, tone, text) => {
    expect(switchReceiptFeedback(receipt as ServerSwitchReceipt, 'HK', t)).toEqual({ tone, text });
  });

  it.each(['notRunning', 'superseded'] as const)('%s selection needs no toast', status => {
    expect(switchReceiptFeedback({ status }, 'HK', t)).toBeNull();
  });

  it.each([true, false])('settles a matching rejection once when event-first is %s', (eventFirst) => {
    const report = beginSwitchToast(t, toast);
    if (eventFirst) receiveSwitchRejection(10);
    report({ status: 'pending', selectionIntentGeneration: 10 }, 'HK');
    receiveSwitchRejection(10);
    expect(toast.error).toHaveBeenCalledExactlyOnceWith('home.switchError');
    expect(toast.info).toHaveBeenCalledTimes(eventFirst ? 0 : 1);
  });

  it('a newer selection supersedes both the old reply and its error event', () => {
    const previous = beginSwitchToast(t, toast);
    const current = beginSwitchToast(t, toast);
    previous({ status: 'pending', selectionIntentGeneration: 10 }, 'old');
    receiveSwitchRejection(10);
    current({ status: 'pending', selectionIntentGeneration: 11 }, 'new');
    receiveSwitchRejection(10);
    expect(toast.info).toHaveBeenCalledExactlyOnceWith('home.switchPending');
    expect(toast.error).not.toHaveBeenCalled();
    receiveSwitchRejection(11);
    expect(toast.error).toHaveBeenCalledExactlyOnceWith('home.switchError');
  });
});
