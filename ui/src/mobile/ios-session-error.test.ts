import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { ProxyErrorCode } from '@/contracts/types';
import { proxyErrorText } from '@/domain/proxy-error-text';
import { writeErrorsFromProxyStatus, writeFailureText } from './home/write-errors';
const t = ((key: string) => key) as never;
describe('iOS active system session guidance', () => {
  it('maps the stable code in both cold status and an awaited failure', () => {
    expect(proxyErrorText({ errorCode: ProxyErrorCode.IOS_SESSION_ACTIVE }, (key) => key)).toBe('errors.iosSessionActive');
    expect(writeErrorsFromProxyStatus({}, { running: false, errorCode: ProxyErrorCode.IOS_SESSION_ACTIVE }, t)).toEqual({ connect: 'errors.iosSessionActive' });
    expect(writeFailureText(t, { code: ProxyErrorCode.IOS_SESSION_ACTIVE })).toBe('errors.iosSessionActive');
  });
  it('preserves an existing error or a host-owned running status', () => {
    const errors = { connect: 'existing' };
    expect(writeErrorsFromProxyStatus(errors, { running: false, errorCode: ProxyErrorCode.IOS_SESSION_ACTIVE }, t)).toBe(errors);
    expect(writeErrorsFromProxyStatus({}, { running: true, errorCode: ProxyErrorCode.IOS_SESSION_ACTIVE }, t)).toEqual({});
  });
  it.each([
    [ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED, 'errors.iosPreviousOperationUnconfirmed'],
    [ProxyErrorCode.IOS_RETIREMENT_UNKNOWN, 'errors.iosRetirementUnknown'],
  ] as const)('shows %s after startup reconciliation or a connect refusal', (errorCode, message) => {
    expect(writeErrorsFromProxyStatus({}, { running: false, errorCode }, t)).toEqual({ connect: message });
    expect(writeFailureText(t, { code: errorCode })).toBe(message);
  });
  it('prefers the retirement code to diagnostic text when system status is unavailable', () => {
    const errorCode = ProxyErrorCode.IOS_RETIREMENT_UNKNOWN;
    const unavailable = { running: false, iosSystemVpn: 'unavailable', errorCode, error: 'nativeRetirementUnknown' } as const;
    expect(writeErrorsFromProxyStatus({}, unavailable, t)).toEqual({ connect: 'errors.iosRetirementUnknown' });
    const errors = { connect: 'awaited failure' };
    expect(writeErrorsFromProxyStatus(errors, unavailable, t)).toBe(errors);
    expect(writeErrorsFromProxyStatus({}, { ...unavailable, running: true }, t)).toEqual({});
    expect(writeErrorsFromProxyStatus({}, { ...unavailable, iosSystemVpn: 'ready' }, t)).toEqual({});
    expect(writeErrorsFromProxyStatus({}, { ...unavailable, errorCode: ProxyErrorCode.STARTUP_FAILED }, t))
      .toEqual({ connect: 'errors.startupFailed' });
    expect(writeErrorsFromProxyStatus({}, { ...unavailable, errorCode: undefined }, t))
      .toEqual({ connect: 'errors.iosPreviousOperationUnconfirmed' });
  });
  it.each(['en-US', 'zh-CN', 'zh-TW', 'ru', 'fa'])('supplies %s system session, normal first-login and identity-retirement guidance', (locale) => {
    const text = JSON.parse(readFileSync(new URL(`../i18n/locales/${locale}.json`, import.meta.url), 'utf8'));
    expect(text.errors.iosSessionActive).toBeTruthy();
    expect(text.errors.iosRetirementUnknown).toContain(text.mobileNav.connections);
    expect(text.errors.iosRetirementUnknown).toContain(text.mobileConnections.seg.logs);
    expect(text.errors.iosStopCleanupFailed).toContain(text.mobileNav.connections);
    expect(text.errors.iosStopCleanupFailed).toContain(text.mobileConnections.seg.logs);
    for (const key of ['iosVpnProfileRemove', 'iosVpnProfileRemoveConfirm', 'iosVpnProfileRemoved', 'iosVpnProfileRemoveFailed',
      'iosVpnProfileRemoveBusy', 'iosVpnProfileRemoveActive', 'iosVpnProfileRemoveUnsettled']) {
      expect(text.mobileHome[key]).toBeTruthy();
    }
    expect(text.ts.iosAccountActionsUnavailable).toBeUndefined();
    for (const key of ['stoppingConnection', 'retiringIdentity', 'savingCandidate', 'startingConnection',
      'reasonIdentityRetirement', 'reasonSessionChanged', 'reasonConfigurationChanged', 'loginRefreshFailed']) {
      expect(text.ts[key]).toBeTruthy();
    }
    expect(text.ts.identityRetirementRequired).toBeTruthy();
    expect(text.prerequisite.preparingConnection).toBeTruthy();
    expect(text.prerequisite.waitingForReady).toBeTruthy();
    expect(text.prerequisite.permissionDenied).toBeTruthy();
    expect(text.prerequisite.foregroundRequired).toBeTruthy();
    expect(text.prerequisite.cancelFailed).toBeTruthy();
    expect(text.ts.iosConfigurationSaved).toBeUndefined();
  });
});
