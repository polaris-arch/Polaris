import { bookEditorLayout } from './book-editor-layout';
import { createBookFormFlow } from './book-editor-form-flow';
import { avoidReserved, FORM_TEXT_ENTRY, intersectsReserved, iosRegionsInCss, readIosViewport, type LayoutRect, type ReservedRegion } from './ios-layout';
import { installSheetMotion } from './sheet-motion';
import { BOOK_PICKER_EDITOR_OWNER, type SheetTrigger } from './sheet-trigger';

/** Measured vertical hinges are physical. A zero-width crease still informs
 * the book layout underneath, but isn't a hole in this card. */
export function bookTriggerPane(bounds: LayoutRect, regions: readonly ReservedRegion[], origin: number, includeLogicalDivisions = false): LayoutRect | null {
  if (!Number.isFinite(origin) || origin < bounds.x || origin > bounds.x + bounds.width) return null;
  const divisions = regions.filter(r => r.kind === 'division' && intersectsReserved(bounds, r));
  const isVertical = (r: ReservedRegion): boolean => r.orientation === 'vertical' ||
    (r.orientation !== 'horizontal' && r.height > r.width);
  if (divisions.some(r => !isVertical(r))) return null;
  const barriers = divisions.filter(r => includeLogicalDivisions || r.width > 0);
  if (!barriers.length || barriers.some(r => origin > r.x && origin < r.x + r.width)) return null;
  const left = Math.max(bounds.x, ...barriers.filter(r => r.x + r.width <= origin).map(r => r.x + r.width));
  const right = Math.min(bounds.x + bounds.width, ...barriers.filter(r => r.width > 0 ? r.x >= origin : r.x > origin).map(r => r.x));
  return right - left >= 48 ? { ...bounds, x: left, width: right - left } : null;
}

// Only the final short action families may reuse the ordinary landscape sheet.
const FLAT_BOOK_SHORT = [
  '.mn-sheet:has(.mn-sheet-body > .mn-sheet-row)',
  '.mr-sheet-scrim[data-rule-row-actions] > .mr-sheet',
  '.mr-sheet:has(> .mr-sheet-inline-actions)',
  '.m-form-panel:has(> .m-form-body > .m-form-choice > .m-form-choice-btn)',
  '.mc-sheet:has(> .mc-sheet-item.danger, > .mc-sheet-item[aria-haspopup="dialog"]):not(:has(> .m-sheet-heading .m-menu-back, > .mc-sheet-grp))',
].join(',');

/** An explicit zero-width vertical crease is still a book, but no physical
 * gap or other cut may occlude a short operation card. */
export function isClearBook(bounds: LayoutRect, regions: readonly ReservedRegion[]): boolean {
  const within = regions.filter(r => intersectsReserved(bounds, r));
  const divisions = within.filter(r => r.kind === 'division');
  return divisions.length > 0 && divisions.every(r => r.width === 0 && r.height > 0 && r.orientation !== 'horizontal')
    && !within.some(r => r.kind === 'occlusion' && r.width > 0 && r.height > 0);
}

