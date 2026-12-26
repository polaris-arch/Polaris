import { useEffect, useMemo, useState } from 'react';
import type { MeshRouteReport } from '@/contracts/mesh-route-report';
import type { UserConfig } from '@/contracts/types';
import { api } from '@/ipc';
import { useAppStore } from '@/store/app-store';
import { createLatestReportLoader, type ReportLoadState } from '@/components/screens/settings/latest-report-loader';

/** Runtime identity and route sources can change independently of saved config. */
export function useMeshRouteVersion() {
  return useAppStore(({ proxyStatus: status }) => [
    status?.running === true, status?.mainGeneration, status?.startTime, status?.meshRouteSourceRevision,
  ].join(':'));
}

export function useMeshRouteReport(savedConfig: UserConfig | null) {
  const version = useMeshRouteVersion();
  const [state, setState] = useState<ReportLoadState<MeshRouteReport>>({
    report: null, loading: true, error: false,
  });
  const loader = useMemo(() => createLatestReportLoader(
    () => api.config.meshRouteReport(), setState,
  ), []);
  useEffect(() => {
    loader.refresh();
    return () => loader.invalidate();
  }, [loader, savedConfig, version]);
  return { ...state, refresh: loader.refresh };
}
