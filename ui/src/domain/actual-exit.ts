import type { ProxyStatus } from '@/contracts/types';

/** While connected, never advertise the saved/deferred choice as the actual exit.
 * Older runtimes lacking actualServerId stay unknown rather than inventing confirmation.
 * While stopped, the selector still displays the saved choice for the next connection.
 */
export function displayedExitId(status: ProxyStatus | null | undefined, savedId: string | null | undefined): string | null {
  return status?.running ? status.actualServerId ?? null : savedId ?? null;
}

import type { UserConfig } from '@/contracts/types';
import { autoSelectChoice } from './auto-select-choice';

export function iosMeasurementSession(status: ProxyStatus | null | undefined) {
  return status && !status.running && status.iosSystemVpn === 'ready' ? status.iosMeasurement : undefined;
}

/** Any node, not only the current exit, can be measured by the running Core. */
export function speedTestPoolReady(status: ProxyStatus | null | undefined): boolean {
  return status?.running === true || iosMeasurementSession(status)?.pool === true;
}

/** An adopted result stays until another identity is confirmed or the session ends; re-reading it changes nothing. */
export function matchesObservedSession(status: ProxyStatus | null | undefined, epoch: string | undefined): boolean {
  if (!status || status.running || status.iosSystemVpn !== 'ready' || epoch === undefined) return false;
  return status.iosMeasurement === undefined || status.iosMeasurement.epoch === epoch;
}

export function isObservedIosVpn(status: ProxyStatus | null | undefined): boolean {
  return !status?.running && status?.iosSystemVpn !== undefined;
}

/** A cold read must belong to the verified session. A null subscription epoch denotes a warm subscription. */
export function matchesIosMeasurementEpoch(
  status: ProxyStatus | null | undefined,
  epoch: string | undefined,
  subscriptionEpoch?: string | null,
): boolean {
  if (subscriptionEpoch !== undefined && subscriptionEpoch !== (epoch ?? null)) return false;
  if (isObservedIosVpn(status)) {
    return epoch !== undefined && iosMeasurementSession(status)?.epoch === epoch;
  }
  return epoch === undefined;
}

/** Auto without a running confirmed selection has no actual node to advertise. */
export function configuredExitId(status: ProxyStatus | null | undefined, config: UserConfig | null | undefined): string | null {
  if (status?.running) return status.actualServerId ?? null;
  if (status?.iosSystemVpn) return iosMeasurementSession(status)?.serverId ?? null;
  if (config?.selectionIntent?.mode === 'auto') {
    if (config.autoSelectEnabled) return null;
    const intent = config.selectionIntent;
    const target = intent.scope === 'subscription' && intent.subscriptionId ? { scope: 'subscription' as const, subscriptionId: intent.subscriptionId }
      : intent.scope !== 'subscription' ? { scope: intent.scope } : null;
    return target ? config.autoSelectPins?.find(pin => autoSelectChoice(pin.target) === autoSelectChoice(target))?.serverId ?? null : null;
  }
  return config?.selectedServerId ?? null;
}
