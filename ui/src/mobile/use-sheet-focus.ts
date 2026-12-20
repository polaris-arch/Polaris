import { useLayoutEffect, useRef, type RefObject } from 'react';
import { subscribeLayers, topDismissableKey } from './back-stack';
import { installSheetMaterial } from './sheet-material';
import { claimSheetFocusReturn, claimSheetTrigger, type SheetTrigger } from './sheet-trigger';

const FOCUSABLE = 'button, a[href], input, select, textarea, summary, [tabindex]';
export const MOBILE_TOAST_HOST_ID = 'mobile-toast-host';
const focusLayers: { previous: HTMLElement | null; fallback?: HTMLElement; returnFromToast: () => void }[] = [];

export function returnFocusFromToast(): void {
  focusLayers[focusLayers.length - 1]?.returnFromToast();
}

function isVisible(element: HTMLElement): boolean {
  return !element.closest('[aria-hidden="true"], [inert]') && element.getClientRects().length > 0
    && getComputedStyle(element).visibility === 'visible';
}

/** One focus implementation for body portals and nested screen sheets. Only the top layer traps focus. */
export function useSheetFocus(panel: RefObject<HTMLDivElement | null>, active: boolean, onClose: () => void, options?: {
  readonly restoreFocusTo?: RefObject<HTMLButtonElement | null>;
  readonly fallbackFocusTo?: RefObject<HTMLElement | null>;
  readonly placementTrigger?: HTMLElement;
  readonly openingTrigger?: SheetTrigger;
  readonly initialFocus?: string;
  readonly layerKey?: string;
  readonly allowToast?: boolean;
}): void {
  const latest = useRef(onClose);
  latest.current = onClose;
  const restoreRef = options?.restoreFocusTo;
  const fallbackRef = options?.fallbackFocusTo;
  const placementTrigger = options?.placementTrigger;
  const openingTrigger = options?.openingTrigger;
  const initialFocus = options?.initialFocus;
  const layerKey = options?.layerKey;
  const allowToast = options?.allowToast;
  useLayoutEffect(() => {
    if (!active || !panel.current) return;
    const root = panel.current;
    const explicitTrigger = restoreRef?.current;
    const opening = openingTrigger ?? claimSheetTrigger(root, explicitTrigger);
    const focusReturn = !explicitTrigger ? claimSheetFocusReturn(root) : undefined;
    const previous = explicitTrigger ?? focusReturn?.target ?? opening?.anchor ??
      (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    const removeMaterial = installSheetMaterial(root, placementTrigger ?? explicitTrigger, opening, openingTrigger !== undefined);
    const layer = { previous, fallback: focusReturn?.fallback ?? fallbackRef?.current ?? undefined, returnFromToast };
    focusLayers.push(layer);
    const topLayer = () => focusLayers[focusLayers.length - 1];
    // A form yields to a higher Back layer even when that layer has no focus hook.
    const isTop = (): boolean => topLayer() === layer && (layerKey === undefined || topDismissableKey() === layerKey);
    const locked = (): boolean => document.querySelector('[data-overlay="privacy-lock"]') !== null;
    const toastHost = () => allowToast ? document.getElementById(MOBILE_TOAST_HOST_ID) : null;
    const targets = (container: HTMLElement = root): HTMLElement[] => [...container.querySelectorAll<HTMLElement>(FOCUSABLE)]
      .filter(element => element.tabIndex >= 0 && !element.matches(':disabled') && isVisible(element));
    const first = (): HTMLElement => targets()[0] ?? root;
    let lastInSheet: HTMLElement | null = null;
    let revealFrame = 0;
    const revealInsideSheet = (target: HTMLElement): void => {
      // scrollIntoView can also move the page beneath a screen-owned layer.
      for (let region = target.parentElement; region && root.contains(region); region = region.parentElement) {
        if (!/^(auto|scroll)$/.test(getComputedStyle(region).overflowY) || region.scrollHeight <= region.clientHeight) continue;
        const regionTop = region.getBoundingClientRect().top + region.clientTop;
        const heading = region.querySelector<HTMLElement>(region.hasAttribute('data-pinned-first-option')
          ? ':scope > :first-child' : ':scope > .m-sheet-heading');
        const stickyBottom = heading && !heading.contains(target) &&
          getComputedStyle(heading).position === 'sticky' ? heading.getBoundingClientRect().bottom : regionTop;
        const item = target.getBoundingClientRect();
        const bottom = regionTop + region.clientHeight;
        const top = stickyBottom < bottom ? Math.max(regionTop, stickyBottom) : regionTop;
        const delta = item.top < top ? item.top - top
          : item.bottom > bottom ? Math.min(item.top - top, item.bottom - bottom) : 0;
        if (delta && typeof region.scrollBy === 'function') region.scrollBy({ top: delta, behavior: 'instant' });
      }
    };
    function returnFromToast(): void {
      if (!isTop() || locked() || !toastHost()?.contains(document.activeElement)) return;
      const previousTarget = lastInSheet && root.contains(lastInSheet) &&
        isVisible(lastInSheet) && !lastInSheet.matches(':disabled') ? lastInSheet : first();
      previousTarget.focus({ preventScroll: true });
    }
    // The toast keeps its dock placement, but belongs to the active dialog for assistive technology.
    const dialog = allowToast ? root.closest('[aria-modal="true"]') : null;
    const updateToastOwner = (): void => {
      if (isTop()) dialog?.setAttribute('aria-owns', MOBILE_TOAST_HOST_ID);
      else dialog?.removeAttribute('aria-owns');
    };
    const unsubscribe = dialog ? subscribeLayers(updateToastOwner) : undefined;
    updateToastOwner();
    // Grouped selectors reset their expanded groups after opening. Wait for that commit
    // before locating the selected option, so focus and reveal use the current group.
    const frame = requestAnimationFrame(() => {
      if (!isTop() || locked()) return;
      if (layerKey !== undefined && document.activeElement instanceof HTMLElement &&
        root.contains(document.activeElement) && isVisible(document.activeElement)) return;
      const candidate = initialFocus && (root.matches(initialFocus) ? root : root.querySelector<HTMLElement>(initialFocus));
      const initial = candidate && isVisible(candidate) && !candidate.matches(':disabled') ? candidate : null;
      (initial ?? first()).focus({ preventScroll: true });
      if (initial && initial !== root) revealInsideSheet(initial);
    });
    const containFocus = (event: FocusEvent): void => {
      if (!isTop() || locked() || !(event.target instanceof Node)) return;
      if (!root.contains(event.target)) {
        if (!toastHost()?.contains(event.target)) first().focus({ preventScroll: true });
      } else if (event.target instanceof HTMLElement) {
        const target = event.target;
        lastInSheet = target;
        if (target.matches(':focus-visible')) {
          cancelAnimationFrame(revealFrame);
          // The browser's Tab scroll can run after focusin. Correct only the live layer.
          revealFrame = requestAnimationFrame(() => {
            if (isTop() && !locked() && document.activeElement === target) revealInsideSheet(target);
          });
        }
      }
    };
    const keyboard = (event: KeyboardEvent): void => {
      if (!isTop() || locked()) return;
      if (event.key === 'Escape') {
        if (event.isComposing || event.keyCode === 229) return;
        // Let the focused inline search clear itself before Escape can dismiss its sheet.
        if (event.target instanceof HTMLElement && root.contains(event.target) &&
            event.target.dataset.sheetEscape === 'local') return;
        event.preventDefault();
        event.stopPropagation();
        latest.current();
        return;
      }
      if (event.key !== 'Tab' || event.altKey || event.ctrlKey || event.metaKey) return;
      const toast = toastHost();
      const elements = toast ? targets().concat(targets(toast)) : targets();
      const head = elements[0];
      const tail = elements[elements.length - 1];
      const current = document.activeElement;
      const index = elements.findIndex(element => element === current);
      const next = elements[index + (event.shiftKey ? -1 : 1)];
      if (index < 0 || next === undefined || root.contains(next) !== root.contains(current)) {
        event.preventDefault();
        const target = (index < 0 ? undefined : next) ?? (event.shiftKey ? tail : head) ?? root;
        target.focus({ preventScroll: true });
        if (root.contains(target)) revealInsideSheet(target);
      }
    };
    document.addEventListener('focusin', containFocus);
    // Close is ready in the commit, even before the deferred selected-row focus.
    // Capture only the top registered sheet, so Escape cannot reach its parent.
    document.addEventListener('keydown', keyboard, true);
    return () => {
      cancelAnimationFrame(frame);
      cancelAnimationFrame(revealFrame);
      removeMaterial();
      const top = topLayer() === layer;
      const index = focusLayers.indexOf(layer);
      // Discard can unmount both the form and its confirmation in the same commit.
      for (const above of focusLayers.slice(index + 1)) {
        if (root.contains(above.previous)) {
          above.previous = layer.previous;
          above.fallback = layer.fallback;
        }
      }
      if (index >= 0) focusLayers.splice(index, 1);
      unsubscribe?.();
      dialog?.removeAttribute('aria-owns');
      document.removeEventListener('focusin', containFocus);
      document.removeEventListener('keydown', keyboard, true);
      const previous = layer.previous?.isConnected ? layer.previous : layer.fallback;
      if (!top || !previous?.isConnected || locked()) return;
      if (!previous.closest('[data-ios-page-action-covered]') && isVisible(previous)) {
        previous.focus({ preventScroll: true });
        if (document.activeElement === previous) return;
      }
      // Covered page or dock controls become visible after the layer unmounts.
      const next = topLayer();
      const active = document.activeElement;
      if (active !== document.body && !root.contains(active)) return;
      const mayRestore = (): boolean => topLayer() === next && !locked() && !document.hidden && previous.isConnected &&
        !previous.closest('[data-ios-page-action-covered], [data-ios-page-action-native]') &&
        (document.activeElement === active || document.activeElement === document.body);
      requestAnimationFrame(() => {
        if (!mayRestore()) return;
        if (isVisible(previous)) {
          previous.focus({ preventScroll: true });
          return;
        }
        // The expanded dock can still be hidden when React removes the sheet.
        const dock = previous.closest('.floating-actions-panel[data-expanded="true"]');
        if (!dock || previous.closest('[aria-hidden="true"], [inert]') ||
          !previous.getClientRects().length || getComputedStyle(previous).visibility !== 'hidden') return;
        const topKey = topDismissableKey();
        const wait = new AbortController();
        document.addEventListener('focusin', () => wait.abort(), { once: true, signal: wait.signal });
        const mayRestoreDock = (): boolean => !wait.signal.aborted && mayRestore() && topDismissableKey() === topKey &&
          previous.closest('.floating-actions-panel[data-expanded="true"]') === dock;
        requestAnimationFrame(() => {
          if (!mayRestoreDock()) { wait.abort(); return; }
          if (isVisible(previous)) {
            wait.abort();
            previous.focus({ preventScroll: true });
            return;
          }
          const visibility = dock.getAnimations().find(animation =>
            'transitionProperty' in animation && animation.transitionProperty === 'visibility');
          if (!visibility || previous.closest('[aria-hidden="true"], [inert]')) { wait.abort(); return; }
          // Settle this visibility transition only, never wait on opacity or a timer.
          void visibility.finished.then(() => {
            const restore = mayRestoreDock() && isVisible(previous);
            wait.abort();
            if (restore) previous.focus({ preventScroll: true });
          }, () => wait.abort());
        });
      });
    };
  }, [active, panel, restoreRef, fallbackRef, placementTrigger, openingTrigger, initialFocus, layerKey, allowToast]);
}
