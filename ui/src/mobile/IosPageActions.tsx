import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useDismissableLayer } from './back-stack';

export function IosPageActions({ page, fallback, children }: {
  page: 'nodes' | 'dns' | 'apps' | 'resources';
  fallback: ReactNode;
  children: ReactNode;
}) {
  const { t } = useTranslation();
  const slot = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const id = useId();
  const [accepted, setAccepted] = useState(false);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const element = slot.current;
    if (!element) return;
    const read = () => {
      const native = element.hasAttribute('data-ios-page-action-native');
      setAccepted(native);
      if (!native) setOpen(false);
    };
    const observer = new MutationObserver(read);
    observer.observe(element, { attributes: true, attributeFilter: ['data-ios-page-action-native'] });
    read();
    return () => observer.disconnect();
  }, [page]);

  const expanded = accepted && open;
  useDismissableLayer(expanded, () => setOpen(false), 'top', 'inline');
  useEffect(() => {
    if (!expanded) return;
    const outside = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Element) || panel.current?.contains(target) ||
          target.closest('dialog,[role="dialog"],[role="listbox"],[role="menu"]') ||
          panel.current?.querySelector('[aria-expanded="true"]')) return;
      setOpen(false);
    };
    document.addEventListener('pointerdown', outside);
    return () => document.removeEventListener('pointerdown', outside);
  }, [expanded]);

  return <>
    <div ref={slot} className="m-native-commands-bridge" data-ios-page-actions="" data-ios-page-id={page}>
      <button tabIndex={-1} type="button" data-ios-page-action="commands"
        aria-label={t('common.expandActions')} aria-controls={id} aria-expanded={expanded}
        onClick={() => setOpen(value => !value)} />
    </div>
    {!accepted && fallback}
    {accepted && <div ref={panel} id={id} className="floating-actions-panel m-native-commands-panel"
      data-expanded={expanded} inert={!expanded} onKeyDown={event => {
        if (event.key !== 'Escape' || event.defaultPrevented || panel.current?.querySelector('[aria-expanded="true"]')) return;
        event.stopPropagation();
        setOpen(false);
      }}>{children}</div>}
  </>;
}
