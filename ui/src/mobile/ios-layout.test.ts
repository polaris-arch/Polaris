import { describe, expect, it, vi } from 'vitest';
import { applyNativeFoldLayout, avoidReserved, getAndroidFoldLayout, intersectsReserved, iosRegionsInCss, readAndroidViewport, readIosViewport, refreshNativeViewportCss, type LayoutRect, type ReservedRegion } from './ios-layout';

const bounds: LayoutRect = { x: 0, y: 0, width: 800, height: 600 };
const region = (over: Partial<ReservedRegion> = {}): ReservedRegion => ({ kind: 'division', x: 400, y: 0, width: 0, height: 600, ...over });
const androidDivision = (over: Partial<ReservedRegion> = {}): ReservedRegion =>
  region({ orientation: 'vertical', isSeparating: true, occlusionType: 'none', ...over });

describe('UIKit points and reserved geometry', () => {
  it('derives posture only from native divisions, scales coordinates and clears them when unfolded', () => {
    const properties = new Map<string, string>();
    const root = { clientWidth: 800, dataset: {} as Record<string, string>, style: {
      getPropertyValue: (key: string) => properties.get(key) ?? '',
      setProperty: (key: string, value: string) => properties.set(key, value),
      removeProperty: (key: string) => properties.delete(key),
    } };
    const dispatchEvent = vi.fn();
    vi.stubGlobal('document', { documentElement: root });
    vi.stubGlobal('window', { dispatchEvent });
    try {
      const value = readIosViewport({ width: 400, height: 400,
        reservedRegions: [region({ x: 190, width: 20, height: 400 })] })!;
      applyNativeFoldLayout(value);
      expect(root.dataset.foldPosture).toBe('book');
      expect(properties.get('--fold-start')).toBe('380px');
      expect(properties.get('--fold-end')).toBe('420px');
      expect(properties.get('--fold-gap')).toBe('40px');
      expect(root.dataset.foldBookOccluding).toBe('');
      applyNativeFoldLayout(value);
      expect(dispatchEvent).toHaveBeenCalledTimes(1);
      value.reservedRegions.push(region({ x: 300, width: 10, height: 400 }));
      applyNativeFoldLayout(value);
      expect(properties.get('--fold-end')).toBe('420px');
      expect(root.dataset.foldBookMulti).toBe('');
      expect(properties.get('--fold-book-start')).toBe('380px');
      expect(properties.get('--fold-book-end')).toBe('620px');
      value.reservedRegions[1] = region({ x: 310, width: 10, height: 400 });
      applyNativeFoldLayout(value);
      expect(dispatchEvent).toHaveBeenCalledTimes(3);
      expect(properties.get('--fold-book-end')).toBe('640px');
      value.reservedRegions = [region({ x: 0, y: 200, width: 400, height: 0 })];
      applyNativeFoldLayout(value);
      expect(root.dataset.foldPosture).toBe('tabletop');
      expect(properties.get('--fold-start')).toBe('400px');
      expect(properties.has('--fold-book-end')).toBe(false);
      expect(root.dataset.foldBookMulti).toBeUndefined();
      vi.stubGlobal('window', { dispatchEvent, visualViewport: { offsetLeft: 35, offsetTop: 80, scale: 2 } });
      value.reservedRegions = [region({ x: 200, width: 0, height: 400 }), region({ x: 300, width: 0, height: 400 })];
      applyNativeFoldLayout(value);
      expect(root.dataset.foldPosture).toBe('book');
      expect(properties.get('--fold-start')).toBe('235px');
      expect(properties.get('--fold-book-end')).toBe('335px');
      expect(root.dataset.foldBookOccluding).toBeUndefined();
      value.reservedRegions = [];
      applyNativeFoldLayout(value);
      expect(root.dataset.foldPosture).toBeUndefined();
      expect(properties.size).toBe(0);
      root.clientWidth = 1200;
      applyNativeFoldLayout(null);
      expect(root.dataset.foldPosture).toBeUndefined();
      expect(dispatchEvent).toHaveBeenCalledTimes(6);

      root.dataset.mobileOs = 'ios';
      const vertical = region({ x: 200, height: 400 });
      const horizontal = region({ x: 0, y: 200, width: 400, height: 0 });
      value.reservedRegions = [vertical, horizontal];
      applyNativeFoldLayout(value);
      expect(root.dataset.foldPosture).toBe('book');
      value.reservedRegions = [horizontal, vertical];
      applyNativeFoldLayout(value);
      expect(root.dataset.foldPosture).toBe('tabletop');
    } finally { vi.unstubAllGlobals(); }
  });

  it('converts points once, preserving zero division and visual viewport offsets', () => {
    const value = readIosViewport({ width: 400, height: 800, verticalBarSide: 'left', reservedRegions: [region({ x: 200, height: 800 })] })!;
    expect(iosRegionsInCss(value, 800, { x: 35, y: 80, width: 400, height: 600, scale: 2 })).toEqual([
      { kind: 'division', x: 235, y: 80, width: 0, height: 800 },
    ]);
    expect(value.verticalBarSide).toBe('left');
  });

  it('rotation uses the new native width without reusing the previous point scale', () => {
    const value = readIosViewport({ width: 800, height: 400, reservedRegions: [region({ kind: 'occlusion', x: 300, y: 200, width: 20, height: 30 })] })!;
    expect(iosRegionsInCss(value, 800, { ...bounds, scale: 1 })).toEqual([
      { kind: 'occlusion', x: 300, y: 200, width: 20, height: 30 },
    ]);
  });

  it('accepts only actual finite region shapes, retaining a horizontal zero-thickness division', () => {
    const value = readIosViewport({ width: 800, height: 600, reservedRegions: [
      region({ x: 0, y: 300, width: 800, height: 0 }),
      region({ kind: 'occlusion', width: 0 }), region({ x: NaN }), region({ height: -1 }),
      { kind: 'guessedHinge', x: 10, y: 10, width: 10, height: 10 },
    ] })!;
    expect(value.reservedRegions).toEqual([region({ x: 0, y: 300, width: 800, height: 0 })]);
    expect(readIosViewport({ width: 0, height: 600, reservedRegions: [] })).toBeNull();
    expect(readIosViewport({ width: 800, height: 600 })).toBeNull();
  });

  it('retains raw physical safe edges and keyboard height for later viewport resampling', () => {
    expect(readIosViewport({ width: 874, height: 402, reservedRegions: [],
      top: 0, right: 62, bottom: 20, left: 62, keyboardVisibleBottom: 110 })).toEqual({
      width: 874, height: 402, verticalBarSide: 'unspecified', reservedRegions: [],
      top: 0, right: 62, bottom: 20, left: 62, keyboardVisibleBottom: 110,
    });
  });

  it('does not invent missing raw edges or accept invalid physical lengths', () => {
    expect(readIosViewport({ width: 402, height: 874, reservedRegions: [],
      top: NaN, right: Infinity, bottom: -1, keyboardVisibleBottom: '110' })).toEqual({
      width: 402, height: 874, verticalBarSide: 'unspecified', reservedRegions: [],
    });
    const setProperty = vi.fn();
    const value = { width: Number.MIN_VALUE, height: 402, top: 0, left: 62,
      keyboardVisibleBottom: 110, reservedRegions: [] };
    vi.stubGlobal('document', { documentElement: { clientWidth: 874,
      dataset: { mobileOs: 'ios', iosLayoutSource: 'uikit-viewport' }, style: { setProperty } } });
    vi.stubGlobal('window', { __polarisIosViewport: { sequence: 5, value } });
    try {
      expect(refreshNativeViewportCss()).toBeNull();
      expect(setProperty).not.toHaveBeenCalled();
      value.width = 437;
      value.height = Number.MAX_VALUE;
      expect(refreshNativeViewportCss()).toBeNull();
      expect(setProperty).not.toHaveBeenCalled();
      value.height = 402;
      value.top = Number.MAX_VALUE;
      expect(refreshNativeViewportCss()).toEqual({ width: 874, height: 804 });
      expect(setProperty).not.toHaveBeenCalledWith('--safe-t', expect.anything());
      expect(setProperty).toHaveBeenCalledWith('--safe-l', '124px');
      expect(setProperty).toHaveBeenCalledWith('--ios-keyboard-visible-bottom', '220px');
    } finally { vi.unstubAllGlobals(); }
  });

  it('a division is crossed by a spanning control; touching its edge is allowed', () => {
    expect(intersectsReserved({ x: 350, y: 20, width: 100, height: 48 }, region())).toBe(true);
    expect(intersectsReserved({ x: 300, y: 20, width: 100, height: 48 }, region())).toBe(false);
    expect(intersectsReserved({ x: 400, y: 20, width: 100, height: 48 }, region())).toBe(false);
  });

  it('preserves a valid original component position before considering larger empty regions', () => {
    const target = { x: 50, y: 60, width: 150, height: 80 };
    expect(avoidReserved(target, bounds, [region()])?.frame).toBe(target);
  });

  it('moves a colliding control to the nearest full-size position in its own bounds', () => {
    const target = { x: 370, y: 30, width: 100, height: 48 };
    expect(avoidReserved(target, bounds, [region()])?.frame).toEqual({ ...target, x: 400 });
  });

  it('keeps a panel on one side of a horizontal division without resizing its owner', () => {
    const division = region({ x: 0, y: 300, width: 800, height: 0 });
    const target = { x: 0, y: 200, width: 800, height: 400 };
    const result = avoidReserved(target, bounds, [division])!;
    expect(result.frame.height).toBe(300);
    expect(intersectsReserved(result.frame, division)).toBe(false);
    expect(bounds).toEqual({ x: 0, y: 0, width: 800, height: 600 });
  });

  it('satisfies every region together, including intersecting division and occlusion frames', () => {
    const regions = [region(), region({ kind: 'occlusion', x: 0, y: 300, width: 400, height: 300 })];
    const result = avoidReserved({ x: 0, y: 250, width: 800, height: 350 }, bounds, regions)!;
    expect(regions.some((r) => intersectsReserved(result.frame, r))).toBe(false);
    expect(result.frame.width).toBeGreaterThanOrEqual(48);
    expect(result.frame.height).toBeGreaterThanOrEqual(48);
  });

  it('cannot move rail controls into another column of text', () => {
    const rail = { x: 720, y: 0, width: 80, height: 600 };
    const block = region({ kind: 'occlusion', x: 720, y: 0, width: 80, height: 600 });
    expect(avoidReserved(rail, rail, [block])).toBeNull();
  });

  it('reports no candidate when all space is occluded or below the touch target minimum', () => {
    expect(avoidReserved({ x: 0, y: 0, width: 80, height: 48 }, bounds, [region({ kind: 'occlusion', x: 0, width: 800 })])).toBeNull();
    expect(avoidReserved({ x: 0, y: 0, width: 80, height: 48 }, { x: 0, y: 0, width: 20, height: 20 }, [])).toBeNull();
  });
});

