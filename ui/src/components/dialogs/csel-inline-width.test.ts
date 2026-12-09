import { describe, expect, it } from 'vitest';
import { cselFieldHorizontalBounds, computeCselPosition, getCselAside } from './csel-logic';

const vp = { width: 980, height: 760 };
const form = { left: 239, top: 100, width: 502, height: 540 };
describe('ordinary inline select width', () => {
  it('shares both edges with a full-width field in both directions', () => {
    const trigger = { left: 239, top: 124, bottom: 161, width: 502 };
    for (const rtl of [false, true]) {
      const p = computeCselPosition(trigger, 300, vp, trigger.width, form, rtl, true);
      expect([p.left, p.width]).toEqual([239, 502]);
      expect(p.usable).toBe(true);
    }
  });
  it('clips only to the real viewport edge and keeps vertical fitting', () => {
    const trigger = { left: 700, top: 602, bottom: 639, width: 300 };
    const clippedForm = { ...form, left: 690, width: 310 };
    expect(cselFieldHorizontalBounds(clippedForm, vp.width)).toEqual({ left: 690, right: 972, width: 282 });
    const p = computeCselPosition(trigger, 300, vp, trigger.width, clippedForm, false, true);
    expect([p.left, p.width, p.flipped]).toEqual([690, 282, true]);
    expect(p.top + p.maxHeight).toBeLessThanOrEqual(clippedForm.top + clippedForm.height - 8);
  });
  it('does not change the existing independent/side popup geometry', () => {
    const trigger = { left: 239, top: 124, bottom: 161, width: 502 };
    expect(computeCselPosition(trigger, 300, vp, 320, form)).toMatchObject({ left: 247, width: 320 });
    expect(getCselAside({ left: 650, top: 200 }, form)).toMatchObject({ left: 435, top: 200 });
  });
});