/** Share full-window paint between the existing mobile sheets without changing hit handlers. */
export function installSheetMaterial(panel: HTMLElement, trigger?: HTMLElement | null, opening?: SheetTrigger, asynchronousOpening = false): () => void {
  const host = panel.parentElement;
  const backdrop = panel.matches('.h-sheet')
    ? panel.previousElementSibling?.matches('.h-scrim') ? panel.previousElementSibling : host?.querySelector(':scope > .h-scrim')
    : host?.matches('.mc-scrim, .mr-sheet-scrim, .m-select-layer') ? host
      : host?.querySelector(':scope > :is(.mn-sheet-scrim, .m-form-scrim)');
  if (!(backdrop instanceof HTMLElement)) return () => {};
  const scrim: HTMLElement = backdrop;
  const root = document.documentElement;
  const viewport = window.visualViewport;
  const view = document.querySelector<HTMLElement>('.m-screen-viewport');
  const modal = panel.closest('[role="dialog"][aria-modal="true"]');
  const form = panel.matches('.m-form-panel') && !host?.matches('.m-info-layer');
  const body = form ? panel.querySelector<HTMLElement>(':scope > .m-form-body') : null;
  const fields = body?.querySelectorAll<HTMLElement>(FORM_TEXT_ENTRY);
  // Decide for the life of this sheet, before focus can raise the system keyboard.
  const editing = fields && Array.from(fields).some(field =>
    field.closest('.m-form-panel') === panel && !field.closest('[hidden], [inert], [aria-hidden="true"]') &&
    field.getClientRects().length > 0 && getComputedStyle(field).visibility === 'visible');
  const localOwner = panel.closest<HTMLElement>('.m-screen-viewport');
  const absoluteOwner = host?.matches('.m-form-layer,.m-select-layer,.mr-sheet-scrim[data-book-editor-picker-layer]') ? host : null;
  // UIKit still owns its native tab carrier and reserved regions. A phone without a system side bar owns its rail.
  const webRail = (): HTMLElement | null =>
    root.hasAttribute('data-mobile-navigation-rail') &&
      (!root.hasAttribute('data-ios-native-bar') || window.__polarisIosViewport?.value.verticalBarSide === 'unspecified')
      ? document.querySelector<HTMLElement>('.m-shell[data-navigation="visible"] .m-nav') : null;
  const panelProps = new Set<string>();
  const panelPx = (name: string, value: number): void => {
    panelProps.add(name);
    const text = `${value}px`;
    if (panel.style.getPropertyValue(name) !== text) panel.style.setProperty(name, text);
  };
  const composer = body ? createBookFormFlow(panel, body, () => {
    if (!frame) frame = requestAnimationFrame(update);
  }) : null;
  const rows = new Set<HTMLElement>();
  function clearEditorRows(): void {
    for (const row of rows) row.style.removeProperty('--m-book-editor-column');
    rows.clear();
  }
  let editorHitBands: { left: number; right: number; painted: readonly { left: number; right: number }[] } | undefined;
  const ignorePhysicalHinge = (event: MouseEvent): void => {
    if (!editorHitBands || event.detail === 0) return;
    const { left, right, painted } = editorHitBands;
    if (event.clientX < left || event.clientX >= right ||
      painted.some(p => event.clientX >= p.left && event.clientX < p.right)) return;
    // A physical gap has no touches. Ignore synthetic pointer coordinates
    // there too, without disabling any real backdrop or accessibility action.
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  let pickerOpeningLayout: string | undefined;
  let frame = 0;
  const props = new Set<string>();
  const write = (name: string, value: string): void => {
    props.add(name);
    if (scrim.style.getPropertyValue(name) !== value) scrim.style.setProperty(name, value);
  };
  const px = (name: string, value: number): void => write(name, `${value}px`);
  function update(): void {
    frame = 0;
    const x = viewport?.offsetLeft ?? 0;
    const y = viewport?.offsetTop ?? 0;
    const w = viewport?.width ?? root.clientWidth;
    const h = viewport?.height ?? window.innerHeight;
    const nav = webRail();
    const tabletop = Boolean(modal && root.dataset.foldPosture === 'tabletop');
    const bottomRail = Boolean(!tabletop && nav && view);
    // This marker restores the resting rail layout. Publish it before reading the
    // sheet's containing block, otherwise the first frame uses the old origin.
    panel.toggleAttribute('data-bottom-rail-sheet', bottomRail);
    const side = root.dataset.mobileNavigationRail;
    const book = root.dataset.foldPosture === 'book';
    const guided = root.dataset.mobileOs === 'ios' && root.hasAttribute('data-ios-native-bar');
    const ios = root.dataset.mobileOs === 'ios';
    const source = ios ? window.__polarisIosViewport : window.__polarisAndroidViewport;
    const native = readIosViewport(source?.value);
    const groupedAnchor = panel.hasAttribute('data-book-trigger-picker') && trigger?.isConnected &&
      trigger.matches('.mr-sel-trigger[aria-haspopup="listbox"]') ? trigger : null;
    const settingsAnchor = panel.matches('.m-select-panel') && trigger?.isConnected &&
      trigger.matches('.m-setting-select[aria-haspopup="listbox"]') && !trigger.closest('[aria-modal="true"]') ? trigger : null;
    const pickerAnchor = groupedAnchor ?? settingsAnchor;
    const pickerLayout = pickerAnchor && JSON.stringify([root.clientWidth, root.dataset.foldPosture, side,
      native?.reservedRegions.filter(region => region.kind === 'division').map(region =>
        [region.orientation, region.x, region.width])]);
    if (pickerLayout) pickerOpeningLayout ??= pickerLayout;
    // UIKit's rail guide defines real side chrome, but does not distinguish a
    // compact standalone portrait window from a compact multitasking pane.
    const guidedPane = guided && native?.verticalBarLayout && native.verticalBarSide === side &&
      (book || (native.windowAspectRatio ?? native.width / native.height) <= 1);
    const paneOverlay = Boolean(modal && view && (side === 'left' || side === 'right') &&
      (guidedPane || (nav && (book || root.hasAttribute('data-android-multi-window')))));
    const css = getComputedStyle(root);
    const metric = (key: string): number => Number.parseFloat(css.getPropertyValue(key));
    const gap = metric('--sp-2') || 8;
    const scale = viewport?.scale ?? 1;
    const factor = native ? root.clientWidth / native.width / scale : 1;
    const inset = (edge: 'left' | 'right' | 'top' | 'bottom'): number => {
      const points = native?.[edge];
      return Math.max(0, points === undefined ? (metric('--safe-' + edge[0]) || 0) / scale : points * factor);
    };
    const nativeKeyboardBottom = ios ? metric('--ios-keyboard-visible-bottom') / scale : NaN;
    const bottom = Math.min(y + h, Number.isFinite(nativeKeyboardBottom) ? y + nativeKeyboardBottom : Infinity);
    const regions = native ? iosRegionsInCss(native, root.clientWidth, { x, y, width: w, height: h, scale }) : [];
    // Determine orientation from the allocated window, not the keyboard's shorter
    // visual viewport. A split window can be portrait on a landscape device.
    const aspect = native?.windowAspectRatio ?? (native ? native.width / native.height : root.clientWidth / root.clientHeight);
    const keyboard = (native?.keyboardVisibleBottom !== undefined && native.keyboardVisibleBottom < native.height - 1) ||
      (metric('--m-vv-occluded-bottom') || 0) > 1 || (scale === 1 && bottom < root.clientHeight - 1);
    const portrait = Boolean(modal && panel.matches('.m-form-panel') && !root.dataset.foldPosture && aspect <= 1);
    panel.toggleAttribute('data-portrait-form-sheet', portrait);
    if (portrait) {
      const visible = Math.max(0, bottom - y);
      const topInset = Math.max(0, inset('top') - y);
      const available = Math.max(0, visible - topInset);
      const existing = metric('--sp-3') || 12;
      const headroom = available < 48 + existing ? 0 : keyboard || visible < 320
        ? existing : Math.max(existing, Math.min(96, Math.max(56, visible * .14)));
      panelPx('--m-sheet-portrait-headroom', headroom);
      // The top safe strip is already visible under the scrim. Do not add it
      // a second time when an existing rail cap leaves enough headroom.
      panelPx('--m-sheet-portrait-cap', Math.max(0, visible - Math.max(topInset, headroom)));
    }
    // The Android side-rail split already reserves its single pane's dock
    // gap. Keep that cap for its text editor when the keyboard shortens it,
    // rather than stacking the generic .85 cap on the reduced viewport.
    const splitIme = keyboard && !ios && root.hasAttribute('data-android-multi-window') && paneOverlay;
    const landscapeEditor = Boolean(modal && editing && !host?.hasAttribute('data-compact') &&
      !root.dataset.foldPosture && aspect > 1 && (!keyboard || splitIme) && Math.abs(scale - 1) < .01);
    panel.toggleAttribute('data-landscape-form-sheet', landscapeEditor);
    const landscapeTop = !landscapeEditor ? y : splitIme
      ? Math.max(inset('top'), y) + gap
      : Math.max(inset('top'), y + (metric('--sp-3') || 12));
    if (landscapeEditor) panelPx('--m-sheet-landscape-cap', Math.max(0, bottom - landscapeTop));
    panel.toggleAttribute('data-tabletop-sheet', tabletop);
    if (tabletop) {
      const from = metric('--fold-start');
      const to = metric('--fold-end');
      const top = editing ? Math.max(y, inset('top')) : Math.max(y, to);
      const paneBottom = editing ? Math.min(bottom, from) : bottom;
      const left = Math.max(x, inset('left'));
      const right = Math.min(x + w, root.clientWidth - inset('right'));
      const bounds = { x: left, y: top, width: right - left, height: paneBottom - top };
      const headroom = metric('--sp-3') || 12;
      const available = avoidReserved(bounds, bounds, regions, { width: 48, height: 48 + headroom })?.available;
      const placed = !!available && Math.abs(available.y + available.height - paneBottom) < 1;
      panel.toggleAttribute('data-tabletop-sheet-occluded', !placed);
      panel.toggleAttribute('data-tabletop-sheet-editing', Boolean(editing));
      panel.toggleAttribute('data-tabletop-sheet-short', placed && !!available && available.height - headroom < 152);
      if (available && placed) {
        const owner = absoluteOwner ?? localOwner;
        const origin = owner?.getBoundingClientRect();
        const max = panel.matches('.m-form-panel') ? 720 : 640;
        const width = Math.min(max, available.width);
        panelPx('--m-sheet-rail-left', available.x + (available.width - width) / 2 - (origin?.left ?? 0) - (owner?.clientLeft ?? 0));
        panelPx('--m-sheet-rail-bottom', (origin ? origin.top + (owner?.clientTop ?? 0) + (owner?.clientHeight ?? origin.height) : root.clientHeight) - paneBottom);
        panelPx('--m-sheet-rail-width', width);
        panelPx('--m-sheet-rail-height', available.height - headroom);
        if (ios && !editing && form) {
          // The lower panel can remain visible while the upper form viewport is capped at the hinge.
          // Reserve only the piece of the physical gesture inset still visible below this panel.
          const fullHeight = native ? native.height * factor : root.clientHeight / scale;
          panelPx('--m-sheet-tabletop-safe-b', Math.max(0, inset('bottom') - Math.max(0, y + fullHeight - paneBottom)));
        }
      }
    } else {
      panel.removeAttribute('data-tabletop-sheet-occluded');
      panel.removeAttribute('data-tabletop-sheet-editing');
      panel.removeAttribute('data-tabletop-sheet-short');
    }
    const safeLeft = Math.max(x, inset('left'));
    const safeRight = Math.min(x + w, root.clientWidth - inset('right'));
    const bookTop = Math.max(y + (metric('--sp-3') || 12), inset('top'));
    const bookShell = book && !ios && root.dataset.mobileOs === 'android' && Math.abs(scale - 1) < .01;
    const bookLayout = bookShell ? bookEditorLayout({
      x: safeLeft, y: bookTop, width: safeRight - safeLeft, height: bottom - bookTop,
    }, regions) : null;
    const dnsBookForm = Boolean(bookLayout && !bookLayout.obstructed && body &&
      body.querySelector('#mdsf-name, #mdgf-name'));
    const rowEditor = book && !bookLayout?.obstructed && Boolean(
      body?.querySelector('#mnf-name') && opening?.anchor.matches('.mn-sheet-btn') ||
      body?.querySelector('#mrf-name') && opening?.anchor.matches(
        '[data-rule-row-actions] .mr-sheet-item, [data-conn-remove-row] > [data-conn-remove-action]:not(.danger)',
      )
    );
    const editor = Boolean(bookLayout && body && modal && editing && !host?.hasAttribute('data-compact')
      && !dnsBookForm && !rowEditor && bottom - bookTop >= 112);
    const bookTrigger = trigger?.isConnected && trigger.closest('[data-book-editor-sheet]');
    const pickerFromEditor = Boolean(bookLayout && panel.matches('.m-select-panel,.mr-sheet')
      && trigger?.isConnected && trigger.closest(BOOK_PICKER_EDITOR_OWNER));
    const confirmFromEditor = Boolean(bookLayout && modal && form && host?.hasAttribute('data-compact') && bookTrigger);
    panel.toggleAttribute('data-book-editor-sheet', editor);
    panel.toggleAttribute('data-book-editor-picker', pickerFromEditor);
    panel.toggleAttribute('data-book-editor-confirm', confirmFromEditor);
    let panePlaced = false;
    let openerPanePlaced = false;
    let clearPolicyPanePlaced = false;
    const clearBook = bookShell && !!modal &&
      isClearBook({ x: safeLeft, y, width: safeRight - safeLeft, height: bottom - y }, regions);
    const opener = opening?.anchor;
    const rowOwnedSheet = Boolean(opener && (
      panel.matches('.mn-sheet') && opener.matches('.mn-row-more') ||
      panel.matches('.mc-sheet') && opener.matches('.mc-row-more') ||
      panel.matches('.mr-sheet') && (opener.matches('.rc-reference-info') ||
        host?.hasAttribute('data-rule-row-actions') && opener.matches('.m-row-more'))
    ));
    const flatBookShort = clearBook && !!nav && !rowOwnedSheet && panel.matches(FLAT_BOOK_SHORT);
    let flatShortPlaced = false;
    editorHitBands = undefined;
    if (editor && bookLayout && body) {
      const { panes, painted, obstructed } = bookLayout;
      const railBox = nav?.getBoundingClientRect();
      const railMid = railBox?.width ? railBox.x + railBox.width / 2
        : side === 'right' || (!side && css.direction === 'rtl') ? safeRight : safeLeft;
      const distance = (pane: (typeof panes)[number]) => Math.max(pane.left - railMid, railMid - pane.right, 0);
      const lead = panes.reduce((near, pane) => distance(pane) < distance(near) ? pane : near);
      const inset = (Number.parseFloat(getComputedStyle(panel).paddingLeft) || 16) + panel.clientLeft;
      const origin = absoluteOwner?.getBoundingClientRect();
      const width = safeRight - safeLeft;
      const height = Math.min(900, bottom - bookTop);
      panelPx('--m-sheet-rail-left', safeLeft - (origin?.left ?? 0));
      panelPx('--m-sheet-rail-bottom', (origin?.bottom ?? window.innerHeight) - bottom);
      panelPx('--m-sheet-rail-width', width);
      panelPx('--m-sheet-rail-height', height);
      panelPx('--m-book-editor-anchor-inset', lead.left - safeLeft);
      panelPx('--m-book-editor-anchor-width', lead.right - lead.left - 2 * inset);
      // Split only the painted surface; the scrim remains whole-window and
      // catches taps in every hole, not a duplicated dialog or control.
      if (obstructed) editorHitBands = { left: safeLeft, right: safeRight, painted };
      const clip = obstructed ? `polygon(evenodd,${painted.map(({ left, right }) => {
        const a = left - safeLeft, b = right - safeLeft;
        return `0 0,${a}px 0,${b}px 0,${b}px 100%,${a}px 100%,${a}px 0,0 0`;
      }).join(',')})` : 'none';
      if (panel.style.getPropertyValue('--m-book-editor-clip') !== clip) panel.style.setProperty('--m-book-editor-clip', clip);
      panelProps.add('--m-book-editor-clip');

      // Physical tracks are mirrored for inline reading order in RTL. Each
      // spacer has an explicit grid track but never receives a live element.
      const rtl = css.direction === 'rtl';
      const logical = rtl ? [...panes].reverse().map(p => ({ left: safeRight - p.right, right: safeRight - p.left }))
        : panes.map(p => ({ left: p.left - safeLeft, right: p.right - safeLeft }));
      let edge = inset;
      const tracks: number[] = [];
      const columns = logical.map(({ left, right }, index) => {
        const before = logical[index - 1], after = logical[index + 1];
        const start = left + (before && Math.abs(before.right - left) < .01 ? gap / 2 : inset);
        const end = right - (after && Math.abs(after.left - right) < .01 ? gap / 2 : inset);
        const span = start - edge;
        if (span > 0) tracks.push(span);
        tracks.push(end - start);
        edge = end;
        return tracks.length;
      });
      const leadColumn = columns[rtl ? panes.length - 1 - panes.indexOf(lead) : panes.indexOf(lead)];
      const tail = width - inset - edge;
      if (tail > 0) tracks.push(tail);
      const template = tracks.map(px => `${px}px`).join(' ');
      if (panel.style.getPropertyValue('--m-book-editor-tracks') !== template) panel.style.setProperty('--m-book-editor-tracks', template);
      panelProps.add('--m-book-editor-tracks');
      const setTrack = (name: string, col: number): void => {
        panelProps.add(name);
        if (panel.style.getPropertyValue(name) !== String(col)) panel.style.setProperty(name, String(col));
      };
      setTrack('--m-book-editor-first-track', columns[0]!);
      setTrack('--m-book-editor-last-track', columns[columns.length - 1]!);
      const foot = panel.querySelector(':scope > .m-form-foot');
      const commands = foot?.querySelectorAll(':scope > button.m-form-btn');
      const outer = Math.min(logical[0]!.right - logical[0]!.left, logical[logical.length - 1]!.right - logical[logical.length - 1]!.left);
      panel.toggleAttribute('data-book-editor-split-footer', commands?.length === 2 &&
        commands[1]?.matches('.primary') && outer - 2 * inset >= 108 && !keyboard);
      panel.toggleAttribute('data-book-editor-continuous', !obstructed);
      let column = 0;
      const active = new Set<HTMLElement>();
      for (const row of body.children) {
        if (!(row instanceof HTMLElement) || row.hidden || getComputedStyle(row).display === 'none') continue;
        const wide = !obstructed && row.matches('.m-form-row') && !!row.querySelector('textarea, input[id$="-name"], [data-book-editor-wide], [aria-haspopup="listbox"]');
        const notice = row.matches('.m-form-notice,.m-form-hint');
        const next = wide ? '1 / -1' : String(notice ? leadColumn : columns[column % columns.length]);
        column = wide || notice ? 0 : column + 1;
        if (row.style.getPropertyValue('--m-book-editor-column') !== next) row.style.setProperty('--m-book-editor-column', next);
        active.add(row);
      }
      for (const row of rows) if (!active.has(row)) row.style.removeProperty('--m-book-editor-column');
      rows.clear();
      for (const row of active) rows.add(row);
      composer?.update([...active], logical, columns, tracks, inset, !obstructed, width);
      panePlaced = true;
    } else {
      if (rows.size) clearEditorRows();
      composer?.clear();
      panel.removeAttribute('data-book-editor-split-footer');
      panel.removeAttribute('data-book-editor-continuous');
    }
    if ((pickerFromEditor || confirmFromEditor) && bookLayout && trigger && absoluteOwner) {
      const field = trigger.getBoundingClientRect();
      const middle = field.left + field.width / 2;
      const span = pickerFromEditor && !bookLayout.obstructed && bookLayout.panes.filter(pane => field.left < pane.right && field.right > pane.left).length > 1;
      const pane = span ? { left: safeLeft, right: safeRight }
        : bookLayout.panes.find(p => middle >= p.left && middle <= p.right);
      if (pane) {
        if (bookLayout.obstructed) editorHitBands = { left: safeLeft, right: safeRight, painted: bookLayout.painted };
        const origin = absoluteOwner.getBoundingClientRect();
        panelPx('--m-sheet-rail-left', pane.left - origin.left);
        panelPx('--m-sheet-rail-bottom', origin.bottom - bottom);
        panelPx('--m-sheet-rail-width', pane.right - pane.left);
        panelPx('--m-sheet-rail-height', bottom - bookTop);
        panePlaced = true;
      }
    }
    panel.toggleAttribute('data-book-editor-picker', pickerFromEditor && panePlaced);
    panel.toggleAttribute('data-book-editor-confirm', confirmFromEditor && panePlaced);
    if (!tabletop && !panePlaced && paneOverlay && !flatBookShort) {
      const start = Number.isFinite(metric('--fold-book-start')) ? metric('--fold-book-start') : metric('--fold-start');
      const end = Number.isFinite(metric('--fold-book-end')) ? metric('--fold-book-end') : metric('--fold-end');
      // The per-app picker owns the clear fold's full width. A zero-width
      // crease is not a physical separation, but the other pane cards keep
      // their existing behavior (including category and real-hinge pickers).
      const clearPolicy = clearBook && !root.hasAttribute('data-android-multi-window') &&
        panel.hasAttribute('data-app-policy-row-sheet');
      const divided = book && !clearPolicy && Number.isFinite(start) && Number.isFinite(end);
      // The pane owns the full safe width; only true system or hinge edges
      // limit the painted surface, not a decorative gap.
      const l = Math.max(x, inset('left'), divided && side === 'right' ? end : 0);
      const r = Math.min(x + w, root.clientWidth - inset('right'), divided && side === 'left' ? start : Infinity);
      const top = Math.max(y, inset('top'));
      const baseline = { x: l, y: top, width: r - l, height: bottom - top };
      const usable = { x: safeLeft, y: top, width: safeRight - safeLeft, height: bottom - top };
      // An independent picker belongs to the pane of its field even when
      // the Android book crease is continuous glass, not a physical gap.
      const groupedTrigger = groupedAnchor || (panel.hasAttribute('data-book-trigger-picker') &&
        opening?.anchor.matches('.mr-sel-trigger[aria-haspopup="listbox"]'));
      const logicalPickerPane = clearBook && !pickerFromEditor && (panel.matches('.m-select-panel') || groupedTrigger);
      // A compact information card belongs to its actual trigger's pane.
      const logicalInfoPane = clearBook && !ios && host?.matches('.m-info-layer[data-compact]') &&
        opening?.anchor.matches('.m-info-trigger');
      // Backup confirmation is a short settings-detail card. Use the actual
      // Restore activation, not the navigation pane, on a clear book.
      const logicalBackupConfirmPane = clearBook && form && host?.hasAttribute('data-compact') &&
        opening?.anchor.matches('.ms-detail [data-setting="backup-import-actions"] button.m-settings-btn.primary');
      // The original tap owns the first book layout. If the pane topology changes,
      // use the still-mounted field instead of projecting a tap from a different window.
      const livePicker = pickerAnchor && !pickerAnchor.closest('[hidden], [aria-hidden="true"], :disabled, [aria-disabled="true"]') &&
        (pickerLayout !== pickerOpeningLayout || Boolean(settingsAnchor && !opening));
      const movedField = livePicker ? pickerAnchor.getBoundingClientRect() : null;
      const originX = movedField?.width ? movedField.left + movedField.width / 2
        : opening && opening.windowWidth > 0 ? opening.x * root.clientWidth / opening.windowWidth : NaN;
      const local = book && Math.abs(scale - 1) < .01
        ? bookTriggerPane(usable, regions, originX, (ios && asynchronousOpening) || Boolean(logicalPickerPane) || logicalInfoPane ||
          logicalBackupConfirmPane || dnsBookForm || rowEditor || rowOwnedSheet || Boolean(settingsAnchor)) : null;
      // Native obstacles remain authoritative. Don't move a bottom sheet
      // across a physical division or detach it to clear an obstruction.
      const obstacles = local ? regions.filter(r => r.kind !== 'division' || r.width > 0) : regions;
      const best = local && avoidReserved(local, local, obstacles, { width: 48, height: 48 })?.available;
      const anchored = best && Math.abs(best.y + best.height - bottom) < 1;
      const paneObstacles = clearPolicy ? regions.filter(region => region.kind !== 'division') : regions;
      const available = anchored ? best : avoidReserved(baseline, baseline, paneObstacles, { width: 48, height: 48 })?.available;
      if (available && Math.abs(available.y + available.height - bottom) < 1) {
        const layer = host?.matches('.m-form-layer, .m-select-layer') ? host : null;
        const origin = (layer ?? panel.closest('.m-screen-viewport'))?.getBoundingClientRect();
        panelPx('--m-sheet-rail-left', available.x - (origin?.left ?? 0));
        panelPx('--m-sheet-rail-bottom', (origin?.bottom ?? window.innerHeight) - bottom);
        panelPx('--m-sheet-rail-width', available.width);
        panelPx('--m-sheet-rail-height', Math.max(0, landscapeEditor
          ? bottom - Math.max(available.y, landscapeTop) : available.height - gap));
        panePlaced = true;
        openerPanePlaced = !!anchored;
        clearPolicyPanePlaced = clearPolicy;
      }
    }
    panel.toggleAttribute('data-book-opener-pane', openerPanePlaced);
    panel.toggleAttribute('data-book-clear-policy-sheet', clearPolicyPanePlaced);
    panel.toggleAttribute('data-pane-sheet-overlay', panePlaced && !editor && !panel.hasAttribute('data-book-editor-picker') && !panel.hasAttribute('data-book-editor-confirm'));
    if (!tabletop && !panePlaced && nav && view) {
      const rail = nav.getBoundingClientRect();
      const bounds = view.getBoundingClientRect();
      const lead = rail.left + rail.width / 2 < root.clientWidth / 2;
      const foldLeft = parseFloat(css.getPropertyValue('--fold-start'));
      const foldRight = parseFloat(css.getPropertyValue('--fold-end'));
      const divided = root.dataset.foldPosture === 'book' && Number.isFinite(foldLeft) && foldRight > foldLeft;
      const l = Math.max(x, bounds.left, lead ? rail.right : divided ? foldRight : 0) + gap;
      const r = Math.min(x + w, bounds.right, lead ? divided ? foldLeft : root.clientWidth : rail.left) - gap;
      // The card paints through the window edge. Its controls keep the safe gap inside.
      const usable = Math.floor(r - l);
      if (usable > 0 && bottom > bounds.top) {
        flatShortPlaced = flatBookShort;
        const origin = panel.closest('.m-screen-viewport')?.getBoundingClientRect();
        const connection = panel.matches('.mc-sheet');
        const maxWidth = parseFloat(css.getPropertyValue(connection
          ? '--mobile-rail-log-sheet-max-width' : '--mobile-rail-sheet-max-width')) || (connection ? 600 : 640);
        const width = Math.min(maxWidth, usable);
        // Centered on the window, or on its half of an open book, and only then kept off the rail.
        const middle = divided ? (l + r) / 2 : x + w / 2;
        panelPx('--m-sheet-rail-left', Math.round(Math.max(l, Math.min(r - width, middle - width / 2)) - (origin?.left ?? 0)));
        const offset = (origin?.bottom ?? window.innerHeight) - bottom;
        panelPx('--m-sheet-rail-bottom', offset);
        panelPx('--m-sheet-rail-width', width);
        panelPx('--m-sheet-rail-height', Math.max(0,
          bottom - Math.max(landscapeTop, bounds.top) - (landscapeEditor ? 0 : gap)));
      } else panel.removeAttribute('data-bottom-rail-sheet');
    }
    panel.toggleAttribute('data-book-flat-short-sheet', flatShortPlaced);
    const a = scrim.getBoundingClientRect();
    const b = panel.getBoundingClientRect();
    const restingBottom = b.bottom - (parseFloat(getComputedStyle(panel).translate?.split(' ')[1]) || 0); // while it rises
    const left = a.left + scrim.clientLeft;
    const top = a.top + scrim.clientTop;
    px('--m-sheet-mask-x', x - left);
    px('--m-sheet-mask-y', y - top);
    px('--m-sheet-mask-w', w);
    px('--m-sheet-mask-h', h);
    const footGap = y + h - restingBottom;
    const safe = parseFloat(getComputedStyle(root).getPropertyValue('--m-overlay-safe-b')) || 0;
    // Do not fill below a centered sheet or bridge an unused fold region.
    const extend = !tabletop && !panePlaced && footGap > 0 && footGap <= Math.max(32, safe + 16);
    px('--m-sheet-foot-x', b.left - left);
    px('--m-sheet-foot-y', restingBottom - top);
    px('--m-sheet-foot-w', extend ? b.width : 0);
    px('--m-sheet-foot-h', extend ? footGap : 0);
    if (extend) write('--m-sheet-foot-face', getComputedStyle(panel).backgroundColor);
    scrim.setAttribute('data-full-window-scrim', '');
  }
  const queue = (): void => { if (!frame) frame = requestAnimationFrame(update); };
  update();
  const leave = installSheetMotion(panel, scrim);
  scrim.addEventListener('click', ignorePhysicalHinge, true);
  const observer = typeof ResizeObserver === 'function' ? new ResizeObserver(queue) : undefined;
  for (const el of [root, panel, scrim, view, webRail()]) if (el) observer?.observe(el);
  const content = body ? new MutationObserver(queue) : null;
  if (body) content?.observe(body, { childList: true, subtree: true });
  const theme = new MutationObserver(queue);
  theme.observe(root, { attributes: true, attributeFilter: ['data-theme', 'data-mobile-navigation-rail', 'data-fold-posture', 'data-fold-book-multi', 'data-ios-native-bar', 'data-android-multi-window', 'dir'] });
  let previousVisualBottom = (viewport?.offsetTop ?? 0) + (viewport?.height ?? window.innerHeight);
  let disposed = false;
  const resizeViewport = (): void => {
    const layoutBottom = window.innerHeight;
    const bottom = (viewport?.offsetTop ?? 0) + (viewport?.height ?? layoutBottom);
    const keyboardRestored = previousVisualBottom < layoutBottom - 1 && bottom >= layoutBottom - 1;
    previousVisualBottom = bottom;
    if (keyboardRestored && viewport?.scale === 1 && root.dataset.mobileOs === 'android' &&
        form && editing && panel.hasAttribute('data-portrait-form-sheet') &&
        !root.hasAttribute('data-mobile-navigation-rail') && !root.hasAttribute('data-android-multi-window') &&
        !host?.hasAttribute('data-compact') && !panel.hasAttribute('data-ios-reserved-adjusted')) {
      // The viewport publishes the expanded host synchronously. Reconcile the
      // portrait cap after those listeners, before yielding a frame with old height.
      queueMicrotask(() => {
        if (disposed) return;
        cancelAnimationFrame(frame);
        update();
      });
      return;
    }
    queue();
  };
  viewport?.addEventListener('resize', resizeViewport);
  viewport?.addEventListener('scroll', queue);
  const windowEvents = ['resize', 'polaris-fold-layout-change', 'polaris-ios-viewport-change', 'polaris-android-viewport-change'];
  for (const event of windowEvents) window.addEventListener(event, queue);
  return () => {
    leave();
    disposed = true;
    cancelAnimationFrame(frame);
    observer?.disconnect();
    content?.disconnect();
    clearEditorRows();
    composer?.dispose();
    scrim.removeEventListener('click', ignorePhysicalHinge, true);
    theme.disconnect();
    viewport?.removeEventListener('resize', resizeViewport);
    viewport?.removeEventListener('scroll', queue);
    for (const event of windowEvents) window.removeEventListener(event, queue);
    scrim.removeAttribute('data-full-window-scrim');
    panel.removeAttribute('data-bottom-rail-sheet');
    panel.removeAttribute('data-pane-sheet-overlay');
    for (const name of ['data-book-editor-sheet', 'data-book-editor-picker', 'data-book-opener-pane', 'data-book-clear-policy-sheet', 'data-book-flat-short-sheet', 'data-book-editor-confirm', 'data-book-editor-split-footer', 'data-book-editor-continuous', 'data-portrait-form-sheet', 'data-landscape-form-sheet', 'data-tabletop-sheet', 'data-tabletop-sheet-occluded', 'data-tabletop-sheet-editing', 'data-tabletop-sheet-short']) panel.removeAttribute(name);
    for (const prop of panelProps) panel.style.removeProperty(prop);
    for (const prop of props) scrim.style.removeProperty(prop);
  };
}
