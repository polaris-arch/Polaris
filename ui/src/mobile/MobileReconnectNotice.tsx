import { useTranslation } from 'react-i18next';
import { useAppStore } from '@/store/app-store';

/** Show the current native reconnect and Tailnet route notices together. */
export function MobileReconnectNotice() {
  const { t } = useTranslation();
  const native = useAppStore((state) => state.proxyStatus?.reconnectRequired ?? false);
  const tailnet = useAppStore((state) => state.proxyStatus?.tailnetReconnectRequired ?? false);
  if (!native && !tailnet) return null;
  return (
    <div className="m-pending m-pending-err" role="alert">
      <div className="m-pending-text">
        <b>
          {native && t('home.nativeReconnectRequired')}
          {native && tailnet && ' '}
          {tailnet && t('home.tailnetReconnectRequired')}
        </b>
      </div>
    </div>
  );
}
