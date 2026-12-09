import { describe, expect, it } from 'vitest';
import { bookEditorLayout } from './book-editor-layout';
import type { ReservedRegion } from './ios-layout';

const view = { x: 14, y: 12, width: 972, height: 600 };
const vertical = (x: number, width: number, kind: ReservedRegion['kind'] = 'division'): ReservedRegion =>
  ({ kind, orientation: 'vertical', x, width, y: 0, height: 650 });

describe('book sheet tracks from the actual safe window', () => {
  it('clips both measured hinges but never places content in either one', () => {
    const cuts = [vertical(651, 12), vertical(323, 24), vertical(330, 12, 'occlusion')];
    const expected = [{ left: 14, right: 323 }, { left: 347, right: 651 }, { left: 663, right: 986 }];
    expect(bookEditorLayout(view, cuts)).toEqual({ panes: expected, painted: expected, obstructed: true });
  });

  it('keeps continuous glass one surface while honoring its logical split', () => {
    expect(bookEditorLayout(view, [vertical(460, 0)])).toEqual({
      panes: [{ left: 14, right: 460 }, { left: 460, right: 986 }],
      painted: [{ left: 14, right: 986 }], obstructed: false,
    });
  });

  it('retains a logical continuous lane beside a separate physical cut', () => {
    expect(bookEditorLayout(view, [vertical(335, 0), vertical(651, 12)])).toEqual({
      panes: [{ left: 14, right: 335 }, { left: 335, right: 651 }, { left: 663, right: 986 }],
      painted: [{ left: 14, right: 651 }, { left: 663, right: 986 }], obstructed: true,
    });
  });

  it('does not place a column in a narrow track, or synthesize more panes', () => {
    expect(bookEditorLayout(view, [vertical(220, 16), vertical(600, 16)])).toEqual({
      panes: [{ left: 236, right: 600 }, { left: 616, right: 986 }],
      painted: [{ left: 14, right: 220 }, { left: 236, right: 600 }, { left: 616, right: 986 }], obstructed: true,
    });
    expect(bookEditorLayout(view, [vertical(200, 8)])).toBeNull();
    expect(bookEditorLayout(view, [])).toBeNull();
    expect(bookEditorLayout(view, [vertical(460, 8), {
      kind: 'division', orientation: 'horizontal', x: 0, y: 320, width: 1000, height: 10,
    }])).toBeNull();
  });
});
