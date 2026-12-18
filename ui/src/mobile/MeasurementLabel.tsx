import { visionTransportReason } from '@/domain/node-compatibility';
import { useTranslation } from 'react-i18next';
import { useLatencyStore } from '@/store/use-latency-store';
import { measurementText, UNMEASURED_PROJECTION } from '@/domain/measurement-display';
import { useAppStore } from '@/store/app-store';
import { configCanonicalText } from '@/lib/staged-config';
import type { ServerConfig } from '@/contracts/types';
import type { MeasurementProjection } from '@/contracts/measurement-display';
import { latLevel } from '@/components/screens/shared/format';

/** A completed slow measurement is still a result. Red is reserved for failure. */
export function mobileLatencyLevel(latency: number | null | undefined) {
  const level = latLevel(latency);
  return level === 'dead' && typeof latency === 'number' && Number.isFinite(latency) && latency >= 0 ? 'slow' : level;
}

/** Shared desktop/mobile presentation. The store owns qualification and purpose. */
export function MeasurementLabel({ serverId, purpose = 'candidate', displayedServer, translate, compact = false, mobileGrade = false, selectedExit, selectedExitTesting, homeExitOption, homeExitOptionTesting }: { serverId: string; compact?: boolean; purpose?: 'candidate' | 'current'; displayedServer?: ServerConfig; translate?: (key: string, vars?: Record<string, unknown>) => string; mobileGrade?: boolean; selectedExit?: boolean; selectedExitTesting?: boolean; homeExitOption?: boolean; homeExitOptionTesting?: boolean }) {
  const { t: sharedT } = useTranslation();
  const t = translate ?? sharedT;
  const result = useLatencyStore(state => {
    const values = purpose === 'candidate' ? state.projections : state.currentProjections;
    return Object.prototype.hasOwnProperty.call(values, serverId) ? values[serverId] : UNMEASURED_PROJECTION;
  });
  const saved = useAppStore(state => state.config?.servers.find(server => server.id === serverId));
  const paused = useLatencyStore(state => state.snapshot?.schedule.state === 'paused'
    && state.snapshot.rows[serverId]?.nativeHttp === undefined
    && !!saved?.subscriptionId && Object.prototype.hasOwnProperty.call(state.snapshot.schedule.subscriptions ?? {}, saved.subscriptionId));
  const pauseReason = useLatencyStore(state => state.snapshot?.schedule.reason);
  const ledgerState = useLatencyStore(state => {
    if (state.readError) return 'readError';
    if (!state.snapshot) return 'unread';
    if (!selectedExit && !homeExitOption) return 'projected';
    if (!Object.prototype.hasOwnProperty.call(state.snapshot.rows, serverId)) return 'untested';
    return state.snapshot.rows[serverId].nativeHttp === null ? 'pending' : 'projected';
  });
  const readError = ledgerState === 'readError';
  const projected: MeasurementProjection = result === UNMEASURED_PROJECTION && paused ? { state: 'paused', reason: pauseReason } : result;
  const visible: MeasurementProjection = displayedServer && (!saved || configCanonicalText(displayedServer) !== configCanonicalText(saved))
    ? { state: 'unmeasured' as const, notIncluded: 'displayedEdit' } : projected;
  const incompatible = (displayedServer ?? saved) && visionTransportReason((displayedServer ?? saved)!);
  // Before this context's ledger is read nothing is known yet; that is not "untested".
  const unread = ledgerState === 'unread' && !incompatible && visible === UNMEASURED_PROJECTION;
  const text = incompatible ? t('nodes.nodeInvalid') : readError ? t('measurement.unavailable') : unread ? '—' : measurementText(visible, t);
  const grade = mobileGrade ? mobileLatencyLevel(
    incompatible || readError ? undefined : visible.state === 'failed' ? null :
      visible.state === 'success' ? visible.latency : undefined,
  ) : undefined;
  const detail = incompatible ? t('nodes.invalidVisionTransport') : readError ? undefined : [
    visible.notIncluded && t('measurement.notIncluded'),
    visible.purpose === 'nativeHttp' && t('measurement.nativeHttp'),
    visible.purpose === 'system' && t('measurement.systemPath'),
    visible.purpose === 'selected' && t('measurement.selectedPath'),
    purpose === 'current' && visible.purpose === 'candidate' && t('measurement.nodePath'),
    visible.bindingMismatch && t('measurement.bindingMismatch'),
    visible.state === 'expired' && t('measurement.expiredHint'),
  ].filter(Boolean).join(' · ') || undefined;
  if (selectedExit) {
    const available = !incompatible && !readError && !!saved
      && !visible.bindingMismatch && !visible.notIncluded && visible.state !== 'paused';
    const state = unread ? 'unread' : !available ? 'unavailable'
      : selectedExitTesting || ledgerState === 'pending' ? 'pending'
      : visible.state === 'success' && visible.latency !== undefined && Number.isFinite(visible.latency) && visible.latency >= 0 ? 'success'
      : visible.state === 'failed' || visible.state === 'expired' ? visible.state
      : ledgerState === 'untested' && visible === UNMEASURED_PROJECTION ? 'unmeasured' : 'unavailable';
    const label = state === 'success' || state === 'unread' ? text
      : t(state === 'unavailable' ? 'autoSelect.unavailable' : state === 'pending' ? 'mobileHome.latencyChecking' : `measurement.${state}`);
    const color = state === 'success' ? latLevel(visible.latency) : state === 'failed' ? 'dead' : 'none';
    return <span id="home-exit-latency" className={`exit-lat ${color}`} data-measurement-state={state}
      data-tip={state === 'success' || state === 'unread' ? undefined : readError ? t('measurement.unavailable') : label}>{label}</span>;
  }
  if (homeExitOption && !incompatible && !readError && !visible.notIncluded && !visible.bindingMismatch
      && (homeExitOptionTesting || ledgerState === 'pending')) {
    const label = t('mobileHome.latencyChecking');
    return <span className="home-exit-option-status" data-tip={label} data-measurement-state="pending">{label}</span>;
  }
  const compactExpired = homeExitOption && !incompatible && !readError && visible.state === 'expired';
  const compactStatus = homeExitOption && !unread && (incompatible || readError || visible.state !== 'success');
  const tip = unread ? undefined : compactStatus || (compact && detail && !incompatible)
    ? [text, detail].filter(Boolean).join(' · ') : detail;
  return <span className={compactStatus ? 'home-exit-option-status' : undefined}
    data-tip={tip} data-measurement-state={unread ? 'unread' : visible.state} data-measurement-purpose={visible.purpose ?? purpose} data-mobile-latency={grade}
    style={{ overflowWrap: 'anywhere', minWidth: 0 }}>{compactExpired ? <>
      <span aria-hidden="true">{t('measurement.expired')}</span><span className="sr-only">{text}</span>
    </> : text}</span>;
}
