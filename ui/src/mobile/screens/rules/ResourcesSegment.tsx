import { reserveSheetFocusReturn } from '../../sheet-trigger';
import { IosPageActions } from '../../IosPageActions';
import { MobileInfo } from '../../MobileInfo';
import type { RuleResourceAutoStatus } from '@/components/screens/settings/settings-logic';
import { useState, type ReactElement } from 'react';
import { useTranslation } from 'react-i18next';
import { FloatingActions, FloatingActionDismiss } from '@/shared/FloatingActions';
import { appPresetLabel } from '@/components/hover-cards/AppRuleHoverCard';
import type { ResourceRef } from '@/domain/rule-resource-refs';
import { NavSettingsIcon, ReferenceLinkIcon, ResetIcon, ResourceDockIcon } from '@/components/Icons';
import { fmtBytes } from '@/components/screens/shared/format';
import { relativeTimeTextIso } from '@/lib/relative-time';
import {
  ActionSheet,
  EmptyState,
  InlineError,
  CloseIcon,
  DeleteIcon,
  GroupedReferenceDetails,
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
  refDetails?: ResourceRef[];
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
  sourceCounts: Readonly<Record<ResourceSource, number>>;
  onSourceChange: (next: ResourceSource) => void;
  loading: boolean;
  error: boolean;
  groups: ReadonlyArray<{ key: string; label: string; rows: readonly ResourceRowModel[] }>;
  updatingAll: boolean;
  updatingIds: ReadonlySet<string>;
  onUpdateAll: () => void;
  /** 重置内置资源（原地二次确认）。 */
  onResetBuiltin: () => void;
  onCancelResetBuiltin: () => void;
  resetConfirming: boolean;
  onUpdateOne: (id: string) => void;
  onCancel: (id: string) => void;
  onDelete: (id: string) => void;
  errorOf: (key: string) => string | undefined;
  /** 处于「再点一次即删」待定态的资源 id。 */
  deleteConfirmingId: string | null;

  /** 从内置目录挑一份资源加进来（开表单宿主的 `res-catalog` 那一层）。 */
  onCatalog: () => void;
  /** 按 URL 下载一份外部资源（开表单宿主的 `res-url` 那一层）。 */
  onUrlDownload: () => void;
  autoUpdatePolicy: string;
  autoUpdateStatus: RuleResourceAutoStatus | null;
  onAutoUpdateSettings: () => void;
  dockPageActions?: boolean;
}


function ResourceReferenceDetails({ row, status, t }: { row: ResourceRowModel; status: string; t: ResourcesSegmentProps['t'] }): ReactElement {
  const { t: translate } = useTranslation();
  const refs: readonly ResourceRef[] = row.references > 0 ? row.refDetails ?? []
    : [{ kind: 'system', label: t('resources.refSystemBaseline') }];
  return <GroupedReferenceDetails summary={status} entries={refs.map(ref => ({
    kind: ref.kind,
    label: ref.kind === 'app' ? appPresetLabel(translate, ref.label, ref.label, ref.isCustom === true) : ref.label,
  }))} titleOf={kind => t(kind === 'dns' ? 'mobileRules.seg.dns' : `resources.refKind.${kind}`)} />;
}

function ResourceReference({ row, t }: { row: ResourceRowModel; t: ResourcesSegmentProps['t'] }): ReactElement {
  const [open, setOpen] = useState(false);
  const status = row.references > 0
    ? t('resources.refCountAria', { count: row.references })
    : t(row.builtin ? 'resources.smartRouting' : 'resources.unreferenced');
  if (!row.builtin && row.references <= 0) return (
    <span className="rc-ref-none" role="img" aria-label={status}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} aria-hidden><path d="M6 12h12" /></svg>
    </span>
  );
  return <>
    <button type="button" className="rc-reference-info" aria-label={status} aria-haspopup="dialog"
      aria-expanded={open} onClick={() => setOpen(true)}>
      {row.references > 0 ? <><ReferenceLinkIcon aria-hidden /><bdi>{row.references}</bdi></>
        : <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden>
          <circle cx="12" cy="12" r="9" /><path d="M3 12h18M12 3c3 3 3 15 0 18" />
        </svg>}
    </button>
    {open && <ActionSheet title={row.name} actions={[]} onClose={() => setOpen(false)} closeLabel={t('common.close')}
      body={<ResourceReferenceDetails row={row} status={status} t={t} />}
    />}
  </>;
}

