export interface PrivacyPolicyReadiness {
  configSerial: number;
  enabled: boolean;
}

interface PrivacyPolicyWindow {
  __polarisPrivacyResume?: () => Promise<unknown>;
  __polarisReadPrivacyPolicyReady?: () => PrivacyPolicyReadiness | null;
}

declare global {
  interface Window {
    __polarisReadPrivacyPolicyReady?: PrivacyPolicyWindow['__polarisReadPrivacyPolicyReady'];
  }
}

/** This document's policy and resume hook are ready together. The future host
 * must independently check its current window/mount and frame before revealing. */
export function installPrivacyPolicyReadiness(
  target: PrivacyPolicyWindow,
  enabled: boolean,
  readPolicy: () => PrivacyPolicyReadiness | null,
): () => void {
  const installedResume = target.__polarisPrivacyResume;
  const read = () => {
    if (target.__polarisReadPrivacyPolicyReady !== read) return null;
    if (enabled
      ? typeof installedResume !== 'function' || target.__polarisPrivacyResume !== installedResume
      : target.__polarisPrivacyResume !== undefined) return null;
    const policy = readPolicy();
    return policy?.enabled === enabled ? policy : null;
  };
  target.__polarisReadPrivacyPolicyReady = read;
  return () => {
    if (target.__polarisReadPrivacyPolicyReady === read) delete target.__polarisReadPrivacyPolicyReady;
  };
}
