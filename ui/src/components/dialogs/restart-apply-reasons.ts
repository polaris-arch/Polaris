import type { PendingApplyResult } from '@/contracts/types';
import { tunRollbackKey } from '@/domain/action-error-text';

/** Shared decision data; platform-specific shells own presentation and dismissal. */
export interface RestartPrompt {
  token: string;
  reasons: NonNullable<PendingApplyResult['reasons']>;
}

/** Render only trusted translations; never show arbitrary kernel messages or path values. */
export function restartReasonKeys(reasons: PendingApplyResult['reasons']): string[] {
  const keys = new Set<string>();
  const visible = (reasons ?? []).slice(0, 32);
  const rollback = tunRollbackKey(visible);
  if (rollback) keys.add(rollback);
  for (const reason of visible) {
    if (reason.code === 'regenerationOwnerRequiresRestart') {
      keys.add('home.restartApplyPersistenceOwner');
      continue;
    }
    // Host-effect planner refusals (dns_takeover.rs host_rejection) arrive with their own codes.
    if (reason.code === 'HOST_CARRIER_TRANSITION_REQUIRES_RESTART' && reason.path === 'proxyModeType') {
      keys.add('home.restartApplyTun');
      continue;
    }
    if (/^(HOST|LINUX)_(PHYSICAL_BASELINE|DNS_EXACT_CAPTURE|PROXY_EXACT_CAPTURE)_UNAVAILABLE$|^HOST_DNS_TAKEOVER_UNSUPPORTED$/.test(reason.code)) {
      keys.add('home.restartApplyHostEffects');
      continue;
    }
    if (reason.code === 'hostEffectsRequireRestart') {
      keys.add(reason.path === 'dnsConfig.takeoverSystemDns'
        ? 'home.restartApplyDnsAutoSource'
        : 'home.restartApplyHostEffects');
      continue;
    }
    if (reason.code === 'unsupportedCore') {
      keys.add('home.restartApplyUnsupportedCore');
      continue;
    }
    if (reason.code !== 'structuralChange') continue;
    const path = reason.path;
    if (/^(tun|inbounds\.tun)(\.|$)/.test(path)) keys.add('home.restartApplyTun');
    else if (/^(mixedPort|listenPort|inbounds(\.[^.]+)?\.listen_port)$/.test(path)) keys.add('home.restartApplyListener');
    else if (/^(networkNamespace|network_namespace|netns)$/.test(path)) keys.add('home.restartApplyNamespace');
    else if (/^(services|service)(\.|$)/.test(path)) keys.add('home.restartApplyServices');
    else if (/^(cachePath|cacheFile\.path|experimental\.cache_file\.path)$/.test(path)) keys.add('home.restartApplyCache');
    else keys.add('home.restartApplyStructural');
  }
  return keys.size > 0 ? [...keys] : ['home.restartApplyStructural'];
}
