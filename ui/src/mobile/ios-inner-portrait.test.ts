import { afterEach, describe, expect, it, vi } from 'vitest';
import { isIosInnerFlatPortrait } from './ios-inner-portrait';

const inner = {
  isPad: false, horizontalSizeClass: 'regular', verticalSizeClass: 'regular',
  verticalBarSide: 'unspecified', width: 640, height: 880, reservedRegions: [],
};
function platform(mobileOs: string, overrides?: Record<string, unknown>) {
  vi.stubGlobal('document', { documentElement: { dataset: { mobileOs } } });
  vi.stubGlobal('window', { __polarisIosViewport: { value: { ...inner, ...overrides } } });
}
afterEach(() => vi.unstubAllGlobals());
describe('UIKit inner flat portrait eligibility', () => {
  it('recognises the regular portrait phone viewport without treating the camera as a division', () => {
    platform('ios', { reservedRegions: [{ kind: 'occlusion', x: 200, y: 0, width: 24, height: 18 }] });
    expect(isIosInnerFlatPortrait()).toBe(true);
  });
  it('accepts the 626px inner portrait with UIKit compact horizontal size class', () => {
    platform('ios', { horizontalSizeClass: 'compact', width: 626, height: 890 });
    expect(isIosInnerFlatPortrait()).toBe(true);
  });
  it.each([
    ['android', {}], ['ios', { isPad: true }], ['ios', { multiWindow: true }],
    ['ios', { horizontalSizeClass: 'compact', width: 390 }],
    ['ios', { horizontalSizeClass: 'compact', width: 626, right: 30 }], ['ios', { verticalSizeClass: 'compact' }],
    ['ios', { width: 881 }], ['ios', { width: 0 }], ['ios', { verticalBarSide: 'right' }],
    ['ios', { reservedRegions: null }],
    ['ios', { reservedRegions: [{ kind: 'division', x: 320, y: 0, width: 0, height: 880 }] }],
  ] as const)('rejects %s %s', (os, patch) => {
    platform(os, patch);
    expect(isIosInnerFlatPortrait()).toBe(false);
  });
});
