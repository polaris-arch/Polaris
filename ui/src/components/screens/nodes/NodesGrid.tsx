import { useAppStore } from '@/store/app-store';
import { SavedAutoSelectControls } from '@/mobile/SavedAutoSelectControls';
import { autoSelectTarget } from '@/domain/auto-select-target';
import type { TFunction } from 'i18next';
import type { ServerConfig, SubscriptionConfig, PendingNodeChanges } from '@/contracts/types';
import type { ServerGroup } from '@/domain/server-grouping';
import { isMeshNode, meshAllowsInternet, type SpeedTestCaps } from '@/domain/endpoint-routes';
import { needsApplyOnSelect } from '@/components/screens/home/pending-select-hint';
import { speedTestBlockReason } from './nodes-logic';
import { NodeCard } from './NodeCard';
import type { MeshNodeRouteBadge } from '@/domain/mesh-route-badges';
import type { NodeUseVia } from './nodes-logic';

interface Props {
  t: TFunction;
  gridRef: React.RefObject<HTMLDivElement | null>;
  gridStyle: React.CSSProperties | undefined;
  visibleServers: readonly ServerConfig[];
  renderedServers: readonly ServerConfig[];
  search: string;
  protoFilter: string;
  activeSub: SubscriptionConfig | undefined;
  activeGroup: ServerGroup | undefined;
  speedTestCaps: SpeedTestCaps;
  stagedOnly: ReadonlySet<string>;
  meshRouteBadges: ReadonlyMap<string, MeshNodeRouteBadge>;
  serverNameById: ReadonlyMap<string, string>;
  selectedServerId: string | null | undefined;
  selectedIds: ReadonlySet<string>;
  batchMode: boolean;
  invalidIndex: Record<string, string>;
  testOne: (server: ServerConfig) => void;
  copyLink: (server: ServerConfig) => void;
  cloneServer: (server: ServerConfig) => void;
  editNode: (server: ServerConfig) => void;
  useNode: (server: ServerConfig, via: NodeUseVia) => void;
  confirmArmed: string | null;
  pendingChanges: PendingNodeChanges;
  deleteNode: (server: ServerConfig) => void;
  toggleSelect: (server: ServerConfig) => void;
  blockedHint: (reason: NonNullable<ReturnType<typeof speedTestBlockReason>>) => string;
}

/** `.node-grid`：空态 / 节点卡列表（渲染窗内的 `renderedServers`，空态判据用全集 `visibleServers`）。 */
export function NodesGrid({
  t,
  gridRef,
  gridStyle,
  visibleServers,
  renderedServers,
  search,
  protoFilter,
  activeSub,
  activeGroup,
  speedTestCaps,
  stagedOnly,
  meshRouteBadges,
  serverNameById,
  selectedServerId,
  selectedIds,
  batchMode,
  invalidIndex,
  testOne,
  copyLink,
  cloneServer,
  editNode,
  useNode,
  confirmArmed,
  pendingChanges,
  deleteNode,
  toggleSelect,
  blockedHint,
}: Props) {
  const autoSelected = useAppStore(state => state.config?.selectionIntent !== undefined);
  const empty = visibleServers.length === 0;
  const filtered = Boolean(search || protoFilter);
  return (
    <div className="node-grid" ref={gridRef} style={gridStyle} data-empty-results={empty || undefined}>
      {!batchMode && !!activeGroup?.servers.length && <SavedAutoSelectControls t={t} target={autoSelectTarget(activeGroup)} variant="card" />}
      {empty ? (
        <div className="nodes-empty" data-empty-kind={filtered ? 'search' : 'plain'}>
          <p>
            {filtered
              ? t('nodes.emptyFiltered')
              : activeSub
                ? t('nodes.emptySub')
                : activeGroup?.isMesh
                  ? t('nodes.meshEmpty')
                  : t('nodes.empty')}
          </p>
          {filtered && <small>{t('connections.emptySearchHint')}</small>}
        </div>
      ) : (
        renderedServers.map((server) => {
          const source = activeGroup?.sources?.[server.id];
          const isMesh = activeGroup?.isMesh || source?.kind === 'mesh' || isMeshNode(server);
          const lanOnly = isMesh && !meshAllowsInternet(server);
          const blockReason = speedTestBlockReason(server, speedTestCaps, stagedOnly.has(server.id));
          const meshRouteBadge = meshRouteBadges.get(server.id);
          return (
            <NodeCard
              key={server.id}
              server={server}
              sourceLabel={source ? source.kind === 'subscription' ? source.name : t(`nodes.tab.${source.kind}`) : undefined}
              isCurrent={server.id === selectedServerId}
              autoSelected={autoSelected}
              isExit={isMesh}
              lanOnly={lanOnly}
              speedTestable={blockReason === null}
              speedTestBlockedHint={blockReason ? blockedHint(blockReason) : undefined}
              meshRouteBadge={meshRouteBadge}
              serverNameById={serverNameById}
              selected={selectedIds.has(server.id)}
              batchMode={batchMode}
              invalidReason={invalidIndex[server.id]}
              stagedOnly={stagedOnly.has(server.id)}
              onSpeedTest={testOne}
              onCopy={copyLink}
              onClone={cloneServer}
              onEdit={editNode}
              onUse={useNode}
              useConfirming={confirmArmed === `node-use:${server.id}`}
              useNeedsApply={needsApplyOnSelect(pendingChanges, server.id)}
              onDelete={deleteNode}
              deletable={!server.subscriptionId}
              deleteConfirming={confirmArmed === `node-del:${server.id}`}
              onToggleSelect={toggleSelect}
            />
          );
        })
      )}
    </div>
  );
}
