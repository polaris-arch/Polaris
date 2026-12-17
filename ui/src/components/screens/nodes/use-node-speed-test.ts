import { useCallback, useMemo, useState } from 'react';
import type { TFunction } from 'i18next';
import type { ServerConfig } from '@/contracts/types';
import type { SpeedTestInvokeResult } from '@/contracts/speed-test';
import { api } from '@/ipc';
import { toast } from '@/lib/error-handler';
import {
  speedTestErrorMessage,
  notInPoolMessage,
  speedTestBlockedMessage,
} from '../shared/speedtest-feedback';
import { speedTestableIds, type SpeedTestCaps } from '@/domain/endpoint-routes';
import { useStopSpeedTest } from '@/store/use-speed-test-run';
import { useLatencyStore, refreshMeasurementLedger } from '@/store/use-latency-store';
import {
  speedTestIdsForSelection,
  type SpeedTestBlockReason,
} from './nodes-logic';

interface UseNodeSpeedTestArgs {
  servers: ServerConfig[];
  visibleServers: ServerConfig[];
  groupServers?: readonly ServerConfig[];
  selectedIds: ReadonlySet<string>;
  speedTestCaps: SpeedTestCaps;
  stagedOnly: ReadonlySet<string>;
  t: TFunction;
}

export function useNodeSpeedTest({
  servers,
  visibleServers,
  groupServers,
  selectedIds,
  speedTestCaps,
  stagedOnly,
  t,
}: UseNodeSpeedTestArgs) {
  const applyLatencyResults = useLatencyStore((s) => s.applyLatencyResults);
  const [testing, setTesting] = useState(false);
  const stop = useStopSpeedTest();

  const speedTestError = useCallback(
    (err: unknown, ctx: string) => {
      console.error(`[NodesScreen] ${ctx} failed:`, err);
      toast.error(speedTestErrorMessage(err, t));
    },
    [t],
  );

  const absorbRunResult = useCallback(
    (result: SpeedTestInvokeResult) => {
      applyLatencyResults(result.results);
      const message = notInPoolMessage(result, t);
      if (message) toast.info(message);
    },
    [applyLatencyResults, t],
  );

  const runSpeedTest = useCallback(
    async (ids: string[], context: string) => {
      if (ids.length === 0) {
        toast.info(t('nodes.noTestableNodes'));
        return;
      }
      setTesting(true);
      try {
        absorbRunResult(await api.server.speedTest(ids));
      } catch (err) {
        speedTestError(err, context);
      } finally {
        refreshMeasurementLedger();
        setTesting(false);
      }
    },
    [absorbRunResult, speedTestError, t],
  );

  const allIds = useMemo(() => speedTestableIds(servers, speedTestCaps, stagedOnly), [servers, speedTestCaps, stagedOnly]);
  const groupIds = useMemo(() => speedTestableIds(groupServers ?? [], speedTestCaps, stagedOnly), [groupServers, speedTestCaps, stagedOnly]);
  const selectionIds = useMemo(() => speedTestIdsForSelection(visibleServers, selectedIds, speedTestCaps, stagedOnly), [visibleServers, selectedIds, speedTestCaps, stagedOnly]);
  const testAll = () => runSpeedTest(allIds, 'speedTest all');
  const testGroup = () => runSpeedTest(groupIds, 'speedTest group');
  const testSelected = () => runSpeedTest(selectionIds, 'speedTest selected');
  const testOne = useCallback(
    async (server: ServerConfig) => {
      try {
        absorbRunResult(await api.server.speedTest([server.id]));
      } catch (err) {
        speedTestError(err, 'speedTest one');
      } finally {
        refreshMeasurementLedger();
      }
    },
    [absorbRunResult, speedTestError],
  );
  const blockedHint = useCallback(
    (reason: SpeedTestBlockReason) => speedTestBlockedMessage(reason, t),
    [t],
  );

  return { testing: testing || stop !== null, stop, testAll, testGroup, testSelected, testOne, blockedHint,
    canTestAll: allIds.length > 0, canTestGroup: groupIds.length > 0, canTestSelection: selectionIds.length > 0 };
}
