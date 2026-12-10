import { createContext, useCallback, useContext, useEffect, useId, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import { useDismissableLayer } from '@/mobile/back-stack';
import { useTranslation } from 'react-i18next';

const commandGlyph = {
  search: 'M16 16l4 4 M18 11a7 7 0 1 1-14 0 7 7 0 0 1 14 0',
  closeSearch: 'M6 6l12 12M18 6 6 18',
  sort: 'M4 6h10M4 12h7M4 18h4M18 5v14m-3-3 3 3 3-3',
  actions: 'M4 6h16M4 11h16M4 16h6m4 0h.01m3 0h.01m3 0h.01',
} as const;

/** P107 command glyphs; the launcher itself retains its three-dot mark. */
export function FloatingActionCommandIcon({ kind }: { kind: keyof typeof commandGlyph }) {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.7}
      strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={commandGlyph[kind]} />
    </svg>
  );
}

/** Common p102 launcher glyph, distinct from an inline row menu. */
export function FloatingActionsMoreIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden="true">
      <circle cx="5" cy="12" r="1" />
      <circle cx="12" cy="12" r="1" />
      <circle cx="19" cy="12" r="1" />
    </svg>
  );
}

function FloatingActionsCollapseIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden="true">
      <path d="M6 9l6 6 6-6" />
    </svg>
  );
}

export const FloatingActionDock = createContext<HTMLElement | null>(null);
/** Explicit completion for commands whose selection lives in a child portal. */
export type FloatingActionDismissHandler = () => HTMLButtonElement | void;
export const FloatingActionDismiss = createContext<FloatingActionDismissHandler | null>(null);

/** Only opted-in actions inside the panel close it; portaled choices stay independent. */
export function shouldCollapseFloatingActions(event: MouseEvent<HTMLDivElement>): boolean {
  if (event.defaultPrevented || !(event.target instanceof Element)) return false;
  const action = event.target.closest('button[data-collapse-floating-actions]:not(:disabled)');
  return action !== null && event.currentTarget.contains(action);
}

