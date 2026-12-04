import { useRef, useState, type ReactElement } from 'react';
import type { ProfileMatch } from '@/domain/network-profile';
import { MatchDot } from '@/components/screens/rules/MatchDot';
import { useWifiForegroundRefresh } from '@/shared/NetworkProfileWifiChoices';
import { EmptyState, Flow, InlineError, NoticeBanner, Switch } from './Primitives';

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
  openWifiSettings,
  recheckWifiPermission,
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
  /** 授权结果：`true` 已允许、`false` 被拒、`null` 请求本身失败（错误经 `errorOf` 落在权限块上）。 */
  requestWifiPermission?: () => Promise<boolean | null>;
  /** 打开系统设置；`false` = 没打开（错误已落在权限块上）。 */
  openWifiSettings: () => Promise<boolean>;
  recheckWifiPermission: () => void;
}): ReactElement {
  if (loadState === 'loading') return <EmptyState text={t('common.loading')} />;
  if (loadState === 'error') {
    return <NoticeBanner tone="warn" text={t('common.configLoadFail')} action={{ label: t('common.retry'), onClick: onRetry }} />;
  }
  return (
    <>
      {requestWifiPermission && (
        <WifiPermission
          t={t}
          requestPermission={requestWifiPermission}
          openSettings={openWifiSettings}
          recheck={recheckWifiPermission}
          error={errorOf('networkProfileWifiPermission')}
        />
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
                  <div className="mr-row-sub" style={{ whiteSpace: 'pre-wrap' }}>
                    {t('rules.networkProfile.ssidSummary', { count: row.summary.count, names: `\u2068${row.summary.sample}\u2069` })}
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
                <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
                  <button type="button" className="mr-btn" aria-label={`${t('common.edit')} ${row.name}`} onClick={() => onEdit(row.id)}>
                    {t('common.edit')}
                  </button>
                  {/* 删除走表单宿主上叠一层确认（`forms/ConfirmPanel`），正文说清「N 条规则将停止生效」——
                      桌面把这句放在原地二次点击的武装态里，触屏上那一行在拇指底下被手指自己挡住。 */}
                  <button type="button" className="mr-btn danger" aria-label={`${t('common.delete')} ${row.name}`} onClick={() => onDelete(row.id)}>
                    {t('common.delete')}
                  </button>
                </div>
                <InlineError text={errorOf(`np:${row.id}`)} />
              </div>
              <div className="mr-row-acts">
                <Switch
                  id={`mr-np-${row.id}`}
                  checked={row.enabled}
                  onChange={() => onToggle(row.id, !row.enabled)}
                  label={`${t('rules.networkProfile.enabled')} ${row.name}`}
                />
              </div>
            </div>
          ))}
        </Flow>
      )}
    </>
  );
}

/** 被拒后同表单 `NetworkProfileWifiChoices`：给「打开 Android 设置」，回到前台时重读授权。 */
function WifiPermission({ t, requestPermission, openSettings, recheck, error }: {
  t: (key: string) => string;
  requestPermission: () => Promise<boolean | null>;
  openSettings: () => Promise<boolean>;
  recheck: () => void;
  error?: string;
}): ReactElement | null {
  const [permission, setPermission] = useState<'idle' | 'requesting' | 'granted' | 'denied'>('idle');
  const settingsReturn = useRef(false);
  useWifiForegroundRefresh(recheck, permission === 'denied', settingsReturn);
  const request = async () => {
    setPermission('requesting');
    const granted = await requestPermission();
    setPermission(granted ? 'granted' : granted === false ? 'denied' : 'idle');
  };
  if (permission === 'granted') return null;
  return (
    <div className="mr-row">
      <div className="mr-row-main">
        <div className={permission === 'denied' ? 'mr-note warn' : 'mr-note'}>
          {t(permission === 'denied' ? 'rules.networkProfile.wifiPermissionDenied' : 'rules.networkProfile.wifiPermissionHint')}
        </div>
        <button type="button" className="mr-btn" disabled={permission === 'requesting'} onClick={() => void request()}>
          {t('rules.networkProfile.wifiPermission')}
        </button>
        {permission === 'denied' && (
          <button type="button" className="mr-btn" onClick={() => {
            settingsReturn.current = true;
            void openSettings().then((opened) => { if (!opened) settingsReturn.current = false; });
          }}>
            {t('rules.networkProfile.wifiOpenAndroidSettings')}
          </button>
        )}
        <InlineError text={error} />
      </div>
    </div>
  );
}
