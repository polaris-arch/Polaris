import { createContext, useContext, type ReactElement, type ReactNode } from 'react';
import { ProxyErrorCode, type ProxyStatus } from '@/contracts/types';
import type { CoreLifecycle } from './home/view-model';

export type PowerPosition = 'header' | 'bottom' | 'rail';
export const GlobalPowerPlacement = createContext<PowerPosition | null>(null);
export const GlobalPowerAction = createContext<ReactNode>(null);

export function MobileGlobalPower({ slot }: { slot: 'header' | 'dock' }): ReactElement | null {
  const placement = useContext(GlobalPowerPlacement);
  const action = useContext(GlobalPowerAction);
  return placement && (placement === 'header') === (slot === 'header') ? <>{action}</> : null;
}

export function mobileCoreLifecycle(
  status: ProxyStatus | null,
  starting: boolean,
  stopping: boolean,
  checking: boolean,
  errorCode = status?.errorCode,
): CoreLifecycle {
  if (starting || status?.starting) return 'starting';
  if (stopping) return 'stopping';
  if (status?.running) return 'running';
  if (checking) return 'checking';
  return errorCode === undefined ? 'stopped' : 'error';
}

export function needsHomeVpnAction(status: ProxyStatus | null): boolean {
  if (status?.running || !status) return false;
  return status.iosSystemVpn !== undefined || status.androidSystemVpn !== undefined ||
    status.errorCode === ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED ||
    status.errorCode === ProxyErrorCode.IOS_SESSION_ACTIVE ||
    status.errorCode === ProxyErrorCode.IOS_RETIREMENT_UNKNOWN ||
    status.errorCode === ProxyErrorCode.IOS_STOP_CLEANUP_FAILED;
}

export function powerPlacement({
  native, webNavigation, rail, fold, width, height, ios,
}: {
  native: boolean; webNavigation: boolean; rail: boolean; fold: boolean;
  width: number; height: number; ios: boolean;
}): 'header' | 'bottom' | 'rail' {
  if (native || !webNavigation || fold) return 'header';
  if (rail) return !ios && height >= 320 ? 'rail' : 'header';
  // Preserve 5 × 64px tabs, a 48px action, the platform gap and outer edges.
  return width >= (ios ? 396 : 392) ? 'bottom' : 'header';
}

export function MobilePowerGlyph({ stop = false }: { stop?: boolean }): ReactElement {
  return (
    <svg className="h-acticon" viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth="1.8" aria-hidden="true">
      {stop ? <rect x="6" y="6" width="12" height="12" rx="3" />
        : <path d="M12 3v9M6.5 6.8a7 7 0 108.9 0" strokeLinecap="round" />}
    </svg>
  );
}
