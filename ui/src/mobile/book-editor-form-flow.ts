/** One body, one scroll position and DOM order, even when field tracks have
 * independent heights. Existing measured track spans are the source of width. */
export function createBookFormFlow(panel: HTMLElement, body: HTMLElement, schedule: () => void) {
  const rows = new Set<HTMLElement>();
  const resize = typeof ResizeObserver === 'function' ? new ResizeObserver(schedule) : null;
  const css = (e: HTMLElement, key: string, value: number) => {
    const px = `${value}px`;
    if (e.style.getPropertyValue(key) !== px) e.style.setProperty(key, px);
  };
  const clearRow = (row: HTMLElement): void => {
    resize?.unobserve(row);
    row.removeAttribute('data-book-field-row');
    for (const key of ['x', 'y', 'width']) row.style.removeProperty(`--m-book-field-${key}`);
  };
  const clear = (): void => {
    for (const row of rows) clearRow(row);
    rows.clear();
    panel.removeAttribute('data-book-field-composed');
    body.style.removeProperty('--m-book-field-end');
  };
  function update(parts: readonly HTMLElement[], logical: readonly Span[], columns: readonly number[],
    tracks: readonly number[], inset: number, unobstructed: boolean, width: number): void {
    let options = false;
    const protocol = parts.some(row => row.querySelector('#mnf-name'));
    const taskPlan = parts.map(row => {
      const id = row.dataset.formGroup;
      if ((id && !/:(?:basic|identity)$/.test(id)) || row.matches('.m-form-switch')) options = true;
      const withIdentity = (protocol && id?.endsWith(':advanced')) || id?.endsWith(':rule:test');
      return { row, options: options && !withIdentity };
    });
    const secondary = taskPlan.filter(x => x.options).length;
    const taskGroups = parts.length >= 4 && secondary > 0 && secondary < parts.length;
    const independent = panel.dataset.bookFieldFlow === 'independent';
    if (!parts.length || (!taskGroups && !independent)) { clear(); return; }
    const active = new Set(parts);
    for (const row of rows) if (!active.has(row)) clearRow(row);
    const first = logical[0]!, last = logical[logical.length - 1]!;
    const physicalWidth = body.clientWidth;
    let bounds: readonly Span[];
    let plan: readonly Placement[];
    if (taskGroups) {
      const gap = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--sp-5')) || 20;
      const continuousPair = unobstructed && logical.length === 2;
      bounds = [
        continuousPair ? { left: 0, right: first.right - gap / 2 } : first,
        continuousPair ? { left: first.right + gap / 2, right: width } : last,
      ].map(p => ({ left: Math.max(0, p.left), right: Math.min(physicalWidth, p.right - 2 * inset) }));
      plan = taskPlan.map(({ row, options: tail }) => ({ row, lane: tail ? 1 : 0 }));
    } else {
      const offsets: number[] = [0];
      for (const track of tracks) offsets.push(offsets[offsets.length - 1]! + track);
      bounds = columns.map(index => ({ left: offsets[index - 1]!, right: Math.min(physicalWidth, offsets[index]!) }));
      plan = parts.map(row => {
        const track = row.style.getPropertyValue('--m-book-editor-column');
        return { row, lane: track === '1 / -1' ? null : columns.indexOf(Number(track)) };
      });
      if (plan.some(p => p.lane !== null && p.lane < 0)) { clear(); return; }
    }
    panel.toggleAttribute('data-book-field-composed', true);
    const bodyStyle = getComputedStyle(body);
    const top = parseFloat(bodyStyle.paddingTop) || 0;
    const bottom = parseFloat(bodyStyle.paddingBottom) || 0;
    const gap = parseFloat(bodyStyle.rowGap) || 12;
    const next = bounds.map(() => top);
    for (const { row, lane } of plan) {
      const span = lane === null ? { left: 0, right: physicalWidth } : bounds[lane]!;
      if (!rows.has(row)) resize?.observe(row);
      row.toggleAttribute('data-book-field-row', true);
      css(row, '--m-book-field-x', span.left);
      css(row, '--m-book-field-width', Math.max(0, span.right - span.left));
    }
    for (const { row, lane } of plan) {
      const y = lane === null ? Math.max(...next) : next[lane]!;
      css(row, '--m-book-field-y', y);
      const after = y + row.getBoundingClientRect().height + gap;
      if (lane === null) next.fill(after);
      else next[lane] = after;
    }
    css(body, '--m-book-field-end', Math.max(...next) - gap + bottom - 1);
    rows.clear();
    for (const row of active) rows.add(row);
  }
  return { update, clear, dispose: () => { resize?.disconnect(); clear(); } };
}

interface Span { readonly left: number; readonly right: number }
interface Placement { readonly row: HTMLElement; readonly lane: number | null }
