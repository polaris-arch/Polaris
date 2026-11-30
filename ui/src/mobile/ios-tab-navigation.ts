import { useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';
import { resolveTheme, type ThemeInput } from '@/components/layout/theme-state';
import { appApi } from '@/ipc/api/system';
import { DESTINATIONS, type DestinationId } from './destinations';

const INTENT = 'polaris:ios-tab-navigation-intent';
const UNAVAILABLE = 'polaris:ios-tab-navigation-unavailable';
const VIEWPORT = 'polaris-ios-viewport-change';
const DIALOG = '[role="dialog"]:not([hidden]), dialog[open]';
const DIALOG_CANDIDATE = '[role="dialog"], dialog';

function currentDocumentId(): string | null {
  return window.__polarisIosViewport?.documentId || null;
}

function readiness(): 'waiting' | 'blocked' | 'ready' {
  if (document.documentElement.dataset.mobileOs !== 'ios') return 'waiting';
  const frame = window.__polarisIosViewport?.value;
  if (!frame || !Number.isFinite(frame.height) || frame.height <= 0) return 'waiting';
  const keyboard = frame.keyboardVisibleBottom;
  return document.hidden || (keyboard !== undefined && keyboard < frame.height - 1) ? 'blocked' : 'ready';
}

function subscribeReadiness(update: () => void): () => void {
  if (document.documentElement.dataset.mobileOs !== 'ios') return () => {};
  window.addEventListener(VIEWPORT, update);
  document.addEventListener('visibilitychange', update);
  return () => {
    window.removeEventListener(VIEWPORT, update);
    document.removeEventListener('visibilitychange', update);
  };
}

function changesDialog({ type, target, attributeName, oldValue, addedNodes, removedNodes }: MutationRecord): boolean {
  if (type === 'attributes') {
    return (attributeName === 'role' && oldValue === 'dialog') ||
      (target instanceof Element && target.matches(DIALOG_CANDIDATE));
  }
  for (const nodes of [addedNodes, removedNodes]) {
    for (const node of nodes) {
      if (node instanceof Element && (node.matches(DIALOG_CANDIDATE) || node.querySelector(DIALOG_CANDIDATE))) return true;
    }
  }
  return false;
}

/** Coordinate UIKit tab presentation and the WebView's iOS appearance. */
export function useIosTabNavigation(
  selected: DestinationId,
  visible: boolean,
  select: (id: DestinationId) => void,
  uiTheme: ThemeInput['uiTheme'],
): boolean {
  const { t } = useTranslation();
  const items = useMemo(() => DESTINATIONS.map(({ id, labelKey }) => ({ id, title: t(labelKey) })), [t]);
  const ready = useSyncExternalStore(subscribeReadiness, readiness, () => 'waiting');
  const documentId = useSyncExternalStore(subscribeReadiness, currentDocumentId, () => null);
  const [owner, setOwner] = useState<'web' | 'native' | 'unavailable'>('web');
  const [dialogOpen, setDialogOpen] = useState(false);
  const desired = useRef({ items, selected, visible, select });
  desired.current = { items, selected, visible, select };
  const started = useRef<string | null>(null);
  const lost = useRef(false);
  const acceptsIntent = useRef(false);
  const needsRelease = useRef(false);
  const pending = useRef<Promise<void>>(Promise.resolve());

  useLayoutEffect(() => {
    const root = document.documentElement;
    if (root.dataset.mobileOs !== 'ios' || uiTheme === undefined) return;
    const pageColor = document.head.querySelector<HTMLMetaElement>('meta[name="theme-color"]') ??
      document.head.appendChild(document.createElement('meta'));
    if (!pageColor.name) pageColor.name = 'theme-color';
    const media = uiTheme === 'system' ? window.matchMedia('(prefers-color-scheme: dark)') : undefined;
    const apply = (): void => {
      const theme = resolveTheme({ uiTheme, seed: undefined, systemDark: media?.matches ?? false });
      if (root.dataset.theme !== theme) root.dataset.theme = theme;
      const background = getComputedStyle(document.body).backgroundColor;
      if (pageColor.content !== background) pageColor.content = background;
    };
    apply();
    if (!media) return;
    media.addEventListener('change', apply);
    return () => media.removeEventListener('change', apply);
  }, [uiTheme]);

  useLayoutEffect(() => {
    if (document.documentElement.dataset.mobileOs !== 'ios') return;
    const readDialog = () => setDialogOpen(document.querySelector(DIALOG) !== null);
    const observer = new MutationObserver(records => {
      if (records.some(changesDialog)) readDialog();
    });
    observer.observe(document.body, {
      subtree: true, childList: true, attributeOldValue: true, attributeFilter: ['hidden', 'open', 'role'],
    });
    readDialog();
    const onIntent = (event: Event): void => {
      const { visible, select } = desired.current;
      if (!acceptsIntent.current || lost.current || !visible || started.current !== currentDocumentId() ||
          readiness() !== 'ready' || document.querySelector(DIALOG)) return;
      const id = (event as CustomEvent<{ id?: unknown }>).detail?.id;
      const destination = DESTINATIONS.find(item => item.id === id);
      if (destination) select(destination.id);
    };
    const onUnavailable = (): void => {
      acceptsIntent.current = false;
      lost.current = true;
      setOwner('unavailable');
    };
    window.addEventListener(INTENT, onIntent);
    window.addEventListener(UNAVAILABLE, onUnavailable);
    return () => {
      acceptsIntent.current = false;
      observer.disconnect();
      window.removeEventListener(INTENT, onIntent);
      window.removeEventListener(UNAVAILABLE, onUnavailable);
      const documentId = started.current;
      if (!documentId || lost.current) return;
      const { items, selected } = desired.current;
      pending.current = pending.current.then(async () => {
        if (currentDocumentId() !== documentId) return;
        await appApi.setTabNavigation({ documentId, items, selected, visible: false, uiTheme: 'system' }).catch(() => {});
      });
    };
  }, []);

  useLayoutEffect(() => {
    const readyToShow = ready === 'ready' && !dialogOpen;
    if (!documentId || owner === 'unavailable' || ready === 'waiting' ||
        (owner === 'web' && (!readyToShow || uiTheme === undefined))) return;
    let superseded = false;
    // Acquire hidden first. The Web buttons are removed in the commit before UIKit becomes interactive.
    const show = owner === 'native' && visible && readyToShow;
    if (!show || needsRelease.current) acceptsIntent.current = false;
    const isCurrentDocument = () => !lost.current && currentDocumentId() === documentId;
    const canPublish = () => !superseded && isCurrentDocument();
    pending.current = pending.current.then(async () => {
      if (!canPublish()) return;
      started.current = documentId;
      const request = {
        documentId, items, selected,
        uiTheme: uiTheme ?? 'system',
        visible: show && readiness() === 'ready' && !document.querySelector(DIALOG),
      };
      const giveBackToWeb = (): void => {
        if (!canPublish()) return;
        lost.current = true;
        acceptsIntent.current = false;
        setOwner('unavailable');
      };
      const hideBeforeGiveBack = async (): Promise<void> => {
        const result = await appApi.setTabNavigation({ ...request, visible: false }).catch(() => null);
        if (typeof result?.managed === 'boolean') giveBackToWeb();
      };
      if (needsRelease.current) {
        await hideBeforeGiveBack();
        return;
      }
      const result = await appApi.setTabNavigation(request).catch(() => null);
      if (typeof result?.managed === 'boolean') {
        if (!canPublish()) return;
        if (result.managed) {
          acceptsIntent.current = request.visible;
          setOwner('native');
        } else {
          giveBackToWeb();
        }
        return;
      }
      if (!isCurrentDocument()) return;
      acceptsIntent.current = false;
      if (owner === 'web') {
        giveBackToWeb();
        return;
      }
      // Keep UIKit ownership until UIKit acknowledges a hide or detaches the host.
      needsRelease.current = true;
      if (canPublish()) await hideBeforeGiveBack();
    });
    return () => { superseded = true; };
  }, [dialogOpen, documentId, items, owner, ready, selected, uiTheme, visible]);

  return owner === 'native';
}
