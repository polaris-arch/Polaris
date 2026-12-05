import { useState, type ReactElement } from 'react';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import { toast } from '@/lib/error-handler';
import { withProxyStartClaim } from '@/lib/proxy-start-claim';
import { useAppStore } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { closeMobileForm, openMobileForm } from './forms/form-store';
import { navigateMobile } from './navigate';
import { MobileActionReasonButton } from './MobileActionReasonButton';
import { mobileCoreLifecycle, needsHomeVpnAction, MobilePowerGlyph } from './mobile-power';
import { writeFailureText } from './home/write-errors';

async function runMobilePower(stop: boolean, t: TFunction, onFailure: () => void): Promise<void> {
  const { startProxy, stopProxy } = useAppStore.getState();
  try {
    if (stop) await stopProxy();
    else await withProxyStartClaim(() => startProxy());
  } catch (error) {
    onFailure();
    toast.error(writeFailureText(t, error));
  }
}

export function GlobalPowerButton(): ReactElement {
  const { t } = useTranslation();
  const status = useAppStore((app) => app.proxyStatus);
  const starting = useAppStore((app) => app.proxyStarting);
  const stopping = useAppStore((app) => app.proxyStopping);
  const config = useAppStore((app) => app.config);
  const checking = config === null || status === null;
  const locked = useAppStore((app) => app.privacyMode);
  const staged = useStagedConfigStore((state) => state.entries.length > 0 || state.saveStatus === 'saving');
  const [failed, setFailed] = useState(false);
  const phase = mobileCoreLifecycle(status, starting, stopping, checking);
  const busy = phase === 'checking' || phase === 'starting' || phase === 'stopping';
  const stop = phase === 'running';
  const homeVpn = needsHomeVpnAction(status);
  const statusKey = phase === 'checking' ? 'mobileHome.latencyChecking' :
    phase === 'starting' ? 'home.statusStarting' : phase === 'stopping' ? 'home.statusStopping' : undefined;
  const label = homeVpn && !busy ? 'mobileNav.home' : statusKey ??
    (stop ? 'mobileHome.disconnect' : failed || phase === 'error' ? 'common.retry' : 'mobileHome.connect');

  const onPress = (): void => {
    const currentRuntime = useAppStore.getState();
    const live = currentRuntime.proxyStatus;
    if (currentRuntime.privacyMode || currentRuntime.proxyStarting || currentRuntime.proxyStopping || !live || live.starting) return;
    if (!live.running && !useAppStore.getState().config) return;
    if (needsHomeVpnAction(live)) {
      navigateMobile('home');
      return;
    }
    const draft = useStagedConfigStore.getState();
    if (!live.running && (draft.entries.length > 0 || draft.saveStatus === 'saving')) return;
    setFailed(false);
    const execute = (stop: boolean): Promise<void> => runMobilePower(stop, t, () => setFailed(true));
    if (!live.running) {
      void execute(false);
      return;
    }
    const instance = openMobileForm({
      kind: 'confirm',
      payload: {
        title: t('mobileHome.disconnect'), message: t('mobileHome.confirmDisconnect'),
        confirmLabel: t('mobileHome.disconnect'), danger: true,
        onConfirm: async () => {
          closeMobileForm(instance);
          const current = useAppStore.getState();
          if (!current.privacyMode && current.proxyStatus?.running && !current.proxyStopping
            && (live.mainGeneration === undefined || current.proxyStatus.mainGeneration === live.mainGeneration)) await execute(true);
        },
      },
    });
  };

  return (
    <MobileActionReasonButton label={t(label)}
      className="m-global-power" data-power-state={failed && !busy ? 'error' : phase}
      aria-busy={busy || undefined} disabled={busy || locked}
      reason={staged && !stop && !homeVpn && !busy ? t('prerequisite.saveConfiguration') : undefined}
      onClick={onPress}>
      {busy ? <span className="h-actspin" aria-hidden="true" /> : <MobilePowerGlyph stop={stop} />}
    </MobileActionReasonButton>
  );
}
