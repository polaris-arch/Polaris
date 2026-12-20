import { describe, expect, it } from 'vitest';
import { ProxyErrorCode } from '@/contracts/types';
import { mobileCoreLifecycle, mobileVisibleCoreLifecycle } from './mobile-power';

describe('mobile connection lifecycle', () => {
  it('uses backend and renderer busy flags before settled connection state', () => {
    expect(mobileCoreLifecycle(null, false, false, true)).toBe('checking');
    expect(mobileCoreLifecycle({ running: false, starting: true }, false, false, false)).toBe('starting');
    expect(mobileCoreLifecycle({ running: true }, false, true, false)).toBe('stopping');
    expect(mobileCoreLifecycle({ running: true, errorCode: ProxyErrorCode.STARTUP_FAILED }, false, false, false)).toBe('running');
    expect(mobileCoreLifecycle({ running: false, errorCode: ProxyErrorCode.STARTUP_FAILED }, false, false, false)).toBe('error');
    expect(mobileCoreLifecycle({ running: false, iosSystemVpn: 'ready' }, false, false, false)).toBe('stopped');
  });

  it('projects a live system VPN without changing the underlying Core lifecycle', () => {
    expect(mobileVisibleCoreLifecycle('stopped', 'ready')).toBe('running');
    expect(mobileVisibleCoreLifecycle('error', 'ready')).toBe('running');
    expect(mobileVisibleCoreLifecycle('stopped', 'unavailable')).toBe('error');
    expect(mobileVisibleCoreLifecycle('stopped', 'closing')).toBe('stopping');
    expect(mobileVisibleCoreLifecycle('stopping', 'ready')).toBe('stopping');
    expect(mobileVisibleCoreLifecycle('checking', undefined)).toBe('checking');
  });
});
