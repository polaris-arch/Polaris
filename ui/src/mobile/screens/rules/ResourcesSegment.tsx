import { IosPageActions } from '../../IosPageActions';
import type { ReactElement } from 'react';
import { FloatingActions } from '@/shared/FloatingActions';
import { NavSettingsIcon, ResetIcon } from '@/components/Icons';
import { fmtBytes } from '@/components/screens/shared/format';
import { relativeTimeTextIso } from '@/lib/relative-time';
import {
  ActionSheet,
  EmptyState,
  InlineError,
  MoreIcon,
  ProgressBar,
  RefreshIcon,
  type SheetAction,
} from './Primitives';
export type ResourceSource = 'all' | 'builtin' | 'external';

export interface ResourceRowModel {
  id: string;
  name: string;
  builtin: boolean;
  /** 由规则集反算的引用数（0 = 未引用）。内置资源恒 0，用「系统」变体表达。 */
  references: number;
  /** 下载中的完成比（0–1）；不在下载中为 undefined。 */
  progress?: number;
  /** 上一次更新失败 ⇒ 主动作文案换成「立即重试」。 */
  failed?: boolean;
  /** 已取消（非失败语义，不用 warn 色）。 */
  cancelled?: boolean;
  /** 文件字节数（`RuleResource.size`，`data-contract.json#sources.rule-resources`）。 */
  size?: number;
  /** 上一次成功下载的 ISO 时间戳（`RuleResource.downloadedAt`，同一条源）。 */
  updatedAt?: string;
}

export interface ResourcesSegmentProps {
  t: (key: string, vars?: Record<string, unknown>) => string;
  source: ResourceSource;
  onSourceChange: (next: ResourceSource) => void;
  loading: boolean;
  error: boolean;
  groups: ReadonlyArray<{ key: string; label: string; rows: readonly ResourceRowModel[] }>;
  updatingAll: boolean;
  updatingIds: ReadonlySet<string>;
  onUpdateAll: () => void;
  /** 重置内置资源（原地二次确认）。 */
  onResetBuiltin: () => void;
  resetConfirming: boolean;
  onUpdateOne: (id: string) => void;
  onCancel: (id: string) => void;
  onDelete: (id: string) => void;
  errorOf: (key: string) => string | undefined;
  /** 处于「再点一次即删」待定态的资源 id。 */
  deleteConfirmingId: string | null;
  /** 打开了动作面板的资源 id（单点持有：同屏两个面板同时开是误触面）。 */
  sheetId: string | null;
  onOpenSheet: (id: string | null) => void;

  /** 从内置目录挑一份资源加进来（开表单宿主的 `res-catalog` 那一层）。 */
  onCatalog: () => void;
  /** 按 URL 下载一份外部资源（开表单宿主的 `res-url` 那一层）。 */
  onUrlDownload: () => void;
  autoUpdatePolicy: string;
  onAutoUpdateSettings: () => void;
  dockPageActions?: boolean;
}


/** Mobile presentation: MobileRulesScreen still owns every
 * resource read, mutation, confirmation, staged edit and error decision. */