/** Mobile presentation: MobileRulesScreen still owns every
 * resource read, mutation, confirmation, staged edit and error decision. */
export function ResourcesSegment({
  t,
  source,
  sourceCounts,
  onSourceChange,
  loading,
  error,
  groups,
  updatingAll,
  updatingIds,
  onUpdateAll,
  onResetBuiltin,
  onCancelResetBuiltin,
  resetConfirming,
  onUpdateOne,
  onCancel,
  onDelete,
  errorOf,
  deleteConfirmingId,
  onCatalog,
  onUrlDownload,
  autoUpdatePolicy,
  autoUpdateStatus,
  onAutoUpdateSettings,
  dockPageActions = false,
}: ResourcesSegmentProps): ReactElement {
  const rowCount = groups.reduce((count, group) => count + group.rows.length, 0);
  const updateLabel = t('resources.updateAll');
  const updateStateLabel = t(autoUpdateStatus === null ? 'common.loading'
    : autoUpdateStatus === 'active' ? 'resources.autoUpdateOnLabel' : 'resources.autoUpdateOffLabel');
  const resetLabel = resetConfirming ? t('resources.resetBuiltinConfirm') : t('resources.resetBuiltin');
  const sources = [
    { id: 'all' as const, label: t('resources.src.all') },
    { id: 'builtin' as const, label: t('resources.src.builtin') },
    { id: 'external' as const, label: t('resources.src.external') },
  ];

  const resourceEntries = (floating: boolean) => (
    <FloatingActionDismiss.Consumer>{dismiss => {
      const open = (action: () => void) => {
        const launcher = floating ? dismiss?.() : undefined;
        if (launcher) reserveSheetFocusReturn(launcher);
        action();
      };
      return <>
        <button type="button" className="rc-action" data-ios-page-action="catalog"
          aria-label={t('resources.catalog')} aria-haspopup="dialog" onClick={() => open(onCatalog)}>
          {floating && <ResourceDockIcon kind="catalog" />}
          <span>{t('resources.catalog')}</span>
        </button>
        <button type="button" className="rc-action" data-ios-page-action="url"
          aria-label={t('resources.urlDownload')} aria-haspopup="dialog" onClick={() => open(onUrlDownload)}>
          {floating && <ResourceDockIcon kind="download" />}
          <span>{t(floating ? 'resources.download' : 'resources.urlDownload')}</span>
        </button>
      </>;
    }}</FloatingActionDismiss.Consumer>
  );
  const maintenanceActions = (floating: boolean) => (
    <>
      <button type="button" className={floating ? 'rc-action' : 'rc-action rc-icon'} aria-label={updateLabel}
        data-collapse-floating-actions={floating ? '' : undefined}
        disabled={updatingAll || loading || error || rowCount === 0} onClick={onUpdateAll}>
        {floating ? <ResourceDockIcon kind="update" /> : <RefreshIcon />}
        {floating && <span>{t('resources.update')}</span>}
      </button>
      <button type="button" className={`rc-action${floating ? '' : ' rc-icon'} rc-reset${resetConfirming ? ' confirming' : ''}`}
        aria-label={resetLabel} onClick={onResetBuiltin}>
        {floating ? <ResourceDockIcon kind="reset" /> : <ResetIcon />}
        {resetConfirming ? <span>{resetLabel}</span> : floating && <span>{t('resources.resetShort')}</span>}
      </button>
    </>
  );
  const updateSettingsAction = (floating: boolean) => (
    <button type="button" className={floating ? 'rc-action rc-update-settings' : 'rc-action rc-icon'}
      aria-label={t('resources.autoUpdateSettings')} onClick={onAutoUpdateSettings}>
      {floating ? <ResourceDockIcon kind="settings" /> : <NavSettingsIcon aria-hidden />}
      {floating && <span>{t('resources.updateSettingsShort')}</span>}
    </button>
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
                {!loading && !error && <span className="rc-source-count">{sourceCounts[option.id]}</span>}
              </button>
            ))}
          </div>
          <div className="rc-toolbar-update">
            <span className="rc-update-state" data-active={autoUpdateStatus === 'active' || undefined}>
              {updateStateLabel}
            </span>
            {autoUpdateStatus !== null && <MobileInfo title={updateStateLabel} details={autoUpdatePolicy} />}
          </div>
          {!dockPageActions && <div className="rc-toolbar-quick">
            {updateSettingsAction(false)}
            <div className="rc-inline-maintenance">{maintenanceActions(false)}</div>
          </div>}
        </div>
        {dockPageActions ? (
          <FloatingActions showCollapseIcon onCollapse={resetConfirming ? onCancelResetBuiltin : undefined}>
            <div className="floating-action-grid floating-action-tiles rc-floating-actions">
              {resourceEntries(true)}{maintenanceActions(true)}{updateSettingsAction(true)}
            </div>
          </FloatingActions>
        ) : <IosPageActions page="resources" fallback={<div className="rc-toolbar-actions" data-ios-page-actions="" data-ios-page-id="resources">{resourceEntries(false)}</div>}>
          <div className="floating-action-grid floating-action-tiles rc-floating-actions">
            {resourceEntries(true)}{maintenanceActions(true)}
          </div>
        </IosPageActions>}
        <div className="rc-toolbar-foot">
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
              <h3 className="rc-group-title">{group.label}</h3>
              <div className="rc-list m-item-grid">
                {group.rows.map((row) => {
                  const downloading = row.progress !== undefined;
                  const confirming = deleteConfirmingId === row.id;

                  const actions: SheetAction[] = downloading
                    ? [{ id: 'cancel', label: t('resources.cancel'), icon: <CloseIcon />, onSelect: () => onCancel(row.id) }]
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
                          icon: <DeleteIcon />,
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
                          <div className="rc-title-markers">
                            <span className="rc-origin">
                              {row.builtin ? t('resources.src.builtin') : t('resources.src.external')}
                            </span>
                            <ResourceReference row={row} t={t} />
                          </div>
                        </div>
                        <div className="rc-meta" data-res-meta={row.id}>
                          <span>{t('resources.col.size')} {fmtBytes(row.size)}</span>
                          {!downloading && !row.failed && !row.cancelled && (
                            <span>{t('resources.col.updated')} {relativeTimeTextIso(row.updatedAt, t) || '—'}</span>
                          )}
                        </div>
                        {(row.failed || row.cancelled) && (
                          <div className="rc-status" aria-live="polite">
                            {row.failed && <span className="rc-status-item warn">{t('resources.updateFailed')}</span>}
                            {row.cancelled && <span className="rc-status-item">{t('resources.cancelled')}</span>}
                          </div>
                        )}
                        <InlineError text={errorOf(`res:${row.id}`)} />
                        {confirming && !downloading && !row.builtin && (
                          <div className="rc-inline-confirm" role="status">{actions.find(({ id }) => id === 'delete')?.label}</div>
                        )}
                        {downloading && <ProgressBar ratio={row.progress ?? 0} label={t('resources.update')} />}
                      </div>
                      <div className="rc-row-actions">
                        {actions.map((action) => (
                          <button key={action.id} type="button"
                            className={`mr-btn outline icon${action.danger ? ' danger' : ''}${action.confirming ? ' confirming' : ''}`}
                            data-res-inline={action.id}
                            aria-label={`${row.name} · ${action.label}`}
                            disabled={action.disabled} onClick={action.onSelect}>
                            {action.icon}<span className="rc-inline-label">{action.label}</span>
                          </button>
                        ))}
                      </div>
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
