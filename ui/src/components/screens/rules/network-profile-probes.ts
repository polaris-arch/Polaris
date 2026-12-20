import { useEffect, useMemo, useState } from 'react';
import type { ResolvedProbe, UserConfig } from '@/contracts/types';
import { resolvedProfilesForConfig } from '@/domain/network-profile';
import { api } from '@/ipc';
import { useAppStore } from '@/store/app-store';

/** Read back matches after Core's change signal or a change to the relevant configuration. */
export function useResolvedProbes(config: Pick<UserConfig, 'networkProfiles'> | null, refresh = 0) {
  const saved = useAppStore((s) => s.config?.networkProfiles);
  const shown = config?.networkProfiles;
  const [matchTick, setMatchTick] = useState(0);
  const request = useMemo(() => ({ config, saved, refresh }), [config, saved, refresh]);
  const [snapshot, setSnapshot] = useState<{ request: typeof request; matchTick: number; list: ResolvedProbe[] | null } | null>(null);
  useEffect(() => api.networkProfile.onMatchChanged(() => setMatchTick((n) => n + 1)), []);
  useEffect(() => {
    let active = true;
    api.networkProfile
      .resolvedSources()
      .then((list) => {
        if (active) setSnapshot({ request, matchTick, list: Array.isArray(list) ? list : null });
      })
      .catch(() => {
        if (active) setSnapshot({ request, matchTick, list: null });
      });
    return () => {
      active = false;
    };
  }, [request, matchTick]);
  const list = snapshot?.request === request && snapshot.matchTick === matchTick ? snapshot.list : null;
  const resolved = useMemo(() => list && resolvedProfilesForConfig(list, saved, shown), [list, saved, shown]);
  const wifiPermissionGranted = list?.find((profile) => typeof profile.wifiPermissionGranted === 'boolean')?.wifiPermissionGranted;
  return { resolved, wifiPermissionGranted };
}
