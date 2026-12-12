import { describe, expect, it, vi } from 'vitest';
import { traySwitchFeedback } from './switch-receipt';
import { beginSwitchReceiptFeedback, receiveSwitchRejection } from '@/components/screens/shared/switch-receipt-feedback';

describe('tray switch receipt', () => {
  it.each([
    ['applied', true, null],
    ['pending', false, 'tray.switchPending'],
    ['restarting', false, 'tray.switchRestarting'],
    ['notRunning', false, null],
    ['unconfirmed', false, 'tray.switchUnconfirmed'],
    ['deferred', false, 'tray.switchRequiresApply'],
    ['rejected', false, 'tray.actionFailedDetail'],
    ['superseded', false, null],
  ] as const)('%s controls closing and notice', (status, close, noticeKey) => {
    expect(traySwitchFeedback({ status })).toEqual({ close, noticeKey });
  });

  it('only the tray selection with the matching intent can replace its notice', () => {
    const onRejected = vi.fn();
    const reconcile = beginSwitchReceiptFeedback(onRejected);
    receiveSwitchRejection(18);
    expect(reconcile({ status: 'pending', selectionIntentGeneration: 19 })).toBe(false);
    receiveSwitchRejection(20);
    expect(onRejected).not.toHaveBeenCalled();
    receiveSwitchRejection(19);
    receiveSwitchRejection(19);
    expect(onRejected).toHaveBeenCalledOnce();
  });
});
