import { describe, expect, it } from 'vitest';
import { bookTriggerPane, isClearBook } from './sheet-material';
import type { ReservedRegion } from './ios-layout';

const bounds = { x: 12, y: 15, width: 1048, height: 680 };
const hinge = (x: number, width: number): ReservedRegion =>
  ({ kind: 'division', orientation: 'vertical', x, width, y: 0, height: 800 });

describe('single-sheet book panes', () => {
  it('chooses the measured left, middle or right pane and respects safe outer edges', () => {
    const hinges = [hinge(747, 18), hinge(445, 15)];
    expect(bookTriggerPane(bounds, hinges, 100)).toEqual({ ...bounds, width: 433 });
    expect(bookTriggerPane(bounds, hinges, 500)).toEqual({ ...bounds, x: 460, width: 287 });
    expect(bookTriggerPane(bounds, hinges, 835)).toEqual({ ...bounds, x: 765, width: 295 });
    expect(bookTriggerPane(bounds, hinges, 750)).toBeNull();
    expect(bookTriggerPane(bounds, hinges, 5)).toBeNull();
  });

  it('keeps the existing path for continuous glass, horizontal hinges and unsafe panes', () => {
    expect(bookTriggerPane(bounds, [hinge(445, 0)], 700)).toBeNull();
    expect(bookTriggerPane(bounds, [hinge(445, 0)], 328, true)).toEqual({ ...bounds, width: 433 });
    expect(bookTriggerPane(bounds, [hinge(445, 0)], 445, true)).toEqual({ ...bounds, x: 445, width: 615 });
    expect(bookTriggerPane(bounds, [hinge(445, 15), {
      kind: 'division', orientation: 'horizontal', x: 0, width: 1070, y: 320, height: 16,
    }], 700)).toBeNull();
    expect(bookTriggerPane(bounds, [hinge(45, 10)], 36)).toBeNull();
    expect(bookTriggerPane(bounds, [hinge(445, 0), hinge(747, 18)], 700)).toEqual({ ...bounds, width: 735 });
  });
});

describe('book short actions on continuous glass', () => {
  it('requires actual zero-width divisions and rejects real cuts', () => {
    expect(isClearBook(bounds, [hinge(450, 0)])).toBe(true);
    expect(isClearBook(bounds, [hinge(430, 0), hinge(750, 0)])).toBe(true);
    expect(isClearBook(bounds, [])).toBe(false);
    expect(isClearBook(bounds, [hinge(450, 0), hinge(750, 12)])).toBe(false);
    expect(isClearBook(bounds, [hinge(450, 0), { ...hinge(750, 12), kind: 'occlusion' }])).toBe(false);
    expect(isClearBook(bounds, [hinge(450, 0), {
      kind: 'division', orientation: 'horizontal', x: 0, width: 1080, y: 320, height: 0,
    }])).toBe(false);
  });
});
