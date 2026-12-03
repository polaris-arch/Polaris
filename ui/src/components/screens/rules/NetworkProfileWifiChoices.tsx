import { useId, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { isValidSsid } from '@/domain/network-profile';
import { api } from '@/ipc';

export function NetworkProfileWifiChoices({ ssids, onSelect, disabled, mobile = false }: {
  ssids: readonly string[];
  onSelect: (ssid: string) => void;
  disabled: boolean;
  mobile?: boolean;
}) {
  const { t } = useTranslation();
  const listId = useId();
  const [choices, setChoices] = useState<Awaited<ReturnType<typeof api.networkProfile.wifiChoices>> | 'loading' | 'failed' | null>(null);
  const buttonClass = mobile ? 'm-settings-btn' : 'btn ghost sm';
  const available = typeof choices === 'object' ? choices : null;
  const connected = new Set(available?.connected);
  const saved = new Set(available?.saved.filter(ssid => !connected.has(ssid)));
  const groups = [
    { label: t('rules.networkProfile.wifiConnected'), names: [...connected].filter(isValidSsid) },
    { label: t('rules.networkProfile.wifiSaved'), names: [...saved].filter(isValidSsid) },
  ].filter(group => group.names.length > 0);
  const status = choices === 'loading' ? t('common.loading')
    : choices === 'failed' ? t('resCatalog.loadFailed')
    : available && groups.length === 0 ? t('rules.networkProfile.wifiNoChoices') : null;

  const toggle = async () => {
    if (choices === 'loading') return;
    if (available) {
      setChoices(null);
      return;
    }
    setChoices('loading');
    try {
      setChoices(await api.networkProfile.wifiChoices());
    } catch {
      setChoices('failed');
    }
  };

  return (
    <div>
      <button type="button" className={buttonClass} disabled={disabled} aria-disabled={choices === 'loading' || undefined}
        aria-expanded={choices !== null} aria-controls={listId} onClick={() => void toggle()}>
        {t(choices === 'failed' ? 'common.retry' : 'rules.networkProfile.wifiChoose')}
      </button>
      <div id={listId} hidden={choices === null}>
        {status && <p role="status">{status}</p>}
        {groups.map(({ label, names }) => (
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