export function ResourcesSegment({
  t,
  source,
  onSourceChange,
  loading,
  error,
  groups,
  updatingAll,
  updatingIds,
  onUpdateAll,
  onResetBuiltin,
  resetConfirming,
  onUpdateOne,
  onCancel,
  onDelete,
  errorOf,
  deleteConfirmingId,
  sheetId,
  onOpenSheet,
  onCatalog,
  onUrlDownload,
  autoUpdatePolicy,
  onAutoUpdateSettings,
  dockPageActions = false,
}: ResourcesSegmentProps): ReactElement {
  const rowCount = groups.reduce((count, group) => count + group.rows.length, 0);
  const updateLabel = t('resources.updateAll');
  const resetLabel = resetConfirming ? t('resources.resetBuiltinConfirm') : t('resources.resetBuiltin');
  const sources = [
    { id: 'all' as const, label: t('resources.src.all') },
    { id: 'builtin' as const, label: t('resources.src.builtin') },
    { id: 'external' as const, label: t('resources.src.external') },
  ];

  const resourceEntries = (floating: boolean) => (
    <>
      <button type="button" className="rc-action" data-ios-page-action="catalog"
        aria-label={t('resources.catalog')} aria-haspopup="dialog" onClick={onCatalog}>
        {floating && <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden>
          <path d="M4 6h16M4 12h16M4 18h10" />
        </svg>}
        <span>{t('resources.catalog')}</span>
      </button>
      <button type="button" className="rc-action" data-ios-page-action="url"
        aria-label={t('resources.urlDownload')} aria-haspopup="dialog" onClick={onUrlDownload}>
        {floating && <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden>
          <path d="M12 3v12m-4-4 4 4 4-4M5 16v4h14v-4" />
        </svg>}
        <span>{t(floating ? 'resources.download' : 'resources.urlDownload')}</span>
      </button>
    </>
  );
  const maintenanceActions = (floating: boolean) => (
    <>
      <button type="button" className="rc-action rc-icon" aria-label={updateLabel}
        disabled={updatingAll || loading || error || rowCount === 0} onClick={onUpdateAll}>
        <RefreshIcon />
        {floating && <span>{t('resources.update')}</span>}
      </button>
      <button type="button" className={`rc-action rc-icon rc-reset${resetConfirming ? ' confirming' : ''}`}
        aria-label={resetLabel} onClick={onResetBuiltin}>
        <ResetIcon />
        {resetConfirming ? <span>{resetLabel}</span> : floating && <span>{t('resources.resetShort')}</span>}
      </button>
    </>
  );
  return (
    <section className="rc-section" aria-label={t('mobileRules.seg.resources')}>
      <div className="rc-toolbar">
        <div className="rc-toolbar-head">
          <div className="rc-sources" role="group" aria-label={t('resources.srcFilter')}>
            {sources.map((option) => (
              <button
                key={option.id}
                type="button"
                className="rc-source"
                aria-pressed={source === option.id}
                onClick={() => onSourceChange(option.id)}
              >
                {option.label}
              </button>
            ))}
          </div>
          <div className="rc-toolbar-quick">
            <span className="rc-count" aria-label={`${t('resources.srcFilter')} ${rowCount}`}>{rowCount}</span>
            <button type="button" className="rc-action rc-icon" aria-label={t('resources.autoUpdateSettings')}
              onClick={onAutoUpdateSettings}>
              <NavSettingsIcon aria-hidden />
            </button>
            {!dockPageActions && <div className="rc-inline-maintenance">{maintenanceActions(false)}</div>}
          </div>
        </div>
        {dockPageActions ? (
          <FloatingActions>
            <div className="floating-action-grid rc-floating-actions">
              {resourceEntries(true)}{maintenanceActions(true)}
            </div>
          </FloatingActions>
        ) : <IosPageActions page="resources" fallback={<div className="rc-toolbar-actions" data-ios-page-actions="" data-ios-page-id="resources">{resourceEntries(false)}</div>}>
          <div className="floating-action-grid rc-floating-actions">
            {resourceEntries(true)}{maintenanceActions(true)}
          </div>
        </IosPageActions>}
        <div className="rc-toolbar-foot">
          <span className="rc-group-note">{autoUpdatePolicy}</span>
          <InlineError text={errorOf('res:all')} />
          <InlineError text={errorOf('res:reset')} />
          <InlineError text={errorOf('res:settings')} />
        </div>
      </div>

      {loading ? (
        <EmptyState text={t('resources.loading')} />
      ) : error ? (
        <EmptyState text={t('resources.loadError')} />
      ) : rowCount === 0 ? (
        <EmptyState text={t('resources.empty')} />
      ) : (
        <div className="rc-groups">
          {groups.map((group) => (
            <section className="rc-group" key={group.key} aria-label={group.label}>
              <h3 className="rc-group-title">
                <span>{group.label}</span>
                <small>{group.rows.length}</small>
              </h3>
              {group.rows.some((row) => row.builtin) && (
                <p className="rc-group-note">{t('resources.refSystemBaseline')}</p>
              )}
              <div className="rc-list m-item-grid">
                {group.rows.map((row) => {
                  const downloading = row.progress !== undefined;
                  const confirming = deleteConfirmingId === row.id;
                  const actions: Array<SheetAction | 'separator'> = downloading
                    ? [{ id: 'cancel', label: t('resources.cancel'), onSelect: () => onCancel(row.id) }]
                    : [
                        {
                          id: 'update',
                          label: row.failed ? t('resources.retryNow') : t('resources.update'),
                          icon: <RefreshIcon />,
                          disabled: updatingAll || updatingIds.has(row.id),
                          onSelect: () => { if (!updatingAll && !updatingIds.has(row.id)) onUpdateOne(row.id); },
                        },
                        ...(row.builtin ? [] : [{
                          id: 'delete',
                          label: confirming
                            ? row.references > 0
                              ? t('resources.deleteConfirmRefd', { count: row.references })
                              : t('resources.deleteConfirmPlain')
                            : t('common.delete'),
                          danger: true,
                          confirming,
                          onSelect: () => onDelete(row.id),
                        } satisfies SheetAction]),
                      ];
                  return (
                    <article className="rc-row" key={row.id}>
                      <div className="rc-row-body">
                        <div className="rc-title-line">
                          <h4>{row.name}</h4>
                          <span className="rc-origin">
                            {row.builtin ? t('resources.src.builtin') : t('resources.src.external')}
                          </span>
                        </div>
                        <div className="rc-meta" data-res-meta={row.id}>
                          <span>{t('resources.col.size')} {fmtBytes(row.size)}</span>
                          {!downloading && !row.failed && !row.cancelled && (
                            <span>{t('resources.col.updated')} {relativeTimeTextIso(row.updatedAt, t) || '—'}</span>
                          )}
                        </div>
                        <div className="rc-status" aria-live="polite">
                          {row.builtin ? (
                            <span className="rc-status-item">{t('resources.smartRouting')}</span>
                          ) : row.references > 0 ? (
                            <span className="rc-status-item">
                              {t('resources.refCountAria', { count: row.references })}
                            </span>
                          ) : (
                            <span className="rc-status-item">{t('resources.unreferenced')}</span>
                          )}
                          {row.failed && <span className="rc-status-item warn">{t('resources.updateFailed')}</span>}
                          {row.cancelled && <span className="rc-status-item">{t('resources.cancelled')}</span>}
                        </div>
                        <InlineError text={errorOf(`res:${row.id}`)} />
                        {downloading && <ProgressBar ratio={row.progress ?? 0} label={t('resources.update')} />}
                      </div>
                      <div className="rc-row-actions">
                        <button
                          type="button"
                          className="rc-more"
                          aria-label={`${row.name} · ${t('mobileRules.more')}`}
                          aria-haspopup="dialog"
                          aria-expanded={sheetId === row.id}
                          onClick={() => onOpenSheet(row.id)}
                        >
                          <MoreIcon />
                        </button>
                      </div>
                      {sheetId === row.id && (
                        <ActionSheet
                          title={row.name}
                          actions={actions}
                          onClose={() => onOpenSheet(null)}
                          closeLabel={t('common.close')}
                        />
                      )}
                    </article>
                  );
                })}
              </div>
            </section>
          ))}
        </div>
      )}
    </section>
  );
}
