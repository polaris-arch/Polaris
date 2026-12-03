import { useLayoutEffect, useRef, type RefObject } from 'react';
import { topDismissableKey } from './back-stack';

const FOCUSABLE = 'button, a[href], input, select, textarea, summary, [tabindex]';
const focusLayers: { previous: HTMLElement | null }[] = [];

function isVisible(element: HTMLElement): boolean {
  return !element.closest('[aria-hidden="true"], [inert]') && element.getClientRects().length > 0
    && getComputedStyle(element).visibility === 'visible';
}

/** One focus implementation for body portals and nested screen sheets. Only the top layer traps focus. */
export function useSheetFocus(panel: RefObject<HTMLDivElement | null>, active: boolean, onClose: () => void, options?: {
  readonly restoreFocusTo?: RefObject<HTMLButtonElement | null>;
  readonly initialFocus?: string;
  readonly layerKey?: string;
}): void {
  const latest = useRef(onClose);
  latest.current = onClose;
  const restoreRef = options?.restoreFocusTo;
  const initialFocus = options?.initialFocus;
  const layerKey = options?.layerKey;
  useLayoutEffect(() => {
    if (!active || !panel.current) return;
    const root = panel.current;
    const previous = restoreRef?.current ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    const layer = { previous };
    focusLayers.push(layer);
    const topLayer = () => focusLayers[focusLayers.length - 1];
    // A form yields to a higher Back layer even when that layer has no focus hook.
    const isTop = (): boolean => topLayer() === layer && (layerKey === undefined || topDismissableKey() === layerKey);
    const locked = (): boolean => document.querySelector('[data-overlay="privacy-lock"]') !== null;
    const targets = (): HTMLElement[] => [...root.querySelectorAll<HTMLElement>(FOCUSABLE)]
      .filter(element => element.tabIndex >= 0 && !element.matches(':disabled') && isVisible(element));
    const first = (): HTMLElement => targets()[0] ?? root;
    // Grouped selectors reset their expanded groups after opening. Wait for that commit
    // before locating the selected option, so focus and reveal use the current group.
    const frame = requestAnimationFrame(() => {
      if (!isTop() || locked()) return;
      if (layerKey !== undefined && document.activeElement instanceof HTMLElement &&
        root.contains(document.activeElement) && isVisible(document.activeElement)) return;
      const candidate = initialFocus && (root.matches(initialFocus) ? root : root.querySelector<HTMLElement>(initialFocus));
      const initial = candidate && isVisible(candidate) && !candidate.matches(':disabled') ? candidate : null;
      (initial ?? first()).focus({ preventScroll: true });
      if (initial && initial !== root) initial.scrollIntoView({ block: 'nearest' });
    });
    const containFocus = (event: FocusEvent): void => {
      if (isTop() && !locked() && event.target instanceof Node && !root.contains(event.target)) first().focus({ preventScroll: true });
    };
    const keyboard = (event: KeyboardEvent): void => {
      if (!isTop() || locked()) return;
      if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); latest.current(); return; }
      if (event.key !== 'Tab' || event.altKey || event.ctrlKey || event.metaKey) return;
      const elements = targets();
      const head = elements[0];
      const tail = elements[elements.length - 1];
      const current = document.activeElement;
      if (!head || !elements.some(element => element === current) || current === (event.shiftKey ? head : tail)) {
        event.preventDefault();
        ((event.shiftKey ? tail : head) ?? root).focus();
      }
    };
    document.addEventListener('focusin', containFocus);
    // Close is ready in the commit, even before the deferred selected-row focus.
    // Capture only the top registered sheet, so Escape cannot reach its parent.
    document.addEventListener('keydown', keyboard, true);
    return () => {
      cancelAnimationFrame(frame);
      const top = topLayer() === layer;
      const index = focusLayers.indexOf(layer);
      // Discard can unmount both the form and its confirmation in the same commit.
      for (const above of focusLayers.slice(index + 1)) {
        if (root.contains(above.previous)) above.previous = layer.previous;
      }
      if (index >= 0) focusLayers.splice(index, 1);
      document.removeEventListener('focusin', containFocus);
      document.removeEventListener('keydown', keyboard, true);
      const previous = layer.previous;
      if (!top || !previous?.isConnected || locked()) return;
      if (!previous.closest('[data-ios-page-action-covered]')) {
        if (isVisible(previous)) previous.focus({ preventScroll: true });
        return;
      }
      // A covered Web trigger becomes visible after the navigation stack updates.
      const next = topLayer();
      const active = document.activeElement;
      if (active !== document.body && !root.contains(active)) return;
      requestAnimationFrame(() => {
        if (topLayer() !== next || locked() || document.hidden || !previous.isConnected ||
          previous.closest('[data-ios-page-action-covered], [data-ios-page-action-native]') ||
          !isVisible(previous)) return;
        if (document.activeElement === active || document.activeElement === document.body) previous.focus({ preventScroll: true });
      });
    };
  }, [active, panel, restoreRef, initialFocus, layerKey]);
}
