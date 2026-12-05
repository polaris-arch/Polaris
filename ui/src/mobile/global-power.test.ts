import { describe, expect, it } from 'vitest';
import { ProxyErrorCode } from '@/contracts/types';
import { mobileCoreLifecycle, needsHomeVpnAction, powerPlacement } from './mobile-power';

describe('mobile global power', () => {
  const web = { native: false, webNavigation: true, rail: false, fold: false, width: 412, height: 700, ios: false };
  it('keeps the full web tab targets and does not add an action to the native bar', () => {
    expect(powerPlacement(web)).toBe('bottom');
    expect(powerPlacement({ ...web, width: 360 })).toBe('header');
    expect(powerPlacement({ ...web, ios: true, native: true })).toBe('header');
    expect(powerPlacement({ ...web, rail: true, height: 332 })).toBe('rail');
    expect(powerPlacement({ ...web, rail: true, height: 280 })).toBe('header');
    expect(powerPlacement({ ...web, fold: true })).toBe('header');
    expect(powerPlacement({ ...web, webNavigation: false })).toBe('header');
  });
  it('uses backend and store busy flags and routes system-owned VPN handling through Home', () => {
    expect(mobileCoreLifecycle(null, false, false, true)).toBe('checking');
    expect(mobileCoreLifecycle({ running: false, starting: true }, false, false, false)).toBe('starting');
    expect(mobileCoreLifecycle({ running: true }, false, true, false)).toBe('stopping');
    expect(mobileCoreLifecycle({ running: true, errorCode: ProxyErrorCode.STARTUP_FAILED }, false, false, false)).toBe('running');
    expect(needsHomeVpnAction({ running: false, androidSystemVpn: 'unavailable' })).toBe(true);
    expect(needsHomeVpnAction({ running: false, iosSystemVpn: 'ready' })).toBe(true);
    expect(needsHomeVpnAction({ running: false, errorCode: ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED })).toBe(true);
    expect(needsHomeVpnAction({ running: false, errorCode: ProxyErrorCode.STARTUP_FAILED })).toBe(false);
  });
});
