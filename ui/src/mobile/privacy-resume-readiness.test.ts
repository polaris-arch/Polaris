import { describe, expect, it } from 'vitest';
import { installPrivacyPolicyReadiness, type PrivacyPolicyReadiness } from './privacy-resume-readiness';

type Target = Parameters<typeof installPrivacyPolicyReadiness>[0];

describe('mobile document privacy policy readiness', () => {
  it('does not treat a missing publication as a settled disabled setting', () => {
    const target: Target = {};
    let publication: PrivacyPolicyReadiness | null = null;
    const dispose = installPrivacyPolicyReadiness(target, false, () => publication);
    const read = target.__polarisReadPrivacyPolicyReady!;
    expect(read()).toBeNull();
    publication = { configSerial: 4, enabled: false };
    expect(read()).toEqual(publication);
    publication = { configSerial: 5, enabled: true };
    expect(read()).toBeNull();
    dispose();
    expect(read()).toBeNull();
  });

  it('requires the enabled effect to have installed the exact current resume hook', () => {
    const target: Target = {};
    const policy = { configSerial: 9, enabled: true };
    installPrivacyPolicyReadiness(target, true, () => policy);
    expect(target.__polarisReadPrivacyPolicyReady!()).toBeNull();
    target.__polarisPrivacyResume = async () => {};
    installPrivacyPolicyReadiness(target, true, () => policy);
    expect(target.__polarisReadPrivacyPolicyReady!()).toEqual(policy);
    target.__polarisPrivacyResume = async () => {};
    expect(target.__polarisReadPrivacyPolicyReady!()).toBeNull();
  });

  it('does not let an old effect clean up or answer for a successor', () => {
    const target: Target = { __polarisPrivacyResume: async () => {} };
    const first = installPrivacyPolicyReadiness(target, true, () => ({ configSerial: 1, enabled: true }));
    const obsolete = target.__polarisReadPrivacyPolicyReady!;
    delete target.__polarisPrivacyResume;
    const dispose = installPrivacyPolicyReadiness(target, false, () => ({ configSerial: 2, enabled: false }));
    first();
    expect(obsolete()).toBeNull();
    expect(target.__polarisReadPrivacyPolicyReady!()).toEqual({ configSerial: 2, enabled: false });
    dispose();
    expect(target.__polarisReadPrivacyPolicyReady).toBeUndefined();
  });
});
