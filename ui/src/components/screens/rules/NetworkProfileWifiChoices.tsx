import { useEffect, useId, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { isValidSsid } from '@/domain/network-profile';
import { api } from '@/ipc';
import type { MacWifiPermissionState, WifiReadIssue } from '@/ipc/api/network-profiles';

const wifiReadIssueText = {
  readFailed: 'rules.networkProfile.wifiReadFailed',
  serviceUnavailable: 'rules.networkProfile.wifiServiceUnavailable',
  accessDenied: 'rules.networkProfile.wifiAccessDenied',
  locationDisabled: 'rules.networkProfile.wifiLocationDisabled',
} as const satisfies Record<WifiReadIssue, string>;

type WifiChoices = Awaited<ReturnType<typeof api.networkProfile.wifiChoices>> & { canRequestPermission?: boolean };

export function NetworkProfileWifiChoices({ ssids, onSelect, disabled, mobile = false, mac = false, macPermission }: {
  ssids: readonly string[];
  onSelect: (ssid: string) => void;
  disabled: boolean;
  mobile?: boolean;
  mac?: boolean;
  macPermission?: MacWifiPermissionState;
}) {
  const { t } = useTranslation();
  const listId = useId();
  const android = mobile && typeof document !== 'undefined' && document.documentElement.dataset.mobileOs === 'android';
  const [choices, setChoices] = useState<WifiChoices | 'loading' | 'failed' | null>(null);
  const [open, setOpen] = useState(false);
  const [retry, setRetry] = useState(0);
  const [permissionRequest, setPermissionRequest] = useState<'pending' | 'denied' | 'failed' | null>(null);
  const [settingsFailed, setSettingsFailed] = useState(false);
  const recheckOnReturn = useRef(false);
  const buttonClass = mobile ? 'm-settings-btn' : 'btn ghost sm';
  const available = typeof choices === 'object' ? choices : null;
  const canRequestPermission = available?.canRequestPermission === true;
  const canOpenSettings = android && (available?.connectedIssue === 'locationDisabled' ||
    (canRequestPermission && permissionRequest === 'denied'));
  const busy = choices === 'loading' || permissionRequest === 'pending';
  const permissionHint = permissionRequest === 'denied'
    ? 'rules.networkProfile.wifiPermissionDenied' : 'rules.networkProfile.wifiPermissionHint';
  const connected = new Set(available?.connected);
  const saved = new Set(available?.saved.filter(ssid => !connected.has(ssid)));
  const groups = [
    {
      label: t('rules.networkProfile.wifiConnected'),
      names: [...connected].filter(isValidSsid),
      issue: available?.connectedIssue && (canRequestPermission ? permissionHint : wifiReadIssueText[available.connectedIssue]),
    },
    {
      label: t('rules.networkProfile.wifiSaved'),
      names: [...saved].filter(isValidSsid),
      issue: available?.savedIssue && wifiReadIssueText[available.savedIssue],
    },
  ];
  const hasReadIssue = groups.some(group => group.issue !== undefined);
  const status = choices === 'loading' ? t('common.loading')
    : choices === 'failed' ? t('resCatalog.loadFailed')
    : available && !hasReadIssue && groups.every(group => group.names.length === 0) && (!mac || macPermission === 'authorized')
      ? t('rules.networkProfile.wifiNoChoices') : null;

  useEffect(() => {
    if (!open) return;
    let active = true;
    setChoices('loading');
    api.networkProfile.wifiChoices().then(async result => {
      if (!active) return;
      if (android && result.connectedIssue === 'accessDenied') {
        const permission = await api.networkProfile.requestWifiPermission(true).catch(() => null);
        if (active) setChoices({ ...result, canRequestPermission: permission?.granted === false });
      } else {
        setChoices(result);
      }
    }).catch(() => {
      if (active) setChoices('failed');
    });
    return () => { active = false; };
  }, [open, retry, macPermission, android]);

  useEffect(() => {
    if (!android || !open) return;
    const refreshOnReturn = () => {
      if (!recheckOnReturn.current || document.visibilityState !== 'visible') return;
      recheckOnReturn.current = false;
      setRetry(current => current + 1);
    };
    window.addEventListener('focus', refreshOnReturn);
    document.addEventListener('visibilitychange', refreshOnReturn);
    return () => {
      window.removeEventListener('focus', refreshOnReturn);
      document.removeEventListener('visibilitychange', refreshOnReturn);
    };
  }, [android, open]);

  const toggle = () => {
    if (busy) return;
    if (choices === 'failed') {
      setRetry(current => current + 1);
    } else if (open) {
      setOpen(false);
      setChoices(null);
      setPermissionRequest(null);
      setSettingsFailed(false);
      recheckOnReturn.current = false;
    } else {
      setOpen(true);
    }
  };

  const requestPermission = async () => {
    setPermissionRequest('pending');
    try {
      const { granted } = await api.networkProfile.requestWifiPermission();
      setPermissionRequest(granted ? null : 'denied');
      if (granted) setRetry(current => current + 1);
    } catch {
      setPermissionRequest('failed');
    }
  };

  const openSettings = async () => {
    if (recheckOnReturn.current) return;
    recheckOnReturn.current = true;
    setSettingsFailed(false);
    try {
      await api.networkProfile.openWifiLocationSettings();
    } catch {
      recheckOnReturn.current = false;
      setSettingsFailed(true);
    }
  };

  return (
    <div>
      <button type="button" className={buttonClass} disabled={disabled} aria-disabled={busy || undefined}
        aria-expanded={open} aria-controls={listId} onClick={toggle}>
        {t(choices === 'failed' ? 'common.retry' : 'rules.networkProfile.wifiChoose')}
      </button>
      <div id={listId} hidden={!open}>
        {status && <p role="status">{status}</p>}
        {hasReadIssue && (
          <>
            <div role="status">
              {groups.map(({ label, issue }) => issue && (
                <p key={label}>{label} — <span>{t(issue)}</span></p>
              ))}
              <p>{t('rules.networkProfile.wifiManualEntry')}</p>
            </div>
            {permissionRequest === 'failed' && <p role="alert">{t('rules.networkProfile.wifiPermissionFailed')}</p>}
            {settingsFailed && <p role="alert">{t('rules.networkProfile.wifiSettingsOpenFailed')}</p>}
            {canRequestPermission ? (
              <button type="button" className={buttonClass} disabled={disabled || busy}
                onClick={() => void requestPermission()}>
                {t('rules.networkProfile.wifiPermission')}
              </button>
            ) : (
              <button type="button" className={buttonClass} disabled={disabled} onClick={() => setRetry(current => current + 1)}>
                {t('common.retry')}
              </button>
            )}
            {canOpenSettings && <button type="button" className={buttonClass} disabled={disabled || busy}
              onClick={() => void openSettings()}>
              {t('rules.networkProfile.wifiOpenAndroidSettings')}
            </button>}
          </>
        )}
        {groups.filter(group => group.names.length > 0).map(({ label, names }) => (
          <div key={label} role="group" aria-label={label}>
            <div>{label}</div>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 'var(--sp-1)' }}>
              {names.map(ssid => {
                const added = ssids.includes(ssid);
                return (
                  <button type="button" className={buttonClass} key={ssid} disabled={disabled}
                    aria-disabled={added || undefined} style={{ maxWidth: '100%', opacity: added ? 0.6 : undefined }}
                    onClick={() => { if (!added) onSelect(ssid); }}>
                    <bdi style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{`“${ssid}”`}</bdi>
                    {added && <span style={{ whiteSpace: 'normal' }}> {t('rules.networkProfile.wifiAlreadyAdded')}</span>}
                  </button>
                );
              })}
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
