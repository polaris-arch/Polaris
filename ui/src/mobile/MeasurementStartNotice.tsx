import { useEffect, useRef } from 'react';
import { useSheetFocus } from './use-sheet-focus';
import { create } from 'zustand';
import { api } from '@/ipc';
import { ProxyErrorCode, type ProxyStatus } from '@/contracts/types';
import { useTranslation } from 'react-i18next';
import { FormSheet } from './forms/FormSheet';

type ConsentState = { pending: boolean; answer: ((accepted: boolean) => void) | null };
const consent = create<ConsentState>(() => ({ pending: false, answer: null }));
let consentEpoch = 0;

export const requiresMeasurementConsent = (): boolean => typeof document !== 'undefined'
  && document.documentElement.dataset.mobileOs === 'ios';

/** Only a confirmed prompt allows a new VPN start. A live or uncertain session may only be reused. */
export async function measurementStartPermission(acceptStatus?: (status: ProxyStatus) => boolean): Promise<boolean | null> {
  if (!requiresMeasurementConsent()) return false;
  const before = consentEpoch;
  const status = await api.proxy.getStatus();
  if (before !== consentEpoch || consent.getState().pending || acceptStatus?.(status) === false) return null;
  if (status.running || status.starting || status.iosSystemVpn
    || status.errorCode === ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED) return false;
  return new Promise(resolve => consent.setState({ pending: true, answer: accepted => {
    if (accepted) consentEpoch++;
    consent.setState({ pending: false, answer: null }); resolve(accepted ? true : null);
  } }));
}

export function cancelMeasurementConsent(): void {
  consentEpoch++;
  consent.getState().answer?.(false);
}

export function MeasurementStartNotice({ disabled = false }: { disabled?: boolean }) {
  const { t } = useTranslation();
  const pending = consent(state => state.pending);
  const panel = useRef<HTMLDivElement>(null);
  useSheetFocus(panel, pending && !disabled, cancelMeasurementConsent, { initialFocus: '.m-form-foot .m-form-btn' });
  useEffect(() => () => cancelMeasurementConsent(), []);
  useEffect(() => { if (disabled) cancelMeasurementConsent(); }, [disabled]);
  if (!pending || disabled) return null;
  return (
    <div className="m-measurement-consent" ref={panel} tabIndex={-1}>
      <FormSheet compact title={t('measurement.iosTitle')} onRequestClose={cancelMeasurementConsent}
        closeLabel={t('common.close')} cancelLabel={t('common.cancel')} submitLabel={t('mobileHome.connect')}
        onSubmit={() => consent.getState().answer?.(true)}>
        <p className="m-form-msg">{t('measurement.iosWillStart')}</p>
      </FormSheet>
    </div>
  );
}