describe('Android WindowLayoutInfo geometry', () => {
  it('keeps distinct dividing lines and FULL occlusions, clipping and deduplicating in WebView pixels', () => {
    const first = androidDivision({ x: 220 });
    const second = androidDivision({ x: 610, width: 14, occlusionType: 'full' });
    const occlusion = region({ kind: 'occlusion', orientation: 'horizontal', x: -10, y: 460, width: 100,
      height: 26, isSeparating: false, occlusionType: 'full' });
    const input = [second, occlusion, androidDivision({ x: 220, y: -30, height: 660 }), first,
      androidDivision({ x: 800 }), androidDivision({ x: 900, width: 12 }),
      androidDivision({ x: 550, isSeparating: false }),
      { ...occlusion, occlusionType: 'none' }, { ...occlusion, isSeparating: true },
      androidDivision({ x: 600, orientation: 'horizontal' }), androidDivision({ height: -1 })];
    const expected = [second, { ...occlusion, x: 0, width: 90 }, first];
    expect(readAndroidViewport({ ...bounds, reservedRegions: input })?.reservedRegions).toEqual(expected);
    expect(readAndroidViewport({ ...bounds, reservedRegions: [...input].reverse() })?.reservedRegions).toEqual([...expected].reverse());
    const fullLine = { ...first, occlusionType: 'full' as const };
    expect(readAndroidViewport({ ...bounds, reservedRegions: [fullLine, first, fullLine] })?.reservedRegions)
      .toEqual([fullLine, first]);
    expect(readAndroidViewport({ ...bounds, reservedRegions: [region()] })?.reservedRegions).toHaveLength(1);
    expect(readIosViewport({ ...bounds, reservedRegions: [region()] })?.reservedRegions).toEqual([region()]);
  });

  it('notifies for changes beyond the legacy split, viewport transitions, and one final clear', () => {
    const properties = new Map<string, string>();
    const root = { clientWidth: 800, dataset: { mobileOs: 'android' } as Record<string, string>, style: {
      getPropertyValue: (key: string) => properties.get(key) ?? '',
      setProperty: (key: string, value: string) => properties.set(key, value),
      removeProperty: (key: string) => properties.delete(key),
    } };
    const visual = { offsetLeft: 0, offsetTop: 0, width: 800, height: 600, scale: 1 };
    const dispatchEvent = vi.fn(() => getAndroidFoldLayout());
    vi.stubGlobal('document', { documentElement: root });
    vi.stubGlobal('window', { dispatchEvent, visualViewport: visual });
    const apply = (height: number, reservedRegions: ReservedRegion[]) =>
      applyNativeFoldLayout(readAndroidViewport({ width: 800, height, reservedRegions }));
    try {
      const first = androidDivision({ x: 320 });
      const second = androidDivision({ x: 660, width: 12, occlusionType: 'full' });
      apply(600, [first, second]);
      expect(root.dataset.foldPosture).toBe('book');
      expect(properties.get('--fold-start')).toBe('320px');
      expect(dispatchEvent).toHaveBeenCalledWith(expect.objectContaining({ type: 'polaris-fold-layout-change' }));
      expect(dispatchEvent.mock.results[0].value.regions).toEqual([first, second]);
      apply(600, [first, first, second]);
      expect(dispatchEvent).toHaveBeenCalledTimes(1);
      apply(600, [second, first]);
      expect(properties.get('--fold-start')).toBe('320px');
      expect(properties.get('--fold-book-end')).toBe('672px');
      expect(getAndroidFoldLayout().regions).toEqual([second, first]);
      expect(dispatchEvent).toHaveBeenCalledTimes(1);

      const moved = { ...second, x: 670 };
      apply(600, [first, moved]);
      expect(properties.get('--fold-start')).toBe('320px');
      const data = getAndroidFoldLayout();
      expect(data.regions[1]).toEqual(moved);
      const target = { x: 640, y: 170, width: 100, height: 60 };
      const clear = avoidReserved(target, bounds, data.regions)!;
      expect(clear.frame).not.toEqual(target);
      expect(data.regions.some((r) => intersectsReserved(clear.frame, r))).toBe(false);
      expect(dispatchEvent).toHaveBeenCalledTimes(2);

      // Rotate to a tabletop hinge; a narrower visual viewport keeps raw regions.
      const hinge = androidDivision({ orientation: 'horizontal', x: 0, y: 260, width: 800,
        height: 20, occlusionType: 'full', isFlatHinge: true });
      const edge = androidDivision({ x: 120 });
      apply(600, [hinge, edge]);
      expect(root.dataset.foldPosture).toBe('tabletop');
      expect(properties.get('--fold-start')).toBe('260px');
      expect(dispatchEvent).toHaveBeenCalledTimes(3);
      apply(600, [edge, hinge]);
      expect(root.dataset.foldPosture).toBe('tabletop');
      expect(properties.get('--fold-start')).toBe('260px');
      expect(properties.get('--fold-end')).toBe('280px');
      expect(getAndroidFoldLayout().regions).toEqual([edge, hinge]);
      expect(dispatchEvent).toHaveBeenCalledTimes(3);
      visual.width = 680;
      root.clientWidth = 680;
      apply(600, [hinge, edge]);
      expect(properties.get('--fold-start')).toBe('221px');
      expect(getAndroidFoldLayout().viewport?.width).toBe(680);
      expect(dispatchEvent).toHaveBeenCalledTimes(4);

      visual.offsetTop = 170;
      visual.height = 260;
      root.clientWidth = 800;
      apply(260, [{ ...hinge, y: 70 }, edge]);
      expect(root.dataset.foldLowerPane).toBe('');
      expect(properties.get('--fold-start')).toBe('240px');
      expect(getAndroidFoldLayout().regions).toHaveLength(2);
      expect(dispatchEvent).toHaveBeenCalledTimes(5);

      // A horizontal region clipped onto the window edge cannot split it.
      const clipped = { ...hinge, y: -10 };
      for (const packet of [[edge, clipped], [clipped, edge]]) {
        apply(600, packet);
        expect(root.dataset.foldPosture).toBe('book');
        expect(properties.get('--fold-start')).toBe('120px');
        expect(root.dataset.foldLowerPane).toBeUndefined();
        expect(dispatchEvent).toHaveBeenCalledTimes(6);
      }

      const line = androidDivision({ orientation: 'horizontal', x: 0, y: 80, width: 800, height: 0 });
      for (const packet of [[hinge, line], [line, hinge], [clipped, line], [line, clipped]]) {
        apply(600, packet);
        expect(root.dataset.foldPosture).toBe('tabletop');
        expect(properties.get('--fold-start')).toBe('250px');
        expect(properties.get('--fold-end')).toBe('250px');
        expect(getAndroidFoldLayout().regions).toHaveLength(2);
      }
      expect(dispatchEvent).toHaveBeenCalledTimes(8);

      // The lower pane must start below the last hinge, never across it.
      visual.offsetTop = 0;
      visual.height = 600;
      const upper = { ...hinge, y: 220 };
      const lower = { ...hinge, y: 400 };
      for (const packet of [[lower, upper], [upper, lower]]) {
        apply(600, packet);
        expect(root.dataset.foldLowerPane).toBeUndefined();
        expect(properties.get('--fold-start')).toBe('220px');
      }
      const nearTop = { ...hinge, y: 95 };
      const alsoReported = { ...upper, isFlatHinge: false };
      for (const packet of [[nearTop, upper, alsoReported], [alsoReported, upper, nearTop]]) {
        apply(600, packet);
        expect(root.dataset.foldLowerPane).toBe('');
        expect(properties.get('--fold-start')).toBe('220px');
        expect(properties.get('--fold-end')).toBe('240px');
      }
      expect(dispatchEvent).toHaveBeenCalledTimes(10);

      const full = { ...hinge, kind: 'occlusion' as const, isSeparating: false };
      apply(600, [full]);
      expect(root.dataset.foldPosture).toBeUndefined();
      expect(getAndroidFoldLayout().regions[0]).not.toHaveProperty('isFlatHinge');
      apply(600, [full]);
      expect(dispatchEvent).toHaveBeenCalledTimes(11);
      apply(600, []);
      applyNativeFoldLayout(null);
      expect(getAndroidFoldLayout()).toEqual({ viewport: null, regions: [] });
      expect(root.dataset.foldPosture).toBeUndefined();
      expect(properties.size).toBe(0);
      expect(dispatchEvent).toHaveBeenCalledTimes(12);
    } finally {
      applyNativeFoldLayout(null);
      vi.unstubAllGlobals();
    }
  });
});
