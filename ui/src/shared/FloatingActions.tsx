import { createContext, useCallback, useContext, useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { useDismissableLayer } from '@/mobile/back-stack';
import { useTranslation } from 'react-i18next';

export const FloatingActionDock = createContext<HTMLElement | null>(null);

/** Keeps the original controls and state; only their presentation moves to the shell dock. */
export function FloatingActions({ children, direct, triggerLabel, triggerIcon, onCollapse }: {
  children?: ReactNode;
  direct?: ReactNode;
  triggerLabel?: string;
  triggerIcon?: ReactNode;
  onCollapse?: () => void;
}) {
  const dock = useContext(FloatingActionDock);
  const { t } = useTranslation();
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const toggle = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const expanded = open && dock !== null;
  const collapseRef = useRef(onCollapse);
  collapseRef.current = onCollapse;
  const collapse = useCallback(() => {
    setOpen(false);
    collapseRef.current?.();
  }, []);
  const dismiss = useCallback(() => {
    collapse();
    toggle.current?.focus({ preventScroll: true });
  }, [collapse]);
  useDismissableLayer(expanded && Boolean(dock?.parentElement?.classList.contains('m-dock')), dismiss, 'top', 'inline');

  useEffect(() => {
    if (!expanded) return;
    const closeOutside = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Element) || root.current?.contains(target)) return;
      // Controls can portal a menu/sheet outside this panel; let that layer handle dismissal first.
      if (target.closest('dialog,[role="dialog"],[role="listbox"],[role="menu"]') ||
        root.current?.querySelector('[aria-expanded="true"]:not(.floating-actions-trigger,.m-toolbar-search-toggle)')) return;
      collapse();
    };
    document.addEventListener('pointerdown', closeOutside);
    return () => document.removeEventListener('pointerdown', closeOutside);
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
        aria-expanded={expanded} aria-label={label} data-tip={label} onClick={() => expanded ? dismiss() : setOpen(true)}>
        {triggerIcon ?? <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
          <circle cx="5" cy="12" r="1.5" /><circle cx="12" cy="12" r="1.5" /><circle cx="19" cy="12" r="1.5" />
        </svg>}
      </button>
      <div id={id} className="floating-actions-panel" data-expanded={expanded} inert={!expanded}>{children}</div>
    </div>,
    dock,
  );
}
