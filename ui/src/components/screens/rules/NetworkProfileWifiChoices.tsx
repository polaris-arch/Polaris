import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Csel } from '@/components/dialogs/Csel';
import { isValidSsid } from '@/domain/network-profile';
import { api } from '@/ipc';
import type { MacWifiPermissionState, WifiReadIssue } from '@/ipc/api/network-profiles';
import { MobileSelect } from '@/mobile/MobileSelect';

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
  const platform = mobile && typeof document !== 'undefined' ? document.documentElement.dataset.mobileOs : undefined;
  const android = platform === 'android';
  const [choices, setChoices] = useState<WifiChoices | 'loading' | 'failed'>('loading');
  const [retry, setRetry] = useState(0);
  const [permissionRequest, setPermissionRequest] = useState<'pending' | 'denied' | 'failed' | null>(null);
  const [settingsFailed, setSettingsFailed] = useState(false);
  const recheckOnReturn = useRef(false);
  const field = useRef<HTMLDivElement>(null);
  const buttonClass = mobile ? 'm-settings-btn' : 'btn ghost sm';
  const available = typeof choices === 'object' ? choices : null;
  const canRequestPermission = available?.canRequestPermission === true;
  const canOpenSettings = android && (available?.connectedIssue === 'locationDisabled' ||
    (canRequestPermission && permissionRequest === 'denied'));
  const busy = choices === 'loading' || permissionRequest === 'pending';
  const permissionHint = permissionRequest === 'denied'
    ? 'rules.networkProfile.wifiPermissionDenied' : 'rules.networkProfile.wifiPermissionHint';
  const connected = [...new Set(available?.connected)].filter(isValidSsid);
  const knownSaved = platform === 'ios' ? [] : [...new Set(available?.saved)].filter(isValidSsid);
  const saved = knownSaved.filter(ssid => !connected.includes(ssid) && !ssids.includes(ssid));
  const connectedLabel = t('rules.networkProfile.wifiConnected');
  const savedLabel = t('rules.networkProfile.wifiSaved');
  const connectedIssue = available?.connectedIssue && (canRequestPermission
    ? permissionHint : wifiReadIssueText[available.connectedIssue]);
  const savedIssue = platform !== 'ios' && available?.savedIssue;
  const hasReadIssue = choices === 'failed' || connectedIssue || savedIssue;
  const macAuthorized = macPermission === 'authorized';
  const macChecked = !mac || macPermission !== undefined;

  useEffect(() => {
    if (mac && macPermission === undefined) return;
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
  }, [retry, mac, macPermission, android]);

  useEffect(() => {
    if (!android) return;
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
  }, [android]);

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

  const selectSaved = (ssid: string) => {
    onSelect(ssid);
    // The last selection removes its trigger. Retain a focus target in the Wi-Fi field.
    if (saved.length === 1) requestAnimationFrame(() => {
      if (document.activeElement === document.body) field.current?.focus({ preventScroll: true });
    });
  };

  return (
    <div ref={field} role="group" aria-label={t('rules.networkProfile.ssids')} tabIndex={-1}
      style={{ display: 'grid', justifyItems: 'start', gap: 'var(--sp-1)', minInlineSize: 0 }}>
      {choices === 'loading' && macChecked && <p role="status">{t('common.loading')}</p>}
      {available && !hasReadIssue && connected.length === 0 && knownSaved.length === 0 && (!mac || macAuthorized) &&
        <p role="status">{t('rules.networkProfile.wifiNoChoices')}</p>}
      {connected.length > 0 && (
        <div role="group" aria-label={connectedLabel}
          style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 'var(--sp-1) var(--sp-2)', maxInlineSize: '100%' }}>
          <span className={mobile ? 'm-form-hint' : 'card-sub'} style={{ overflowWrap: 'anywhere' }}>{connectedLabel}</span>
          {connected.map(ssid => {
            const added = ssids.includes(ssid);
            return (
              <button type="button" className={buttonClass} key={ssid} disabled={disabled}
                aria-disabled={added || undefined} onClick={() => { if (!added) onSelect(ssid); }}
                style={{ maxWidth: '100%', whiteSpace: 'normal', textAlign: 'start', opacity: added ? 0.6 : undefined }}>
                <bdi style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{`“${ssid}”`}</bdi>
                {added && <span> {t('rules.networkProfile.wifiAlreadyAdded')}</span>}
              </button>
            );
          })}
        </div>
      )}
      {saved.length > 0 && (mobile ? (
        <MobileSelect value="" aria-label={savedLabel} placeholder={savedLabel} className="m-settings-btn np-saved-wifi"
          disabled={disabled} onChange={event => selectSaved(event.currentTarget.value)}>
          {saved.map(ssid => <option key={ssid} value={ssid} dir="auto"
            style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', minInlineSize: 0 }}>{`“${ssid}”`}</option>)}
        </MobileSelect>
      ) : (
        <Csel value="" onChange={selectSaved} disabled={disabled} ariaLabel={savedLabel} placeholder={savedLabel}
          className="np-saved-wifi" options={saved.map(ssid => ({ value: ssid, label: `“${ssid}”` }))} />
      ))}
      {hasReadIssue && (
        <>
          <div role="status">
            {choices === 'failed' && <p>{t('rules.networkProfile.wifiReadFailed')}</p>}
            {connectedIssue && <p>{connectedLabel} — <span>{t(connectedIssue)}</span></p>}
            {savedIssue && <p>{savedLabel} — <span>{t(wifiReadIssueText[savedIssue])}</span></p>}
            <p>{t('rules.networkProfile.wifiManualEntry')}</p>
          </div>
          {permissionRequest === 'failed' && <p role="alert">{t('rules.networkProfile.wifiPermissionFailed')}</p>}
          {settingsFailed && <p role="alert">{t('rules.networkProfile.wifiSettingsOpenFailed')}</p>}
          {canRequestPermission ? (
            <button type="button" className={buttonClass} disabled={disabled || busy} onClick={() => void requestPermission()}>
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
    </div>
  );
}
