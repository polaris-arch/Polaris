import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';

/** Rows before the first measurement. */
export const FIRST_ROWS = 24;

// Server rendering has no layout; React warns about layout effects there.
const useIsomorphicLayoutEffect = typeof window === 'undefined' ? useEffect : useLayoutEffect;

function openingRange(index: number) {
  const start = Math.max(0, index - FIRST_ROWS / 2);
  return { start, end: start + FIRST_ROWS, above: 0, below: 0 };
}

/**
 * Renders the rows of a long list within one screen of the visible part, so its cost does not grow
 * with the number of rows. Padding on the list stands in for the others, at the height they had
 * when last rendered, or the average height until then.
 *
 * The rows must be the last children of the list, which must be inside an element matching
 * `scroller`. Rows come and go in blocks of whole lines.
 */
export function useRowWindow(list: RefObject<HTMLElement | null>, scrollerSelector: string, rows: readonly unknown[], columns: number, initialRow = -1) {
  const total = rows.length;
  const size = columns * Math.ceil(6 / columns);
  const blocks = Math.ceil(total / size);
  const positioned = useRef(false);
  const [range, setRange] = useState(() => openingRange(initialRow));
  const [width, setWidth] = useState(0);
  const last = Math.min(Math.ceil(range.end / size), blocks);
  const first = Math.min(Math.floor(range.start / size), Math.max(0, last - 1));
  const start = first * size;
  const end = Math.min(total, last * size);

  const measured = useRef({ columns, width, heights: [] as number[], line: 0, first: 0, last: 0, row: 0, top: 0 }).current;
  const linesOf = useCallback((block: number) => Math.ceil(Math.min(size, total - block * size) / columns), [size, total, columns]);
  const height = useCallback((block: number) => measured.heights[block] ?? measured.line * linesOf(block), [measured, linesOf]);
  const heightOf = useCallback((from: number, to: number) => {
    let sum = 0;
    for (let block = from; block < to; block++) sum += height(block);
    return sum;
  }, [height]);
  const find = useCallback(() => {
    const element = list.current;
    const scroller = element?.closest<HTMLElement>(scrollerSelector);
    if (!element || !scroller?.clientHeight) return;
    return { element, scroller, top: scroller.getBoundingClientRect().top - element.getBoundingClientRect().top };
  }, [list, scrollerSelector]);

  /** Choose the rows for the current scroll position. */
  const place = useCallback(() => {
    const found = find();
    if (!found || !measured.line || !blocks) return;
    const { element, top, scroller: { clientHeight: screen } } = found;
    const at = (position: number) => {
      let block = 0;
      let offset = 0;
      while (block < blocks - 1 && offset + height(block) <= position) offset += height(block++);
      return { block, offset };
    };
    const seen = at(top);
    // At a new width the rows have moved but their heights are still the old ones.
    if (element.clientWidth === measured.width) {
      measured.top = Math.max(0, top);
      measured.row = top <= 0 ? 0 : (seen.block + (top - seen.offset) / height(seen.block)) * size;
    }
    const covers = (margin: number) => first <= at(top - margin).block && last > at(top + screen + margin).block;
    const exceeds = first < at(top - 2 * screen).block || last > at(top + 3 * screen).block + 1;
    // Rendering other rows can change the height of a line. Moving only when half the margin is
    // used up keeps that from moving the rows back and forth.
    const [from, to] = covers(screen / 2) && !exceeds ? [first, last]
      : [at(top - screen).block, at(top + 2 * screen).block + 1];
    const next = { start: from * size, end: to * size, above: heightOf(0, from), below: heightOf(to, blocks) };
    setRange(current => current.start === next.start && current.end === next.end &&
      current.above === next.above && current.below === next.below ? current : next);
  }, [find, measured, blocks, size, height, heightOf, first, last]);

  useIsomorphicLayoutEffect(() => {
    const found = find();
    if (!found || end <= start) return;
    // Render the target before scrolling, even when configuration arrives after mount.
    // Estimating a jump and then centering in a second effect can queue conflicting
    // windows when the browser clamps scrollTop while replacing the old rows.
    const opening = !positioned.current && initialRow >= 0 && initialRow < total;
    if (opening && (initialRow < start || initialRow >= end)) {
      setRange(openingRange(initialRow));
      return;
    }
    const { element, scroller } = found;
    const rewrapped = measured.columns !== columns || measured.width !== element.clientWidth;
    if (rewrapped) Object.assign(measured, { columns, width: element.clientWidth, heights: [] });
    const children = element.children;
    const row = (index: number) => children[children.length - end + index]!;
    const top = (index: number) => row(index).getBoundingClientRect().top;
    for (let block = first; block < last; block++) {
      const next = (block + 1) * size;
      if (next < end) measured.heights[block] = top(next) - top(block * size);
      else if (next >= total) {
        measured.heights[block] = element.lastElementChild!.getBoundingClientRect().bottom - top(block * size);
      }
    }
    // Averaged over everything measured so far: the rendered part alone would change the estimate,
    // and so the choice of rows, each time that choice changes. The end of the list has no gap
    // after it, so it counts only when there is nothing else.
    let sum = 0;
    let lines = 0;
    measured.heights.forEach((value, block) => {
      if (block >= blocks - 1 && blocks > 1) return;
      sum += value;
      lines += linesOf(block);
    });
    if (lines > 0) measured.line = sum / lines;
    element.style.paddingTop = `${heightOf(0, first)}px`;
    element.style.paddingBottom = `${heightOf(last, blocks)}px`;
    // The row at the top of the screen stays there when the estimate of what is above it changes, or
    // the width. The list may have scrolled on since its place was noted, except at a new width.
    const block = Math.min(Math.floor(measured.row / size), blocks - 1);
    const shift = measured.row && heightOf(0, block) + height(block) * (measured.row / size - block)
      - (rewrapped ? find()!.top : measured.top);
    if (opening) {
      positioned.current = true;
      const target = row(initialRow).getBoundingClientRect();
      scroller.scrollTop += target.top - scroller.getBoundingClientRect().top - scroller.clientTop
        - (scroller.clientHeight - target.height) / 2;
    } else if (Math.abs(shift) > 0.01) scroller.scrollBy({ top: shift, behavior: 'instant' });
    // Rows are there before they scroll into view, except after a jump or a very fast fling.
    if (measured.last && !rewrapped && !matchMedia('(prefers-reduced-motion: reduce)').matches) {
      const view = scroller.getBoundingClientRect();
      for (let index = start; index < end; index++) {
        const at = Math.floor(index / size);
        if (at >= measured.first && at < measured.last) continue;
        const box = row(index).getBoundingClientRect();
        if (box.bottom > view.top && box.top < view.bottom) {
          row(index).animate([{ opacity: 0 }, { opacity: 1 }], { duration: 140, easing: 'ease-out' });
        }
      }
    }
    Object.assign(measured, { first, last });
    place();
  }, [find, measured, rows, initialRow, total, blocks, size, columns, width, first, last, start, end, linesOf, height, heightOf, place]);

  useEffect(() => {
    const scroller = list.current?.closest<HTMLElement>(scrollerSelector);
    if (!scroller) return;
    scroller.addEventListener('scroll', place, { passive: true });
    const observer = new ResizeObserver(() => {
      setWidth(list.current?.clientWidth ?? 0);
      place();
    });
    observer.observe(scroller);
    if (list.current) observer.observe(list.current);
    return () => {
      scroller.removeEventListener('scroll', place);
      observer.disconnect();
    };
  }, [list, scrollerSelector, place]);

  /** Scroll to a row that is not rendered. It is rendered by the next commit. */
  const reveal = useCallback((row: number) => {
    const found = find();
    if (!found) return;
    found.scroller.scrollBy({ top: heightOf(0, Math.floor(row / size)) - found.top - found.scroller.clientHeight / 2, behavior: 'instant' });
    place();
  }, [find, heightOf, size, place]);

  // Set together with the rows it stands in for: a layout between the two would let the browser
  // correct the scroll position for rows that only seem to be gone.
  const style = total ? { paddingTop: range.above, paddingBottom: range.below } : undefined;
  return { start, end, style, reveal };
}
