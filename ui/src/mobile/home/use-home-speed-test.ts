import { cancelMeasurementConsent } from '../MeasurementStartNotice';
import { runMobileSpeedTest, useMobileSpeedTestStore, mobileSpeedTestBusy } from '../use-mobile-speed-test';
import { useStopSpeedTest } from '@/store/use-speed-test-run';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { ServerConfig } from '@/contracts/types';
import { getEffectiveConfig, useAppStore } from '@/store/app-store';
import { isSentinelSelection } from '@/domain/direct-selection';
import { configuredExitId } from '@/domain/actual-exit';
import { manualSpeedTestCaps } from '@/domain/endpoint-routes';
import { stagedOnlyIds } from '@/lib/staged-config';
import { speedTestBlockReason } from '@/components/screens/nodes/nodes-logic';
import {
  notInPoolMessage,
  observedSpeedTestBlock,
  speedTestBlockedMessage,
  speedTestErrorMessage,
} from '@/components/screens/shared/speedtest-feedback';
import { batchSpeedTestFeedback, planAllHomeSpeedTest } from './home-speedtest';
import type { LatencyCheckVM } from './view-model';

/** Manual current/all actions; automatic current RTT is scheduled by Rust after IP probing. */
export function useHomeSpeedTest(args: {
  servers: readonly ServerConfig[];
  diskServers: readonly ServerConfig[];
  selectedId: string | null;
  running: boolean;
  routing: string;
}): LatencyCheckVM {
  const { t } = useTranslation();
  const globalBusy = useMobileSpeedTestStore(mobileSpeedTestBusy);
  const stop = useStopSpeedTest();
  const proxyStatus = useAppStore(s => s.proxyStatus);
  const observed = proxyStatus?.running ? undefined : proxyStatus?.iosSystemVpn;
  const [busyKind, setBusyKind] = useState<'current' | 'all' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<LatencyCheckVM['feedback']>(null);
  const inFlight = useRef<'current' | 'all' | null>(null);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; cancelMeasurementConsent(); };
  }, []);

  const selected = args.servers.find((s) => s.id === args.selectedId);
  const direct = args.routing === 'direct' || isSentinelSelection(args.selectedId);
  const stagedOnly = stagedOnlyIds(args.servers, args.diskServers);
  const caps = manualSpeedTestCaps(args.running);
  const allIds = useMemo(
    () => planAllHomeSpeedTest(args.servers, args.diskServers, args.running),
    [args.servers, args.diskServers, args.running],
  );
  const resolveOnClick = observed === 'ready' && !proxyStatus?.iosMeasurement && args.selectedId === null && allIds.length > 0;
  const blocked = direct
    ? t('nodes.speedTestSentinelExit')
    : !args.running && !caps.normalMainRequired
      ? t('mobileHome.connectToTest')
      : selected
        ? (() => {
            const reason = speedTestBlockReason(
              selected,
              caps,
              stagedOnly.has(selected.id),
            );
            return reason ? speedTestBlockedMessage(reason, t) : null;
          })()
        : resolveOnClick ? null : t('nodes.speedTestNoActiveExit');
  const allUnavailable = observedSpeedTestBlock(proxyStatus, t)
    ?? (allIds.length === 0 ? t('nodes.noTestableNodes') : null);
  const runCurrent = useCallback(async (): Promise<void> => {
    if (blocked || (!selected && !resolveOnClick)) {
      setError(blocked);
      return;
    }
    const isCurrent = () => {
      const config = getEffectiveConfig();
      const status = useAppStore.getState().proxyStatus;
      return (observed === 'ready'
        ? !status?.running && status?.iosSystemVpn === 'ready'
        : configuredExitId(status, config) === selected?.id)
        && (config?.proxyMode ?? 'smart') === args.routing;
    };
    if (inFlight.current !== null) return;
    inFlight.current = 'current';
    setBusyKind('current');
    setError(null);
    setFeedback(null);
    try {
      const result = await runMobileSpeedTest(selected ? [selected.id] : [], 'current', Object.assign(isCurrent, { isCurrent }));
      if (!result || !isCurrent()) return;
      const skipped = notInPoolMessage(result, t);
      if (skipped && mounted.current) setError(skipped);
    } catch (cause) {
      if (isCurrent() && mounted.current) setError(speedTestErrorMessage(cause, t));
    } finally {
      inFlight.current = null;
      if (mounted.current) setBusyKind(null);
    }
  }, [args.routing, blocked, observed, resolveOnClick, selected, t]);

  const runAll = useCallback(async (): Promise<void> => {
    if (inFlight.current !== null) return;
    if (allUnavailable) {
      setFeedback({ tone: 'info', text: allUnavailable });
      return;
    }
    inFlight.current = 'all';
    setBusyKind('all');
    setError(null);
    setFeedback(null);
    try {
      const result = await runMobileSpeedTest(allIds, 'all');
      if (!result) return;
      // A batch belongs to all eligible server IDs, not to the selected exit or route.
      if (mounted.current) setFeedback(batchSpeedTestFeedback(result, allIds.length, t));
    } catch (cause) {
      if (mounted.current) setError(speedTestErrorMessage(cause, t));
    } finally {
      inFlight.current = null;
      if (mounted.current) setBusyKind(null);
    }
  }, [allIds, allUnavailable, t]);

  return {
    busyKind,
    busy: globalBusy || stop !== null,
    error,
    feedback,
    blocked,
    blockedStatus: !args.running ? t('home.unlockStatus.idle') : t('mobileHome.notApplicable'),
    allUnavailable,
    onRunCurrent: () => void runCurrent(),
    onRunAll: () => void runAll(),
    stop,
  };
}
