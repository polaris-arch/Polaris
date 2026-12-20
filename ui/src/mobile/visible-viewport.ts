import { useEffect } from 'react';
import { revealFocusedFormField } from './ios-layout';

const PROPERTIES = ['--m-vv-height', '--m-vv-width', '--m-vv-top', '--m-vv-left', '--m-vv-occluded-bottom', '--m-vv-shell-height'] as const;

/** IME can resize only the visual viewport. Publish geometry once, without changing focus or draft state. */
export function installMobileVisibleViewport(win: Window, root: HTMLElement): () => void {
  if (root.dataset?.mobileOs === 'ios') return () => {};
  const viewport = win.visualViewport;
  if (!viewport) return () => undefined;
  const previous = PROPERTIES.map((name) => ({
    name,
    value: root.style.getPropertyValue(name),
    priority: root.style.getPropertyPriority(name),
  }));
  const restore = (): void => {
    for (const { name, value, priority } of previous) {
      if (value) root.style.setProperty(name, value, priority);
      else root.style.removeProperty(name);
    }
  };
  const android = root.dataset?.mobileOs === 'android';
  let previousHeight = viewport.height;
  let frame = 0;
  const cancelReveal = (): void => {
    if (frame) win.cancelAnimationFrame(frame);
    frame = 0;
  };
  const publish = (): void => {
    const { height, width, offsetTop, offsetLeft, scale } = viewport;
    if (
      ![height, width, offsetTop, offsetLeft, scale].every(Number.isFinite) ||
      height <= 0 || width <= 0 || Math.abs(scale - 1) > 0.01
    ) {
      // Pinch zoom keeps the original layout; CSS percentages remain the fallback.
      cancelReveal();
      restore();
      return;
    }
    // Native --safe-b describes the layout viewport's gesture area. When IME
    // obscures its bottom, an overlay docked to the visual viewport must not
    // reserve that same area above the keyboard a second time.
    const visibleTop = Math.max(0, offsetTop);
    const layoutBottom = Number.isFinite(win.innerHeight) && win.innerHeight > 0
      ? win.innerHeight : visibleTop + height;
    const occludedBottom = Math.max(0, layoutBottom - (visibleTop + height));
    const values = [height, width, visibleTop, Math.max(0, offsetLeft), occludedBottom].map((value) => `${value}px`);
    // Keep the scrolling shell on the layout viewport when both heights
    // agree. Sheets and fold offsets still consume the exact pixel geometry.
    values.push(visibleTop === 0 && height === win.innerHeight ? '100%' : '');
    let changed = false;
    PROPERTIES.forEach((name, index) => {
      const value = values[index];
      if (root.style.getPropertyValue(name) === value) return;
      if (value) root.style.setProperty(name, value);
      else root.style.removeProperty(name);
      changed = true;
    });
    const shrinking = height < previousHeight - 1;
    previousHeight = height;
    if (!changed) return;
    cancelReveal();
    const focused = android ? win.document.activeElement : null;
    if (focused?.closest('.m-form-body') && (occludedBottom > 1 || shrinking)) {
      // Fold/sheet placement also coalesces their writes in a viewport frame.
      // Read the resulting scrollport in the next frame, not its old height.
      frame = win.requestAnimationFrame(() => {
        frame = win.requestAnimationFrame(() => {
          frame = 0;
          revealFocusedFormField(win, focused);
        });
      });
    }
  };
  viewport.addEventListener('resize', publish);
  viewport.addEventListener('scroll', publish);
  win.addEventListener('resize', publish);
  publish();
  return () => {
    viewport.removeEventListener('resize', publish);
    viewport.removeEventListener('scroll', publish);
    win.removeEventListener('resize', publish);
    cancelReveal();
    restore();
  };
}

export function useMobileVisibleViewport(): void {
  useEffect(() => installMobileVisibleViewport(window, document.documentElement), []);
}