/** Keeps the original controls and state; only their presentation moves to the shell dock. */
export function FloatingActions({ children, direct, triggerLabel, triggerIcon, showCollapseIcon = false, onCollapse, suspended = false, focusFirstOnOpen = false, triggerRef }: {
  children?: ReactNode;
  direct?: ReactNode;
  triggerLabel?: string;
  triggerIcon?: ReactNode;
  showCollapseIcon?: boolean;
  onCollapse?: () => void;
  /** A child sheet keeps ownership of focus and hit testing until it closes. */
  suspended?: boolean;
  /** For an explicitly focused menu, move from its launcher into real commands. */
  focusFirstOnOpen?: boolean;
  /** An explicit page command outside the dock can return focus without collapsing it. */
  triggerRef?: RefObject<HTMLButtonElement | null>;
}) {
  const dock = useContext(FloatingActionDock);
  const { t } = useTranslation();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const internalToggle = useRef<HTMLButtonElement>(null);
  const toggle = triggerRef ?? internalToggle;
  const [open, setOpen] = useState(false);
  const focusMenu = useRef(false);
  const expanded = open && dock !== null && !suspended;
  const collapseRef = useRef(onCollapse);
  collapseRef.current = onCollapse;
  const collapse = useCallback(() => {
    setOpen(false);
    collapseRef.current?.();
  }, []);
  const dismiss = useCallback(() => {
    collapse();
    const launcher = toggle.current;
    launcher?.focus({ preventScroll: true });
    return launcher ?? undefined;
  }, [collapse, toggle]);
  useDismissableLayer(expanded && Boolean(dock?.parentElement?.classList.contains('m-dock')), () => { dismiss(); }, 'top', 'inline');

  useEffect(() => {
    if (!expanded || !focusMenu.current) return;
    focusMenu.current = false;
    let frame = 0;
    const until = performance.now() + 200;
    const focusFirst = () => {
      // Do not steal focus if the person has already moved into a command.
      if (document.activeElement !== toggle.current && document.activeElement !== document.body) return;
      const panel = root.current?.querySelector('.floating-actions-panel');
      if (!panel) return;
      if (getComputedStyle(panel).visibility !== 'visible') {
        if (performance.now() < until) frame = requestAnimationFrame(focusFirst);
        return;
      }
      const first = Array.from(panel.querySelectorAll<HTMLButtonElement>(
        'button:not(:disabled, [tabindex="-1"], [aria-disabled="true"])',
      )).find(button => button.getClientRects().length && !button.closest('[hidden], [inert]') &&
        getComputedStyle(button).visibility === 'visible');
      first?.focus({ preventScroll: true });
    };
    frame = requestAnimationFrame(focusFirst);
    return () => cancelAnimationFrame(frame);
  }, [expanded, toggle]);

  useEffect(() => {
    if (!expanded) return;
    let deferredTouch: { id: number; region: Element } | undefined;
    const outside = (target: EventTarget | null) => {
      if (!(target instanceof Element) || root.current?.contains(target)) return null;
      // A portalled menu or sheet gets first opportunity to handle dismissal.
      if (target.closest('dialog,[role="dialog"],[role="listbox"],[role="menu"]') ||
        root.current?.querySelector('[aria-expanded="true"]:not(.floating-actions-trigger,.m-toolbar-search-toggle)')) return null;
      return target;
    };
    const scrollRegion = (target: Element) =>
      target.closest('button, input, select, textarea, a, label, [role="button"], [contenteditable="true"]')
        ? null : target.closest('[data-node-search-reveal]');
    const onPointerDown = (event: PointerEvent) => {
      deferredTouch = undefined;
      const target = outside(event.target);
      if (!target) return;
      // In the opted-in results scroll region, a tap dismisses but a pan
      // cancels the pointer. Keep all other outside pointerdown behavior.
      const region = event.isPrimary && event.pointerType === 'touch' ? scrollRegion(target) : null;
      if (region) deferredTouch = { id: event.pointerId, region };
      else collapse();
    };
    const onPointerCancel = (event: PointerEvent) => {
      if (deferredTouch?.id === event.pointerId) deferredTouch = undefined;
    };
    const onClick = (event: globalThis.MouseEvent) => {
      if (!(event instanceof PointerEvent) || !event.isTrusted ||
          event.pointerType !== 'touch' || !deferredTouch || event.pointerId !== deferredTouch.id) return;
      const { region } = deferredTouch;
      deferredTouch = undefined;
      const target = outside(event.target);
      if (target && scrollRegion(target) === region) collapse();
    };
    document.addEventListener('pointerdown', onPointerDown);
    document.addEventListener('pointercancel', onPointerCancel);
    document.addEventListener('click', onClick);
    return () => {
      document.removeEventListener('pointerdown', onPointerDown);
      document.removeEventListener('pointercancel', onPointerCancel);
      document.removeEventListener('click', onClick);
    };
  }, [expanded, collapse]);

  if (!dock) return <>{direct ?? children}</>;
  if (direct) return createPortal(<div className="floating-actions">{direct}</div>, dock);

  const label = triggerLabel ?? t(expanded ? 'common.collapseActions' : 'common.expandActions');
  return createPortal(
    <div className="floating-actions" ref={root} onKeyDown={(event) => {
      if (event.key !== 'Escape' || !expanded || event.defaultPrevented) return;
      if (root.current?.querySelector('[aria-expanded="true"]:not(.floating-actions-trigger,.m-toolbar-search-toggle)')) return;
      event.stopPropagation();
      dismiss();
    }}>
      <button ref={toggle} type="button" className="floating-actions-trigger" aria-controls={id}
        aria-expanded={expanded} aria-label={label} data-tip={label} onClick={() => {
          if (expanded) { dismiss(); return; }
          focusMenu.current = focusFirstOnOpen;
          setOpen(true);
        }}>
        {expanded && showCollapseIcon ? <FloatingActionsCollapseIcon /> : triggerIcon ?? <FloatingActionsMoreIcon />}
      </button>
      <div id={id} className="floating-actions-panel" data-expanded={expanded} inert={!expanded}
        onClick={event => { if (shouldCollapseFloatingActions(event)) dismiss(); }}>
        <FloatingActionDismiss.Provider value={dismiss}>{children}</FloatingActionDismiss.Provider>
      </div>
    </div>,
    dock,
  );
}
