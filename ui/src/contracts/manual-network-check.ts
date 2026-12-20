import type { IpInfoSnapshot, ProxyStatus } from './types';
import type { UnlockSnapshot } from './unlock-detection';
import { iosMeasurementSession } from '../domain/actual-exit';

export interface ManualNetworkCheckContext {
  requestId: string;
  mainGeneration: number;
  startTime?: number;
  iosMeasurementEpoch?: string;
}

export interface ManualNetworkCheckResult {
  context: ManualNetworkCheckContext;
  ipInfo: { data?: IpInfoSnapshot; error?: { code: string } };
  unlock: { data?: UnlockSnapshot; error?: { code: string } };
}

/** Consume only the requested run, after a fresh status read confirms its ready main still exists. */
export function manualNetworkContextMatches(
  context: ManualNetworkCheckContext,
  requestId: string,
  status: ProxyStatus | null,
): boolean {
  if (!status || context.requestId !== requestId || !Number.isSafeInteger(context.mainGeneration)
    || status.mainGeneration !== context.mainGeneration || status.startTime !== context.startTime) return false;
  if (status.running) return context.iosMeasurementEpoch === undefined;
  return context.iosMeasurementEpoch !== undefined
    && iosMeasurementSession(status)?.epoch === context.iosMeasurementEpoch;
}
