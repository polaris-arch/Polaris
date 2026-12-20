import { SavedAutoSelectControls } from '@/mobile/SavedAutoSelectControls';
import { autoSelectTarget } from '@/domain/auto-select-target';
import { MeasurementLabel } from '../MeasurementLabel';
import { useLayoutEffect, useMemo, useRef, useState, type ReactElement, type ReactNode } from 'react';
import { useRowWindow } from '@/lib/use-row-window';
import type { SubscriptionConfig } from '@/contracts/types';
import { defaultOpenGroupIds, groupServersBySubscription, sortServersByName } from '@/domain/server-grouping';
import { revealSiblingGroup, useRevealAfterCommit } from '@/components/reveal';
import { latLevel } from '@/components/screens/shared/format';
import { sortServersByLatency } from '@/domain/server-latency-sort';
import type { NodePickRow, HomeScreenViewProps } from './view-model';

/** Same provenance/order/defaults as PC NodeMenu. Search never mutates the manual collapse set. */
export function HomeNodePickerList({ rows, subscriptions = [], query, sortByLatency, t, onUseAsExit, autoSelectControls }: {
  rows: readonly NodePickRow[];
  autoSelectControls?: ReactNode;
  subscriptions?: readonly SubscriptionConfig[];
  query: string;
  sortByLatency: boolean;
  t: HomeScreenViewProps['t'];
  onUseAsExit: HomeScreenViewProps['onUseAsExit'];
}): ReactElement {
  const groups = useMemo(() => groupServersBySubscription(rows.map(row => row.server), [...subscriptions]), [rows, subscriptions]);
  const selectedId = rows.find(row => row.isCurrent)?.server.id;
  const defaultOpen = defaultOpenGroupIds(groups, selectedId);
  // The picker unmounts on close. Within this opening, publications must not
  // overwrite user choices; only newly arriving groups receive a default.
  const [openGroups, setOpenGroups] = useState<Map<string, boolean>>(
    () => new Map(groups.map(group => [group.id, defaultOpen.has(group.id)])),
  );
  if (groups.some(group => !openGroups.has(group.id))) {
    const next = new Map(openGroups);
    for (const group of groups) {
      if (!next.has(group.id)) next.set(group.id, defaultOpen.has(group.id));
    }
    // As in NodeMenu, reconcile before committing interactive children.
    setOpenGroups(next);
  }
  const byId = useMemo(() => new Map(rows.map(row => [row.server.id, row])), [rows]);
  const needle = query.trim().toLowerCase();
  const shown = useMemo(() => groups.map(group => {
    const filtered = group.servers.filter(server => !needle || server.name.toLowerCase().includes(needle) ||
      server.address.toLowerCase().includes(needle) || server.protocol.toLowerCase().includes(needle));
    return { ...group, servers: sortByLatency ? sortServersByLatency(filtered, id => {
      const row = byId.get(id);
      return row && !row.latencyStale ? row.latencyMs : null;
    }) : sortServersByName(filtered) };
  }).filter(group => group.servers.length > 0), [groups, needle, sortByLatency, byId]);
  const items = useMemo(() => shown.flatMap(group => {
    const open = !!needle || !!openGroups.get(group.id);
    return [{ group, open }, ...(open ? [{ group, controls: true as const }, ...group.servers.map(server => ({ server }))] : [])];
  }), [shown, needle, openGroups]);
  const list = useRef<HTMLUListElement>(null);
  const { start, end, style, reveal } = useRowWindow(list, '.h-picker-scroll', items, 1);
  // The sheet opens on the current node.
  const opened = useRef(false);
  useLayoutEffect(() => {
    if (opened.current) return;
    const current = items.findIndex(item => 'server' in item && item.server.id === selectedId);
    if (current < 0) return;
    opened.current = true;
    if (current < start || current >= end) reveal(current);
  });
  const scheduleReveal = useRevealAfterCommit();
  if (shown.length === 0) return <>{autoSelectControls}<p className="h-empty">{t('mobileHome.noMatchingNode')}</p></>;
  return <>{autoSelectControls}<ul className="h-picklist" ref={list} style={style}>
    {items.slice(start, end).map(item => {
      if ('server' in item) {
        const { server } = item;
        const row = byId.get(server.id)!;
        return <li key={server.id} data-picker-node={server.id}>
          <button type="button" className={`h-pickrow${row.isCurrent ? ' cur' : ''}`} data-exit-write="home-node-pick" aria-current={row.isCurrent ? 'true' : undefined} onClick={() => onUseAsExit(server)}>
            <span className="h-pickname">{server.name}</span>
            <span className="h-pickmeta"><span className="h-pill">{row.protocolLabel}</span>
              {row.stagedOnly && <span className="h-pill warn">{t('home.stagedOnlyBadge')}</span>}
              <span className={`h-lat ${row.latencyStale ? 'none' : latLevel(row.latencyMs)}`}>
                <MeasurementLabel serverId={server.id} displayedServer={server} translate={t} mobileGrade />
              </span>
            </span>
          </button>
        </li>;
      }
      const { group } = item;
      if ('controls' in item) return <li key={`${group.id}:auto`}><SavedAutoSelectControls t={t} target={autoSelectTarget(group)} /></li>;
      const { open } = item;
      const label = group.isManual ? t('nodes.tab.manual') : group.isMesh ? t('nodes.tab.mesh') : group.name;
      return <li key={`${group.id}:group`} className="h-pick-group-marker"><button type="button" className="h-pick-group" data-group-id={group.id} aria-expanded={open} disabled={!!needle}
        onClick={event => {
          const header = event.currentTarget.parentElement!;
          setOpenGroups(previous => { const next = new Map(previous); next.set(group.id, !previous.get(group.id)); return next; });
          scheduleReveal(open ? null : () => revealSiblingGroup(header));
        }}>
        <svg className={`h-pick-group-chevron${open ? ' open' : ''}`} viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden><path d="m9 6 6 6-6 6" /></svg>
        <span>{label}</span><span className="h-pick-group-count">{group.servers.length}</span>
      </button></li>;
    })}
  </ul></>;
}
