import type { ServerSwitchReceipt } from '@/contracts/server-switch';

type NoticeKey = 'tray.switchPending' | 'tray.switchRestarting' | 'tray.switchUnconfirmed' | 'tray.switchRequiresApply' | 'tray.actionFailedDetail';

/** The tray stays visible while a saved choice is not confirmed in the running core. */
export function traySwitchFeedback(
  receipt: ServerSwitchReceipt,
): { close: boolean; noticeKey: NoticeKey | null } {
  switch (receipt.status) {
    case 'applied': return { close: true, noticeKey: null };
    case 'pending': return { close: false, noticeKey: 'tray.switchPending' };
    case 'restarting': return { close: false, noticeKey: 'tray.switchRestarting' };
    case 'notRunning': return { close: false, noticeKey: null };
    case 'unconfirmed': return { close: false, noticeKey: 'tray.switchUnconfirmed' };
    case 'deferred': return { close: false, noticeKey: 'tray.switchRequiresApply' };
    case 'rejected': return { close: false, noticeKey: 'tray.actionFailedDetail' };
    case 'superseded': return { close: false, noticeKey: null };
  }
}
