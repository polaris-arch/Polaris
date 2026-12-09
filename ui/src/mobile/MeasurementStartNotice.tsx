import { useEffect } from 'react';
import { create } from 'zustand';
import { api } from '@/ipc';
import { ProxyErrorCode, type ProxyStatus } from '@/contracts/types';
import { useTranslation } from 'react-i18next';
import { FormSheet } from './forms/FormSheet';
import { snapshotSheetTrigger, type SheetTrigger } from './sheet-trigger';

type ConsentState = { pending: boolean; answer: ((accepted: boolean) => void) | null; opening?: SheetTrigger };
const consent = create<ConsentState>(() => ({ pending: false, answer: null }));
let consentEpoch = 0;

export const requiresMeasurementConsent = (): boolean => typeof document !== 'undefined'
  && document.documentElement.dataset.mobileOs === 'ios';

/** Only a confirmed prompt allows a new VPN start. A live or uncertain session may only be reused. */
export async function measurementStartPermission(acceptStatus?: (status: ProxyStatus) => boolean): Promise<boolean | null> {
  if (!requiresMeasurementConsent()) return false;
  const before = consentEpoch;
  const opening = snapshotSheetTrigger();
  const opener = opening?.anchor ?? document.activeElement;
  const status = await api.proxy.getStatus();
  if (before !== consentEpoch || consent.getState().pending || acceptStatus?.(status) === false) return null;
  if (status.running || status.starting || status.iosSystemVpn
    || status.errorCode === ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED) return false;
  return new Promise(resolve => consent.setState({ pending: true, opening, answer: accepted => {
    if (accepted) consentEpoch++;
    consent.setState({ pending: false, answer: null, opening: undefined });
    resolve(accepted ? true : null);
    // The initiating action is busy until its permission request resolves.
    if (!accepted && opener instanceof HTMLButtonElement) requestAnimationFrame(() => {
      if (opener.isConnected && !opener.disabled && document.activeElement === document.body &&
          !document.hidden && !document.querySelector('[aria-modal="true"], [data-overlay="privacy-lock"]')) {
        opener.focus({ preventScroll: true });
      }
    });
  } }));
}

export function cancelMeasurementConsent(): void {
  consentEpoch++;
  consent.getState().answer?.(false);
}

export function MeasurementStartNotice({ disabled = false }: { disabled?: boolean }) {
  const { t } = useTranslation();
  const pending = consent(state => state.pending);
  const opening = consent(state => state.opening);
  useEffect(() => () => cancelMeasurementConsent(), []);
  useEffect(() => { if (disabled) cancelMeasurementConsent(); }, [disabled]);
  if (!pending || disabled) return null;
  return (
    <div className="m-measurement-consent">
      <FormSheet compact openingTrigger={opening} title={t('measurement.iosTitle')} onRequestClose={cancelMeasurementConsent}
        closeLabel={t('common.close')} cancelLabel={t('common.cancel')} submitLabel={t('mobileHome.connect')}
        onSubmit={() => consent.getState().answer?.(true)}>
        <p className="m-form-msg">{t('measurement.iosWillStart')}</p>
      </FormSheet>
    </div>
  );
}
