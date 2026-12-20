import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useDismissableLayer } from './back-stack';
import { FloatingActionDismiss, shouldCollapseFloatingActions } from '@/shared/FloatingActions';

export function IosPageActions({ page, action = 'commands', label, fallback, children, onCollapse }: {
  page: 'home-routing' | 'nodes' | 'dns' | 'apps' | 'resources';
  action?: 'commands' | 'routing';
  label?: string;
  fallback?: ReactNode;
  children: ReactNode;
  onCollapse?: () => void;
}) {
  const { t } = useTranslation();
  const slot = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const id = useId();
  const [owner, setOwner] = useState<'fallback' | 'native' | 'suspended'>('fallback');
  const [open, setOpen] = useState(false);
  const resumeFocus = useRef<HTMLButtonElement | null>(null);
  useEffect(() => {
    const element = slot.current;
    if (!element) return;
    const read = () => {
      if (element.hasAttribute('data-ios-page-action-suspended')) {
        // A picker renders its dialog into a portal, but its lifetime still
        // belongs to this command panel while UIKit hides the root launcher.
        resumeFocus.current ??= panel.current?.querySelector<HTMLButtonElement>(
          'button[role="combobox"][aria-expanded="true"]',
        ) ?? null;
        setOwner('suspended');
      } else if (element.hasAttribute('data-ios-page-action-native')) {
        setOwner('native');
      } else {
        resumeFocus.current = null;
        setOwner('fallback');
        setOpen(false);
      }
    };
    const observer = new MutationObserver(read);
    observer.observe(element, {
      attributes: true, attributeFilter: ['data-ios-page-action-native', 'data-ios-page-action-suspended'],
    });
    read();
    return () => observer.disconnect();
  }, [page]);

  const expanded = owner === 'native' && open;
  useEffect(() => {
    if (!expanded) return;
    const target = resumeFocus.current;
    resumeFocus.current = null;
    if (!target) return;
    const frame = requestAnimationFrame(() => {
      if (document.activeElement === document.body && !document.hidden &&
          slot.current?.hasAttribute('data-ios-page-action-native') &&
          target.isConnected && !target.disabled && !target.closest('[inert], [hidden], [aria-hidden="true"]') &&
          target.getClientRects().length > 0 && getComputedStyle(target).visibility === 'visible') {
        target.focus({ preventScroll: true });
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [expanded]);
  const collapseRef = useRef(onCollapse);
  collapseRef.current = onCollapse;
  const collapse = useCallback(() => {
    resumeFocus.current = null;
    setOpen(false);
    collapseRef.current?.();
  }, []);
  useDismissableLayer(expanded, collapse, 'top', 'inline');
  useEffect(() => {
    if (!expanded) return;
    // Like a system menu, the press that dismisses the panel does not also press the page.
    const outside = (event: MouseEvent) => {
      const target = event.target;
      if (!(target instanceof Element) || panel.current?.contains(target) || slot.current?.contains(target) ||
          target.closest('dialog,[role="dialog"],[role="listbox"],[role="menu"]') ||
          panel.current?.querySelector('[aria-expanded="true"]:not(.m-toolbar-search-toggle)')) return;
      if (event.type === 'click') {
        event.preventDefault();
        event.stopPropagation();
      }
      collapse();
    };
    document.addEventListener('click', outside, true);
    document.addEventListener('pointercancel', outside); // a scroll
    window.addEventListener('polaris:ios-outside-press', collapse); // beside the web view
    return () => {
      document.removeEventListener('click', outside, true);
      document.removeEventListener('pointercancel', outside);
      window.removeEventListener('polaris:ios-outside-press', collapse);
    };
  }, [expanded, collapse]);

  return <>
    <div ref={slot} className="m-native-commands-bridge" data-ios-page-actions="" data-ios-page-id={page}>
      <button tabIndex={-1} type="button" data-ios-page-action={action}
        aria-label={label ?? t('common.expandActions')} aria-controls={owner === 'fallback' ? undefined : id} aria-expanded={expanded}
        onClick={() => expanded ? collapse() : setOpen(true)} />
    </div>
    {owner === 'fallback' && fallback}
    {owner !== 'fallback' && <div ref={panel} id={id} className="floating-actions-panel m-native-commands-panel"
      data-expanded={expanded} inert={!expanded} hidden={owner === 'suspended'}
      onClick={event => { if (shouldCollapseFloatingActions(event)) collapse(); }} onKeyDown={event => {
        if (event.key !== 'Escape' || event.defaultPrevented || panel.current?.querySelector('[aria-expanded="true"]:not(.m-toolbar-search-toggle)')) return;
        event.stopPropagation();
        collapse();
      }}><FloatingActionDismiss.Provider value={collapse}>{children}</FloatingActionDismiss.Provider></div>}
  </>;
}
