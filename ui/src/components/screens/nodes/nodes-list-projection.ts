import type { ServerConfig } from '@/contracts/types';
import { sortServersByLatency } from '@/domain/server-latency-sort';
import { sortServersByName, type ServerGroup } from '@/domain/server-grouping';

/** The list sort choices owned by the nodes toolbar. */
export type NodesListSortKey = 'default' | 'name' | 'lat' | 'proto';

/** P115 keeps import order as an explicit choice; Name is the initial sort. */
export const DEFAULT_NODES_LIST_SORT = 'name' satisfies NodesListSortKey;
export const NODE_LIST_SORT_OPTIONS = [
  { value: 'default', labelKey: 'nodes.sort.default' },
  { value: 'name', labelKey: 'nodes.sort.nameDefault' },
  { value: 'lat', labelKey: 'nodes.sort.latency' },
  { value: 'proto', labelKey: 'nodes.sort.protocol' },
] as const satisfies readonly { value: NodesListSortKey; labelKey: string }[];

/**
 * Derive the complete set of nodes addressed by the current toolbar state.
 *
 * This deliberately returns the full filtered result, not the render batch.
 * Selection, bulk actions, and the visible-scope speed test all operate on
 * this projection; only the render tail is sliced later by `useScrollBatch`.
 */
export function projectVisibleServers(
  activeGroup: ServerGroup | undefined,
  search: string,
  protoFilter: string,
  sortKey: NodesListSortKey,
  latencies: Readonly<Record<string, number | null>>,
): ServerConfig[] {
  if (!activeGroup) return [];

  let list = [...activeGroup.servers];
  const query = search.trim().toLowerCase();
  if (query) {
    list = list.filter(
      (server) =>
        server.name.toLowerCase().includes(query) ||
        server.address.toLowerCase().includes(query) ||
        !!activeGroup.sources?.[server.id]?.name.toLowerCase().includes(query),
    );
  }
  if (protoFilter) {
    const protocol = protoFilter.toLowerCase();
    list = list.filter((server) => server.protocol.toLowerCase() === protocol);
  }

  // Direction is intentionally fixed: name/protocol A→Z and latency low→high.
  if (sortKey === 'name') {
    list = sortServersByName(list);
  } else if (sortKey === 'lat') {
    // The domain comparator keeps missing measurements at the end.
    list = sortServersByLatency(list, (id) => latencies[id], 'asc');
  } else if (sortKey === 'proto') {
    list.sort((a, b) => a.protocol.localeCompare(b.protocol));
  }
  return list;
}
