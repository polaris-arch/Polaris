import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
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

type WifiChoices = Awaited<ReturnType<typeof api.networkProfile.wifiChoices>> & {
  canRequestPermission?: boolean;
  isCurrent: () => boolean;
};

export type MacWifiPermissionRead = { status: MacWifiPermissionState; isCurrent: () => boolean };

export function useWifiForegroundRefresh(refresh: () => void, enabled = true, settingsReturn?: { current: boolean }) {
  useEffect(() => {
    if (!enabled) return;
    let away = document.hidden;
    const leave = () => { away = true; };
    const resume = () => {
      if (document.hidden || (!away && !settingsReturn?.current)) return;
      away = false;
      if (settingsReturn) settingsReturn.current = false;
      refresh();
    };
    const visibility = () => { if (document.hidden) leave(); else resume(); };
    window.addEventListener('blur', leave);
    window.addEventListener('focus', resume);
    document.addEventListener('visibilitychange', visibility);
    return () => {
      window.removeEventListener('blur', leave);
      window.removeEventListener('focus', resume);
      document.removeEventListener('visibilitychange', visibility);
    };
  }, [enabled, refresh, settingsReturn]);
}

export function NetworkProfileWifiChoices({ ssids, onSelect, disabled, mobile = false, mac = false, macPermission, renderSavedChoices }: {
  ssids: readonly string[];
  onSelect: (ssid: string) => void;
  disabled: boolean;
  mobile?: boolean;
  mac?: boolean;
  macPermission?: MacWifiPermissionRead;
  renderSavedChoices?: (names: readonly string[], label: string, select: (ssid: string) => void) => ReactNode;
}) {
  const { t } = useTranslation();
  const platform = mobile && typeof document !== 'undefined' ? document.documentElement.dataset.mobileOs : undefined;
  const android = platform === 'android';
  const [choices, setChoices] = useState<WifiChoices | 'loading' | 'failed'>('loading');
  const [revision, setRevision] = useState(0);
  const requested = useRef(0);
  const refresh = useCallback(() => setRevision(++requested.current), []);
  const [permissionRequest, setPermissionRequest] = useState<'pending' | 'denied' | 'failed' | null>(null);
  const [settingsFailed, setSettingsFailed] = useState(false);
  const recheckOnReturn = useRef(false);
  const field = useRef<HTMLDivElement>(null);
  const lastFocused = useRef<Element | null>(null);
  const focusBeforePublish = useRef<Element | null>(null);
  const restoreFieldFocus = useCallback(() => {
    if (document.activeElement === document.body) field.current?.focus({ preventScroll: true });
  }, []);
  const buttonClass = mobile ? 'm-settings-btn' : 'btn ghost sm';
  const hintClass = mobile ? 'm-form-hint' : undefined;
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
  const macAuthorized = macPermission?.status === 'authorized';
  const macChecked = !mac || macPermission?.status !== undefined;

  useEffect(() => {
    if (!macChecked) return;
    let active = true;
    const current = () => active && revision === requested.current && (macPermission?.isCurrent() ?? true);
    if (!current()) return;
    setChoices(previous => typeof previous === 'object' ? previous : 'loading');
    const publish = (next: WifiChoices | 'failed') => {
      const previous = lastFocused.current;
      focusBeforePublish.current = previous === document.activeElement ? previous : null;
      setChoices(next);
    };
    api.networkProfile.wifiChoices().then(async result => {
      if (!current()) return;
      if (android && result.connectedIssue === 'accessDenied') {
        const permission = await api.networkProfile.requestWifiPermission(true).catch(() => null);
        if (current()) publish({ ...result, canRequestPermission: permission?.granted === false, isCurrent: current });
      } else {
        publish({ ...result, isCurrent: current });
      }
    }).catch(() => {
      if (current()) publish('failed');
    });
    return () => { active = false; };
  }, [revision, macChecked, macPermission, android]);

  useLayoutEffect(() => {
    const previous = focusBeforePublish.current;
    focusBeforePublish.current = null;
    if (previous && !previous.isConnected) restoreFieldFocus();
  }, [choices, restoreFieldFocus]);

  useWifiForegroundRefresh(refresh, !mac, android ? recheckOnReturn : undefined);

  const requestPermission = async () => {
    setPermissionRequest('pending');
    try {
      const { granted } = await api.networkProfile.requestWifiPermission();
      setPermissionRequest(granted ? null : 'denied');
      if (granted) refresh();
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
    if (!available?.isCurrent()) return;
    onSelect(ssid);
    // The last selection removes its trigger. Retain a focus target in the Wi-Fi field.
    if (saved.length === 1) requestAnimationFrame(restoreFieldFocus);
  };

  return (
    <div ref={field} role="group" aria-label={t('rules.networkProfile.ssids')} tabIndex={-1}
      onFocusCapture={(event) => { lastFocused.current = event.target; }}
      style={{ display: 'grid', justifyItems: 'start', gap: 'var(--sp-1)', minInlineSize: 0 }}>
      {choices === 'loading' && macChecked && <p role="status" className={hintClass}>{t('common.loading')}</p>}
      {available && !hasReadIssue && connected.length === 0 && knownSaved.length === 0 && (!mac || macAuthorized) &&
        <p role="status" className={hintClass}>{t('rules.networkProfile.wifiNoChoices')}</p>}
      {connected.length > 0 && (
        <div role="group" aria-label={connectedLabel}
          style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 'var(--sp-1) var(--sp-2)', maxInlineSize: '100%' }}>
          <span className={mobile ? 'm-form-hint' : 'card-sub'} style={{ overflowWrap: 'anywhere' }}>{connectedLabel}</span>
          {connected.map(ssid => {
            const added = ssids.includes(ssid);
            return (
              <button type="button" className={buttonClass} key={ssid} disabled={disabled}
                aria-disabled={added || !available?.isCurrent() || undefined}
                onClick={() => { if (!added && available?.isCurrent()) onSelect(ssid); }}
                style={{ maxWidth: '100%', whiteSpace: 'normal', textAlign: 'start', opacity: added ? 0.6 : undefined }}>
                <bdi style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{`“${ssid}”`}</bdi>
                {added && <span> {t('rules.networkProfile.wifiAlreadyAdded')}</span>}
              </button>
            );
          })}
        </div>
      )}
      {saved.length > 0 && (renderSavedChoices ? renderSavedChoices(saved, savedLabel, selectSaved) : (
        <MobileSelect value="" aria-label={savedLabel} placeholder={savedLabel} className="m-settings-btn np-saved-wifi"
          disabled={disabled} onChange={event => selectSaved(event.currentTarget.value)}>
          {saved.map(ssid => <option key={ssid} value={ssid} dir="auto"
            style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', minInlineSize: 0 }}>{`“${ssid}”`}</option>)}
        </MobileSelect>
      ))}
      {hasReadIssue && (
        <>
          <div role="status">
            {choices === 'failed' && <p className={hintClass}>{t('rules.networkProfile.wifiReadFailed')}</p>}
            {connectedIssue && <p className={hintClass}>{connectedLabel} — <span>{t(connectedIssue)}</span></p>}
            {savedIssue && <p className={hintClass}>{savedLabel} — <span>{t(wifiReadIssueText[savedIssue])}</span></p>}
            <p className={hintClass}>{t('rules.networkProfile.wifiManualEntry')}</p>
          </div>
          {permissionRequest === 'failed' && <p role="alert" className={mobile ? 'm-form-err' : undefined}>{t('rules.networkProfile.wifiPermissionFailed')}</p>}
          {settingsFailed && <p role="alert" className={mobile ? 'm-form-err' : undefined}>{t('rules.networkProfile.wifiSettingsOpenFailed')}</p>}
          {canRequestPermission ? (
            <button type="button" className={buttonClass} disabled={disabled || busy} onClick={() => void requestPermission()}>
              {t('rules.networkProfile.wifiPermission')}
            </button>
          ) : (
            <button type="button" className={buttonClass} disabled={disabled} onClick={refresh}>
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
