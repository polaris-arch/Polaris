import { intersectsReserved, type LayoutRect, type ReservedRegion } from './ios-layout';

interface Track { left: number; right: number }
export interface BookEditorLayout {
  readonly panes: readonly Track[];
  readonly painted: readonly Track[];
  readonly obstructed: boolean;
}

/** A zero-width native division can define two reading lanes without hiding
 * the shared surface. Only measured positive obstructions cut paint/input. */
export function bookEditorLayout(window: LayoutRect, regions: readonly ReservedRegion[]): BookEditorLayout | null {
  const left = window.x;
  const right = left + window.width;
  if (!Number.isFinite(left) || !Number.isFinite(right) || window.width <= 0 || window.height <= 0) return null;
  const vertical = (r: ReservedRegion) => r.orientation === 'vertical' ||
    (r.orientation !== 'horizontal' && r.height > r.width);
  const intersecting = regions.filter(region => intersectsReserved(window, region));
  if (!intersecting.some(r => r.kind === 'division' && vertical(r)) ||
    intersecting.some(r => !vertical(r))) return null;
  const cuts = intersecting
    .map(r => ({ left: Math.max(left, r.x), right: Math.min(right, r.x + r.width) }))
    .filter(cut => cut.right >= cut.left)
    .sort((a, b) => a.left - b.left || a.right - b.right);
  function remaining(blocks: readonly Track[]): Track[] {
    const tracks: Track[] = [];
    let start = left;
    for (const cut of blocks) {
      if (cut.left > start) tracks.push({ left: start, right: cut.left });
      start = Math.max(cut.right, start);
    }
    if (right > start) tracks.push({ left: start, right });
    return tracks;
  }
  const painted = remaining(cuts.filter(cut => cut.right > cut.left));
  const panes = remaining(cuts).filter(pane => pane.right - pane.left >= 245);
  return panes.length >= 2 ? { panes, painted, obstructed: painted.length > 1 || painted[0]?.left !== left
    || painted[0]?.right !== right } : null;
}
