import { useState, type ReactElement } from 'react';
import type { ProfileMatch } from '@/domain/network-profile';
import { MatchDot } from '@/components/screens/rules/MatchDot';
import { EmptyState, Flow, InlineError, SwitchRow } from './Primitives';

export interface NetworkProfileRowModel {
  id: string;
  name: string;
  enabled: boolean;
  summary: { count: number; sample: string };
  refs: string;
  unavailable?: string;
  match?: { state: ProfileMatch; text: string };
}

export function NetworkProfilesPage({
  t,
  loadState,
  rows,
  onRetry,
  onToggle,
  onEdit,
  onDelete,
  errorOf,
  requestWifiPermission,
}: {
  t: (key: string, vars?: Record<string, unknown>) => string;
  /** 配置读取态（桌面 `ConfigShell` 那一格）：加载中 / 读失败（带重试）/ 就绪。 */
  loadState: 'loading' | 'error' | 'ready';
  rows: readonly NetworkProfileRowModel[];
  onRetry: () => void;
  onToggle: (id: string, next: boolean) => void;
  onEdit: (id: string) => void;
  onDelete: (id: string) => void;
  errorOf: (key: string) => string | undefined;
  requestWifiPermission?: () => Promise<boolean>;
}): ReactElement {
  if (loadState === 'loading') return <EmptyState text={t('common.loading')} />;
  if (loadState === 'error') {
    return (
      <div>
        <EmptyState text={t('common.configLoadFail')} />
        <button type="button" className="mr-btn" onClick={onRetry}>
          {t('common.retry')}
        </button>
      </div>
    );
  }
  return (
    <>
      {requestWifiPermission && (
        <WifiPermission t={t} requestPermission={requestWifiPermission} error={errorOf('networkProfileWifiPermission')} />
      )}
      {rows.length === 0 ? (
        <EmptyState text={t('rules.networkProfile.empty')} />
      ) : (
        <Flow>
          {rows.map((row) => (
            <div key={row.id} className="mr-row">
              <div className="mr-row-main">
                <div className="mr-row-title">{row.name}</div>
                {row.summary.count > 0 && (
                  <div className="mr-row-sub">
                    {t('rules.networkProfile.ssids')} ×{row.summary.count}{' ('}
                    <bdi style={{ whiteSpace: 'pre-wrap' }}>{row.summary.sample}</bdi>{')'}
                  </div>
                )}
                <div className="mr-row-pills">
                  {!row.enabled && (
                    <span className="mr-pill warn">{t('rules.networkProfile.disabledBadge')}</span>
                  )}
                  <span className="mr-pill">{row.refs}</span>
                </div>
                {row.unavailable && <div className="mr-note warn">{row.unavailable}</div>}
                {row.match !== undefined && (
                  <div className="mr-note mr-np-match">
                    <MatchDot match={row.match.state} label={row.match.text} />
                    {row.match.text}
                  </div>
                )}
                <SwitchRow
                  id={`mr-np-${row.id}`}
                  title={t('rules.networkProfile.enabled')}
                  checked={row.enabled}
                  onChange={() => onToggle(row.id, !row.enabled)}
                />
                <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
                  <button type="button" className="mr-btn" onClick={() => onEdit(row.id)}>
                    {t('common.edit')}
                  </button>
                  {/* 删除走表单宿主上叠一层确认（`forms/ConfirmPanel`），正文说清「N 条规则将停止生效」——
                      桌面把这句放在原地二次点击的武装态里，触屏上那一行在拇指底下被手指自己挡住。 */}
                  <button type="button" className="mr-btn danger" onClick={() => onDelete(row.id)}>
                    {t('common.delete')}
                  </button>
                </div>
                <InlineError text={errorOf(`np:${row.id}`)} />
              </div>
            </div>
          ))}
        </Flow>
      )}
    </>
  );
}

function WifiPermission({ t, requestPermission, error }: {
  t: (key: string) => string;
  requestPermission: () => Promise<boolean>;
  error?: string;
}): ReactElement | null {
  const [permission, setPermission] = useState<'idle' | 'requesting' | 'granted'>('idle');
  const request = async () => {
    setPermission('requesting');
    setPermission(await requestPermission() ? 'granted' : 'idle');
  };
  if (permission === 'granted') return null;
  return (
    <div className="mr-row">
      <div className="mr-row-main">
        <div className="mr-note">{t('rules.networkProfile.wifiPermissionHint')}</div>
        <button type="button" className="mr-btn" disabled={permission === 'requesting'} onClick={() => void request()}>
          {t('rules.networkProfile.wifiPermission')}
        </button>
        <InlineError text={error} />
      </div>
    </div>
  );
}
