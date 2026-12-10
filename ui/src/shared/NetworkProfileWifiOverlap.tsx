import { useTranslation } from 'react-i18next';
import type { WifiSceneOverlap } from '@/domain/network-profile';

export function NetworkProfileWifiOverlap({ overlaps, mobile = false }: {
  overlaps?: readonly WifiSceneOverlap[];
  mobile?: boolean;
}) {
  const { t, i18n } = useTranslation();
  if (!overlaps?.length) return null;
  const isolate = (value: string) => `\u2068${value}\u2069`;
  const list = new Intl.ListFormat(i18n.resolvedLanguage, { type: 'conjunction' });
  return (
    <div role="status">
      {overlaps.map(({ ssid, profileNames }) => (
        <div key={ssid} className={mobile ? 'mr-note warn' : 'warn-line'} style={{ overflowWrap: 'anywhere' }}>
          {t('rules.networkProfile.wifiOverlap', {
            ssid: isolate(ssid),
            profiles: list.format(profileNames.map(isolate)),
          })}
        </div>
      ))}
    </div>
  );
}
