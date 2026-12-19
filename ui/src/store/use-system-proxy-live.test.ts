import { describe, expect, it } from 'vitest';
import { isSystemProxyLiveApplicable } from './use-system-proxy-live';

describe('isSystemProxyLiveApplicable', () => {
  it.each([
    { running: false, starting: false, mode: 'systemProxy', expected: false },
    { running: true, starting: true, mode: 'systemProxy', expected: false },
    { running: true, starting: false, mode: 'tun', expected: false },
    { running: true, starting: false, mode: 'manual', expected: false },
    { running: true, starting: false, mode: 'systemProxy', expected: true },
    // 接管方式尚未确认时不发起系统查询。
    { running: true, starting: false, mode: undefined, expected: false },
  ])('$running/$starting/$mode -> $expected', ({ running, starting, mode, expected }) => {
    expect(isSystemProxyLiveApplicable(running, mode, starting)).toBe(expected);
  });
});
