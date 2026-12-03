import { useEffect, useId, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { isValidSsid } from '@/domain/network-profile';
import { api } from '@/ipc';
import type { MacWifiPermissionState, WifiReadIssue } from '@/ipc/api/network-profiles';

const wifiReadIssueText = {
  readFailed: 'rules.networkProfile.wifiReadFailed',
  serviceUnavailable: 'rules.networkProfile.wifiServiceUnavailable',
  accessDenied: 'rules.networkProfile.wifiAccessDenied',
} as const satisfies Record<WifiReadIssue, string>;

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
  const [choices, setChoices] = useState<Awaited<ReturnType<typeof api.networkProfile.wifiChoices>> | 'loading' | 'failed' | null>(null);
  const [open, setOpen] = useState(false);
  const [retry, setRetry] = useState(0);
  const buttonClass = mobile ? 'm-settings-btn' : 'btn ghost sm';
  const available = typeof choices === 'object' ? choices : null;
  const connected = new Set(available?.connected);
  const saved = new Set(available?.saved.filter(ssid => !connected.has(ssid)));
  const groups = [
    { label: t('rules.networkProfile.wifiConnected'), names: [...connected].filter(isValidSsid), issue: available?.connectedIssue },
    { label: t('rules.networkProfile.wifiSaved'), names: [...saved].filter(isValidSsid), issue: available?.savedIssue },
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
    api.networkProfile.wifiChoices().then(result => {
      if (active) setChoices(result);
    }).catch(() => {
      if (active) setChoices('failed');
    });
    return () => { active = false; };
  }, [open, retry, macPermission]);

  const toggle = () => {
    if (choices === 'loading') return;
    if (choices === 'failed') {
      setRetry(current => current + 1);
    } else if (open) {
      setOpen(false);
      setChoices(null);
    } else {
      setOpen(true);
    }
  };

  return (
    <div>
      <button type="button" className={buttonClass} disabled={disabled} aria-disabled={choices === 'loading' || undefined}
        aria-expanded={open} aria-controls={listId} onClick={toggle}>
        {t(choices === 'failed' ? 'common.retry' : 'rules.networkProfile.wifiChoose')}
      </button>
      <div id={listId} hidden={!open}>
        {status && <p role="status">{status}</p>}
        {hasReadIssue && (
          <>
            <div role="status">
              {groups.map(({ label, issue }) => issue && (
                <p key={label}>{label} — <span>{t(wifiReadIssueText[issue])}</span></p>
              ))}
              <p>{t('rules.networkProfile.wifiManualEntry')}</p>
            </div>
            <button type="button" className={buttonClass} disabled={disabled} onClick={() => setRetry(current => current + 1)}>
              {t('common.retry')}
            </button>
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
