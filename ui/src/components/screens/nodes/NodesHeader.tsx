import { NodeSpeedIcon } from '@/icons/NodeSpeedIcon';
import { NodeSpeedStopIcon } from '@/icons/NodeSpeedStopIcon';
import type { TFunction } from 'i18next';
import type { DialogDesc, NodeAdded } from '@/components/dialogs/dialog-store';
import type { AnchoredMenu } from '@/lib/use-anchored-menu';

interface Props {
  children: React.ReactNode;
  t: TFunction;
  testAll: () => void;
  /** 有批量测速在跑：原「全部测速」按钮改为停止。 */
  stop: { pending: boolean; run: () => void } | null;
  testing: boolean;
  canTestAll: boolean;
  canTestScoped: boolean;
  testScoped: () => void;
  batchMode: boolean;
  addMenu: boolean;
  setAddMenu: React.Dispatch<React.SetStateAction<boolean>>;
  addWrapRef: React.RefObject<HTMLDivElement | null>;
  addAnchored: AnchoredMenu<HTMLButtonElement, HTMLDivElement>;
  openDialog: (dialog: DialogDesc) => void;
  setActiveTab: (id: string) => void;
  showAdded: NodeAdded;
  openMeshJoin: () => void;
}

/** Node page actions that apply to the active group, selected nodes, or the whole list. */
export function NodesHeader({
  children,
  t,
  testAll,
  stop,
  testing,
  canTestAll,
  canTestScoped,
  testScoped,
  batchMode,
  addMenu,
  setAddMenu,
  addWrapRef,
  addAnchored,
  openDialog,
  setActiveTab,
  showAdded,
  openMeshJoin,
}: Props) {
  return (
    <div className="nodes-dock-primary">
        <div ref={addWrapRef} className="nodes-dock-add floating-action-tiles" onKeyDown={event => {
          if (!addMenu || event.key !== 'Escape') return;
          event.preventDefault();
          event.stopPropagation();
          setAddMenu(false);
          addAnchored.anchorRef.current?.focus({ preventScroll: true });
        }}>
          <button
            ref={addAnchored.anchorRef}
            type="button"
            className="btn ghost"
            aria-label={t('node.addTitle')}
            aria-haspopup="menu"
            aria-expanded={addMenu}
            onClick={() => setAddMenu((v) => !v)}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
              <path d="M12 5v14M5 12h14" />
            </svg>
            <span>{t('nodes.add')}</span>
          </button>
          {addMenu && (
            <div
              ref={addAnchored.menuRef}
              className="mini-menu"
              role="menu"
              style={addAnchored.style}
              inert={!addAnchored.positioned}
            >
              <button
                type="button"
                className="mi"
                role="menuitem"
                data-collapse-floating-actions
                onClick={() => {
                  setAddMenu(false);
                  openDialog({ kind: 'node', onAdded: showAdded });
                }}
              >
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                  <path d="M12 20h9M16.5 3.5a2.1 2.1 0 013 3L7 19l-4 1 1-4z" />
                </svg>
                <span>{t('nodes.manualAdd')}</span>
              </button>
              <button
                type="button"
                className="mi"
                role="menuitem"
                data-collapse-floating-actions
                onClick={() => {
                  setAddMenu(false);
                  openMeshJoin();
                }}
              >
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                  <path d="M9 15l6-6M8 8a3 3 0 10-3 3M16 16a3 3 0 103 3" />
                </svg>
                <span>{t('nodes.meshAddAccess')}</span>
              </button>
              <div className="mm-sep" role="separator" />
              <button
                type="button"
                className="mi"
                role="menuitem"
                data-collapse-floating-actions
                onClick={() => {
                  setAddMenu(false);
                  openDialog({ kind: 'import', onAdded: () => setActiveTab('manual') });
                }}
              >
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                  <path d="M12 3v11M8 10l4 4 4-4M4 15v3a2 2 0 002 2h12a2 2 0 002-2v-3" />
                </svg>
                <span>{t('nodes.manualImport')}</span>
              </button>
              <button
                type="button"
                className="mi"
                role="menuitem"
                data-collapse-floating-actions
                onClick={() => {
                  setAddMenu(false);
                  openDialog({ kind: 'sub', onAdded: setActiveTab });
                }}
              >
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                  <path d="M4 11a9 9 0 019 9M4 4a16 16 0 0116 16" />
                </svg>
                <span>{t('nodes.addSubscription')}</span>
              </button>
            </div>
          )}
        </div>
      {children}
        <div className="nodes-dock-speed floating-action-tiles" role="group" aria-label={t('nodes.speedScope.label')}>
          <button type="button" className="btn ghost" data-collapse-floating-actions onClick={testScoped}
            aria-label={t(batchMode ? 'nodes.speedScope.selectionAction' : 'nodes.speedScope.groupAction')}
            disabled={testing || !canTestScoped}>
            <NodeSpeedIcon />
            <span>{t(batchMode ? 'nodes.speedScope.selection' : 'nodes.speedScope.group')}</span>
          </button>
          <button type="button" className="btn ghost" data-collapse-floating-actions onClick={stop ? stop.run : testAll}
            aria-label={t(stop ? 'nodes.stopTest' : 'nodes.testAll')} data-tip={t(stop ? 'nodes.stopTest' : 'nodes.testAll')}
            disabled={stop ? stop.pending : testing || !canTestAll}>
            {stop ? <NodeSpeedStopIcon /> : <NodeSpeedIcon />}<span>{t(stop ? 'common.stop' : 'common.all')}</span>
          </button>
        </div>
    </div>
  );
}
