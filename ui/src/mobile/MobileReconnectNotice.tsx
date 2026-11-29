import { useTranslation } from 'react-i18next';
import { useAppStore } from '@/store/app-store';

/** Show one Home reconnect instruction for the Android reasons currently in effect. */
export function MobileReconnectNotice() {
  const { t } = useTranslation();
  const native = useAppStore((state) => state.proxyStatus?.reconnectRequired ?? false);
  const tailnet = useAppStore((state) => state.proxyStatus?.tailnetReconnectRequired ?? false);
  if (!native && !tailnet) return null;
  return (
    <div className="m-pending m-pending-err" role="alert">
      <div className="m-pending-text">
        <b>
          {t(native ? 'home.nativeReconnectRequired' : 'home.tailnetReconnectRequired')}
          {native && tailnet && <> {t('home.tailnetReconnectDeviceRoutes')}</>}
        </b>
      </div>
    </div>
  );
}
