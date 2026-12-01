import { useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';
import type { ThemeInput } from '@/components/layout/theme-state';
import { appApi, type IosPageAction } from '@/ipc/api/system';
import { subscribeLayers, topDismissableKey } from './back-stack';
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

type PageTarget = { button: HTMLButtonElement; key: string; action: Omit<IosPageAction, 'id'> };

declare global {
  interface Window {
    __polarisIosPageAction?: {
      present(id: string): boolean;
      clear(id: string): void;
      perform(id: string): void;
    };
  }
}

function readPageTarget(locked: boolean): PageTarget | undefined {
  const layer = topDismissableKey();
  const frame = window.__polarisIosViewport?.value;
  // The original Web header stays in compact layouts without an adaptive bar.
  // Expanded phone panes can use UIKit's ordinary horizontal navigation bar.
  const adaptive = frame?.isPad === false && (
    frame.verticalBarSide === 'left' || frame.verticalBarSide === 'right' ||
    frame.reservedRegions?.some(region => region.kind === 'division') ||
    (frame.horizontalSizeClass === 'regular' && frame.verticalSizeClass === 'regular')
  );
  if (!adaptive || !layer || locked || document.hidden || !currentDocumentId()) return;
  const button = document.querySelector<HTMLButtonElement>(`button[data-ios-page-layer="${CSS.escape(layer)}"]`);
  if (!button || button.closest('[hidden], [inert]')) return;
  const kind = button.dataset.iosPageAction;
  const label = button.getAttribute('aria-label');
  if ((kind !== 'back' && kind !== 'close') || !label) return;
  // Layers with their own Back key displace the page. A dialog without a key
  // can also cover a regular pushed page (for example the privacy overlay).
  if (!button.closest(DIALOG) && document.querySelector(DIALOG)) return;
  const action: PageTarget['action'] = { kind, label, disabled: button.disabled, rtl: document.documentElement.dir === 'rtl' };
  return { button, action, key: JSON.stringify([layer, button.dataset.iosPageId, action]) };
}

/** Keep a Web button in place until UIKit verifies that it can occupy its safe slot. */
function useIosPageAction(locked: boolean, enabled: boolean, dialogOpen: boolean): IosPageAction | undefined {
  const lockedRef = useRef(locked);
  lockedRef.current = locked;
  const [action, setAction] = useState<IosPageAction>();
  const serial = useRef(0);
  const sync = useRef<(() => void) | undefined>(undefined);
  useLayoutEffect(() => {
    if (!enabled) return;
    const root = document.documentElement;
    let front: { target: PageTarget; id: string } | undefined;
    let covered: { button: HTMLButtonElement; id: string } | undefined;
    let frame = 0;
    let observed: HTMLButtonElement | undefined;
    const clear = (id?: string): void => {
      if (!covered || (id !== undefined && covered.id !== id)) return;
      covered.button.removeAttribute('data-ios-page-action-native');
      covered = undefined;
    };
    const update = (): void => {
      cancelAnimationFrame(frame);
      frame = 0;
      const target = readPageTarget(lockedRef.current);
      if (target?.button !== observed) {
        buttonObserver.disconnect();
        if (target) buttonObserver.observe(target.button, {
          attributes: true, attributeFilter: ['aria-label', 'disabled', 'data-ios-page-id', 'hidden'],
        });
        observed = target?.button;
      }
      if (front?.target.button === target?.button && front?.target.key === target?.key) return;
      clear();
      front = target ? { target, id: String(++serial.current) } : undefined;
      setAction(front && { ...front.target.action, id: front.id });
    };
    const queue = (): void => { if (!frame) frame = requestAnimationFrame(update); };
    const targetFor = (id: string): PageTarget | undefined => {
      if (front?.id !== id) return;
      const target = readPageTarget(lockedRef.current);
      return target?.button === front.target.button && target.key === front.target.key ? target : undefined;
    };
    const bridge = {
      present(id: string): boolean {
        const target = targetFor(id);
        if (!target) return false;
        clear();
        target.button.setAttribute('data-ios-page-action-native', '');
        covered = { button: target.button, id };
        return true;
      },
      clear,
      perform(id: string): void {
        const target = targetFor(id);
        if (covered?.id === id && target && !target.action.disabled) target.button.click();
      },
    };
    window.__polarisIosPageAction = bridge;
    sync.current = update;
    const buttonObserver = new MutationObserver(queue);
    const directionObserver = new MutationObserver(queue);
    directionObserver.observe(root, { attributes: true, attributeFilter: ['dir'] });
    const offLayers = subscribeLayers(queue);
    const offReadiness = subscribeReadiness(update);
    window.addEventListener(UNAVAILABLE, clearOnLoss);
    function clearOnLoss() { clear(); }
    update();
    return () => {
      delete window.__polarisIosPageAction;
      sync.current = undefined;
      clear();
      cancelAnimationFrame(frame);
      buttonObserver.disconnect();
      directionObserver.disconnect();
      offLayers();
      offReadiness();
      window.removeEventListener(UNAVAILABLE, clearOnLoss);
    };
  }, [enabled]);
  useLayoutEffect(() => sync.current?.(), [locked, dialogOpen]);
  return action;
}

/** Coordinate UIKit tab presentation. */
export function useIosTabNavigation(
  selected: DestinationId,
  visible: boolean,
  select: (id: DestinationId) => void,
  uiTheme: ThemeInput['uiTheme'],
  locked: boolean,
): boolean {
  const { t } = useTranslation();
  const items = useMemo(() => DESTINATIONS.map(({ id, labelKey }) => ({ id, title: t(labelKey) })), [t]);
  const ready = useSyncExternalStore(subscribeReadiness, readiness, () => 'waiting');
  const documentId = useSyncExternalStore(subscribeReadiness, currentDocumentId, () => null);
  const [owner, setOwner] = useState<'web' | 'native' | 'unavailable'>('web');
  const [dialogOpen, setDialogOpen] = useState(false);
  const pageAction = useIosPageAction(locked, owner === 'native', dialogOpen);
  const desired = useRef({ items, selected, visible, select });
  desired.current = { items, selected, visible, select };
  const started = useRef<string | null>(null);
  const lost = useRef(false);
  const acceptsIntent = useRef(false);
  const needsRelease = useRef(false);
  const pending = useRef<Promise<void>>(Promise.resolve());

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
        (owner === 'web' && (ready !== 'ready' || uiTheme === undefined))) return;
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
        pageAction: owner === 'native' && !document.hidden ? pageAction : undefined,
      };
      const giveBackToWeb = (): void => {
        if (!canPublish()) return;
        lost.current = true;
        acceptsIntent.current = false;
        setOwner('unavailable');
      };
      const hideBeforeGiveBack = async (): Promise<void> => {
        const result = await appApi.setTabNavigation({ ...request, visible: false, pageAction: null }).catch(() => null);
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
  }, [dialogOpen, documentId, items, owner, pageAction, ready, selected, uiTheme, visible]);

  return owner === 'native';
}
