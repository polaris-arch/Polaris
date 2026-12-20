/** A picker in a pane-owned rule editor uses the same opener as a full book editor. */
export const BOOK_PICKER_EDITOR_OWNER = '.m-form-panel:is([data-book-editor-sheet], [data-book-opener-pane]:has(#mrf-name))';

/** A book-sheet activation expires after the opening commit. Using the real
 * tap also works when a WebView does not focus tapped buttons. */
export interface SheetTrigger {
  readonly anchor: HTMLElement;
  readonly x: number;
  readonly windowWidth: number;
}
let pending: { trigger: SheetTrigger; claimed?: HTMLElement } | undefined;

export function installSheetTriggerCapture(): () => void {
  let expiration = 0;
  const capture = (event: MouseEvent): void => {
    pending = undefined;
    const root = document.documentElement;
    if (root.dataset.foldPosture !== 'book' || !(event.target instanceof Element)) return;
    const anchor = event.target.closest<HTMLElement>('button,a[href],input,select,[role="button"],[role="combobox"],[role="option"]');
    if (!anchor || anchor.matches(':disabled,[aria-disabled="true"]') ||
        anchor.closest('nav,[hidden],[inert],[data-ios-page-action-native],[data-ios-page-action-covered]') ||
        !anchor.closest('.m-shell,[role="dialog"][aria-modal="true"]')) return;
    const { left, right, width } = anchor.getBoundingClientRect();
    if (!width) return;
    const x = event.detail > 0 && event.clientX >= left && event.clientX <= right ? event.clientX : left + width / 2;
    pending = { trigger: { anchor, x, windowWidth: root.clientWidth } };
    cancelAnimationFrame(expiration);
    expiration = requestAnimationFrame(() => { pending = undefined; });
  };
  document.addEventListener('click', capture, true);
  return () => {
    document.removeEventListener('click', capture, true);
    cancelAnimationFrame(expiration);
    pending = undefined;
  };
}

/** Async commands must keep the activation before the opening frame expires. */
export function snapshotSheetTrigger(): SheetTrigger | undefined {
  return pending?.claimed ? undefined : pending?.trigger;
}

export function claimSheetTrigger(panel: HTMLElement, explicit?: HTMLElement | null): SheetTrigger | undefined {
  const root = document.documentElement;
  if (root.dataset.foldPosture !== 'book' || !panel.closest('[role="dialog"][aria-modal="true"]')) return;
  if (pending && (!pending.claimed || pending.claimed === panel) &&
      (!explicit || explicit === pending.trigger.anchor || explicit.contains(pending.trigger.anchor))) {
    pending.claimed = panel;
    return pending.trigger;
  }
  // Explicit refs are established by the selector; don't substitute stale
  // document focus for native/global commands without an actual opener.
  if (!explicit?.isConnected || explicit.closest('nav,[hidden],[data-ios-page-action-native],[data-ios-page-action-covered]')) return;
  const { left, width } = explicit.getBoundingClientRect();
  if (width > 0) return { anchor: explicit, x: left + width / 2, windowWidth: root.clientWidth };
}

/** A concrete command may dismiss its opener while the following sheet keeps
 * the original click geometry. Only the first sheet of that opening claims
 * the surviving focus target; the reservation expires with the opening frame. */
type SheetFocusReturn = { readonly target: HTMLElement; readonly fallback?: HTMLElement };
let focusReturn: (SheetFocusReturn & { claimed?: HTMLElement }) | undefined;
export function reserveSheetFocusReturn(target: HTMLElement, fallback?: HTMLElement): void {
  const reservation = { target, fallback };
  focusReturn = reservation;
  requestAnimationFrame(() => { if (focusReturn === reservation) focusReturn = undefined; });
}
export function claimSheetFocusReturn(panel: HTMLElement): SheetFocusReturn | undefined {
  if (!focusReturn || (!focusReturn.target.isConnected && !focusReturn.fallback?.isConnected) ||
    (focusReturn.claimed && focusReturn.claimed !== panel)) return;
  focusReturn.claimed = panel;
  return focusReturn;
}
