import { useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';
import type { ThemeInput } from '@/components/layout/theme-state';
import { appApi, type IosPageAction, type IosTabIndicator, type IosSheetBackdrop } from '@/ipc/api/system';
import { subscribeLayers, topDismissableKey } from './back-stack';
import { DESTINATIONS, type DestinationId } from './destinations';
import { avoidReserved, intersectsReserved } from './ios-layout';

const INTENT = 'polaris:ios-tab-navigation-intent';
const UNAVAILABLE = 'polaris:ios-tab-navigation-unavailable';
const VIEWPORT = 'polaris-ios-viewport-change';
const DIALOG = '[role="dialog"]:not([hidden], [hidden] *), dialog[open]:not([hidden] *)';
const SHEET_SURFACE = ':is(.m-select-panel,.mn-sheet,.mr-sheet,.mc-sheet,.h-sheet,.m-form-panel):not([hidden], [hidden] *)';
const SHEET_SCRIM = '.m-form-scrim,.mn-sheet-scrim,.mr-sheet-scrim,.mc-scrim,.m-select-layer,.h-scrim';
const PAGE_ACTION_SLOTS = '[data-ios-page-actions], [data-ios-page-layer]';
const STACK_CANDIDATE = `[role="dialog"], dialog, ${PAGE_ACTION_SLOTS}`;
const PAGE_ACTION_KINDS: ReadonlySet<string> = new Set<PageActionKind>([
  'back', 'close', 'add', 'more', 'catalog', 'url', 'collapse', 'previous', 'next', 'routing', 'commands',
]);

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

function changesPageStack({ type, target, attributeName, oldValue, addedNodes, removedNodes }: MutationRecord): boolean {
  if (type === 'attributes') {
    return (attributeName === 'role' && oldValue === 'dialog') ||
      attributeName === 'data-ios-page-layer' || attributeName === 'data-ios-page-actions' || attributeName === 'data-ios-page-action-part' ||
      (target instanceof Element && target.matches(STACK_CANDIDATE));
  }
  for (const nodes of [addedNodes, removedNodes]) {
    for (const node of nodes) {
      if (node instanceof Element && (node.matches(STACK_CANDIDATE) || node.querySelector(STACK_CANDIDATE))) return true;
    }
  }
  return false;
}

type PageActionKind = IosPageAction['items'][number]['kind'];
type PageTarget = { slots: HTMLElement[]; buttons: HTMLButtonElement[]; key: string; action: Omit<IosPageAction, 'id'> };

function pageActionSlot(selected: DestinationId, layer?: string): HTMLElement | null {
  if (layer) return document.querySelector<HTMLElement>(`[data-ios-page-layer="${CSS.escape(layer)}"]`);
  return selected === 'home' || selected === 'nodes' || selected === 'rules' || selected === 'connections'
    ? document.querySelector<HTMLElement>('[data-ios-page-actions]:not([data-ios-page-layer], [data-ios-page-action-part]):has(button[data-ios-page-action])') : null;
}

function logPagerSlot(group: HTMLElement | null, selected: DestinationId, layer?: string): HTMLElement | null {
  if (layer || selected !== 'connections' || group?.dataset.iosPageId !== 'logs') return null;
  return group.closest('[data-conn-scope="mobile-connections"]')?.querySelector<HTMLElement>(
    '[data-ios-page-actions][data-ios-page-action-part="logs"]',
  ) ?? null;
}

function isPageActionKind(value: string | undefined): value is PageActionKind {
  return value !== undefined && PAGE_ACTION_KINDS.has(value);
}

declare global {
  interface Window {
    __polarisIosPageAction?: {
      present(id: string): boolean;
      clear(id: string): void;
      perform(id: string, kind: PageActionKind): void;
    };
  }
}

function readPageTarget(group: HTMLElement | null, pager: HTMLElement | null, selected: DestinationId, layer: string | undefined): PageTarget | undefined {
  const frame = window.__polarisIosViewport?.value;
  if (!group || frame?.isPad !== false || document.hidden || !currentDocumentId()) return;
  const commandSlot = group.classList.contains('m-native-commands-bridge');
  const apps = !commandSlot && !layer && selected === 'rules' && group.dataset.iosPageId === 'apps';
  const slot = apps
    ? group.querySelector<HTMLButtonElement>('button[data-ios-page-action="add"]')
    : group;
  if (!slot) return;
  const slots = pager ? [pager, slot] : [slot];
  const buttons: HTMLButtonElement[] = [];
  const items: IosPageAction['items'][number][] = [];
  for (const actionSlot of slots) {
    if (actionSlot.closest('[hidden], [inert]')) return;
    const candidates = actionSlot instanceof HTMLButtonElement
      ? [actionSlot] : Array.from(actionSlot.querySelectorAll<HTMLButtonElement>('button[data-ios-page-action]'));
    const value = actionSlot.dataset.iosPageActionValue;
    if (actionSlot === pager && (!value || pager.closest('[aria-hidden="true"]'))) return;
    for (const button of candidates) {
      const kind = button.dataset.iosPageAction;
      const label = button.getAttribute('aria-label');
      if (!label || button.hidden || !isPageActionKind(kind)) return;
      buttons.push(button);
      items.push({ kind, label, disabled: button.disabled, ...(value ? { value } : {}) });
    }
  }
  const kinds = items.map(item => item.kind).join(',');
  if (layer) {
    if (kinds !== 'back' && kinds !== 'close' && !(selected === 'rules' && kinds === 'back,add') &&
        !(selected === 'connections' && kinds === 'collapse')) return;
  } else if (commandSlot) {
    const valid = selected === 'nodes' ? group.dataset.iosPageId === 'nodes'
      : selected === 'rules' && ['dns', 'apps', 'resources'].includes(group.dataset.iosPageId ?? '');
    if (!valid || kinds !== 'commands') return;
  } else if (selected === 'home') {
    if (kinds !== 'routing') return;
  } else if (selected === 'connections') {
    if (kinds !== (pager ? 'previous,next,more' : 'more')) return;
  } else {
    const resources = selected === 'rules' && group.dataset.iosPageId === 'resources';
    const singleAdd = selected === 'rules' &&
      (apps || group.dataset.iosPageId === 'traffic' || group.dataset.iosPageId === 'network-profiles');
    const expected = resources ? 'catalog,url' : singleAdd ? 'add' : 'more,add';
    if (kinds !== expected) return;
  }

  const rtl = document.documentElement.dir === 'rtl';
  const regions = frame.reservedRegions;
  const tap = 48;
  const top = frame.top ?? 0;
  const safeHeight = frame.height - top - (frame.bottom ?? 0);
  if (frame.verticalBarSide === 'left' || frame.verticalBarSide === 'right') {
    // UIKit's edge distinguishes a real side bar from a horizontal portrait bar.
    const bar = frame.verticalBarLayout;
    const height = buttons.length * tap;
    if (bar) {
      const obstacles = bar.statusBar ? [...regions, { ...bar.statusBar, kind: 'occlusion' as const }] : regions;
      const remaining = avoidReserved(bar.frame, bar.frame, obstacles, { width: tap, height });
      if (!remaining || remaining.frame.width < tap || remaining.frame.height < height) return;
    } else if (safeHeight < height) return;
  } else {
    const expanded = regions.some(region => region.kind === 'division') ||
      (frame.horizontalSizeClass === 'regular' && frame.verticalSizeClass === 'regular');
    const aspect = frame.windowAspectRatio ?? frame.width / frame.height;
    // Match the mobile wide-chrome breakpoint in the pane that owns the item.
    const width = 600;
    const start = frame.left ?? 0, end = frame.width - (frame.right ?? 0);
    if (!expanded || !(aspect > 1 && end - start >= width && safeHeight >= tap)) return;
    const obstructed = (left: boolean) => regions.some(region =>
      intersectsReserved({ x: left ? start : end - width, y: top, width, height: tap }, region));
    if ((layer && obstructed(!rtl)) || ((!layer || items.length === 2) && obstructed(rtl))) return;
  }

  // UIKit orders the root actions along its reading axis.
  if (!layer) {
    items.reverse();
    buttons.reverse();
  }
  const action = { items, rtl };
  // The same More button deliberately follows the current segment.
  const pageId = selected === 'connections' && !layer && kinds === 'more' ? undefined : slot.dataset.iosPageId;
  return { slots, buttons, action, key: JSON.stringify([layer, pageId, slot.dataset.iosPageTarget, action]) };
}

function samePageTarget(previous?: PageTarget, next?: PageTarget): boolean {
  return previous === next || (previous !== undefined && next !== undefined &&
    previous.key === next.key && previous.slots.length === next.slots.length &&
    previous.slots.every((slot, index) => slot === next.slots[index]) &&
    previous.buttons.every((button, index) => button === next.buttons[index]));
}

/** Sample the same canvas, scrim and surface colors the WebView is already painting. */
function readSheetBackdrop(panels: readonly HTMLElement[], context: CanvasRenderingContext2D): IosSheetBackdrop | undefined {
  const top = panels[panels.length - 1];
  if (!top) return;
  const fill = (color: string): void => {
    context.fillStyle = color;
    context.fillRect(0, 0, 1, 1);
  };
  const readColor = (): number => {
    const [r, g, b] = context.getImageData(0, 0, 1, 1).data;
    return (r << 16) | (g << 8) | b;
  };
  context.clearRect(0, 0, 1, 1);
  fill(getComputedStyle(document.body).backgroundColor);
  for (const panel of panels) {
    const dialog = panel.closest(DIALOG);
    const previous = panel.previousElementSibling;
    const scrim = panel.closest(SHEET_SCRIM) ?? dialog?.querySelector(SHEET_SCRIM) ??
      (previous?.matches(SHEET_SCRIM) ? previous : null);
    if (scrim) fill(getComputedStyle(scrim).backgroundColor);
  }
  const dimmed = readColor();
  const { left, right, bottom, width } = top.getBoundingClientRect();
  // A floating card or a card lifted by the keyboard must not paint a detached strip.
  if (width <= 0 || bottom < window.innerHeight - 1 || window.innerWidth <= 0) return { dimmed };
  const normalized = (x: number): number => Math.round(Math.min(1, Math.max(0, x / window.innerWidth)) * 10000) / 10000;
  fill(getComputedStyle(top).backgroundColor);
  return { dimmed, footer: { color: readColor(), left: normalized(left), right: normalized(right) } };
}

/** Keep the Web controls in place until UIKit has accepted the whole group. */
function useIosPageAction(locked: boolean, enabled: boolean, selected: DestinationId,
  setDialogOpen: (open: boolean) => void, setSheetBackdrop: (backdrop: IosSheetBackdrop | undefined) => void,
): IosPageAction | undefined {
  const context = useRef({ locked, selected });
  context.current = { locked, selected };
  const [action, setAction] = useState<IosPageAction>();
  const serial = useRef(0);
  const sync = useRef<(() => void) | undefined>(undefined);
  useLayoutEffect(() => {
    const root = document.documentElement;
    if (root.dataset.mobileOs !== 'ios') return;
    let front: { target: PageTarget; id: string } | undefined;
    let covered: { slots: HTMLElement[]; id: string } | undefined;
    let frame = 0;
    let observedGroup: HTMLElement | null = null;
    let observedPager: HTMLElement | null = null;
    let observedSheet: HTMLElement | undefined;
    let lastBackdropKey = '';
    const swatch = document.createElement('canvas');
    swatch.width = swatch.height = 1;
    const colorContext = swatch.getContext('2d', { willReadFrequently: true });
    const publishBackdrop = (show: boolean): void => {
      const panels = show && enabled && !document.hidden
        ? [...document.querySelectorAll<HTMLElement>(SHEET_SURFACE)].filter(panel => panel.closest(DIALOG)) : [];
      const top = panels[panels.length - 1];
      if (observedSheet !== top) {
        sheetObserver.disconnect();
        if (top) sheetObserver.observe(top);
        observedSheet = top;
      }
      const backdrop = colorContext ? readSheetBackdrop(panels, colorContext) : undefined;
      const key = backdrop ? JSON.stringify(backdrop) : '';
      if (key !== lastBackdropKey) {
        lastBackdropKey = key;
        setSheetBackdrop(backdrop);
      }
    };
    const readStack = () => {
      const { locked, selected } = context.current;
      const layer = topDismissableKey();
      const dialogOpen = document.querySelector(DIALOG) !== null;
      const group = pageActionSlot(selected, layer);
      // A dialog with no eligible action still displaces the underlying page.
      const foremost = locked || (dialogOpen && !group?.closest(DIALOG)) ? null : group;
      return {
        layer, dialogOpen, foremost, obscured: locked || dialogOpen || layer !== undefined, selected, group,
        pager: logPagerSlot(foremost, selected, layer),
      };
    };
    const clear = (id?: string): void => {
      if (!covered || (id !== undefined && covered.id !== id)) return;
      for (const slot of covered.slots) slot.removeAttribute('data-ios-page-action-native');
      covered = undefined;
    };
    const update = (): void => {
      cancelAnimationFrame(frame);
      frame = 0;
      const { layer, dialogOpen, foremost, obscured, selected, group, pager } = readStack();
      setDialogOpen(dialogOpen);
      publishBackdrop(dialogOpen && !context.current.locked);
      // This is independent of UIKit ownership. A late native clear can only
      // restore the Web control when its own layer is foremost again.
      for (const slot of document.querySelectorAll(PAGE_ACTION_SLOTS)) {
        slot.toggleAttribute('data-ios-page-action-covered', obscured && slot !== foremost && slot !== pager);
      }
      const target = enabled ? readPageTarget(foremost, pager, selected, layer) : undefined;
      // Keep observing the header when UIKit takes only one of its controls.
      const slot = enabled ? group : null;
      const pagerSlot = enabled ? pager : null;
      if (slot !== observedGroup || pagerSlot !== observedPager) {
        buttonObserver.disconnect();
        for (const actionSlot of [slot, pagerSlot]) {
          if (actionSlot) buttonObserver.observe(actionSlot, {
            subtree: !(actionSlot instanceof HTMLButtonElement), childList: !(actionSlot instanceof HTMLButtonElement),
            attributes: true,
            attributeFilter: ['aria-label', 'disabled', 'data-ios-page-id', 'data-ios-page-target', 'data-ios-page-action-value', 'hidden'],
          });
        }
        observedGroup = slot;
        observedPager = pagerSlot;
      }
      if (samePageTarget(front?.target, target)) return;
      clear();
      front = target ? { target, id: String(++serial.current) } : undefined;
      setAction(front && { ...front.target.action, id: front.id });
    };
    const queue = (): void => { if (!frame) frame = requestAnimationFrame(update); };
    const targetFor = (id: string): PageTarget | undefined => {
      if (front?.id !== id) return;
      const { foremost, pager, selected, layer } = readStack();
      const target = readPageTarget(foremost, pager, selected, layer);
      return samePageTarget(front.target, target) ? target : undefined;
    };
    const bridge = {
      present(id: string): boolean {
        const target = targetFor(id);
        if (!target) return false;
        clear();
        for (const slot of target.slots) slot.setAttribute('data-ios-page-action-native', '');
        covered = { slots: target.slots, id };
        return true;
      },
      clear,
      perform(id: string, kind: PageActionKind): void {
        if (covered?.id !== id) return;
        const target = targetFor(id);
        const index = target?.action.items.findIndex(item => item.kind === kind && !item.disabled) ?? -1;
        if (index >= 0) target?.buttons[index].click();
      },
    };
    if (enabled) window.__polarisIosPageAction = bridge;
    else setAction(undefined);
    sync.current = update;
    const sheetObserver = new ResizeObserver(queue);
    const buttonObserver = new MutationObserver(queue);
    const directionObserver = new MutationObserver(queue);
    directionObserver.observe(root, { attributes: true, attributeFilter: ['dir', 'data-theme'] });
    const stackObserver = new MutationObserver(records => {
      if (records.some(changesPageStack)) update();
      else if (records.some(record => record.target === observedSheet)) queue();
    });
    stackObserver.observe(document.body, {
      subtree: true, childList: true, attributeOldValue: true,
      attributeFilter: ['hidden', 'open', 'role', 'data-ios-page-layer', 'data-ios-page-actions', 'data-ios-page-action-part', 'data-ios-reserved-adjusted'],
    });
    // Layer notifications run after the commit and before the next paint.
    const offLayers = subscribeLayers(update);
    const offReadiness = subscribeReadiness(update);
    window.addEventListener(UNAVAILABLE, clearOnLoss);
    function clearOnLoss() { clear(); publishBackdrop(false); }
    update();
    return () => {
      if (enabled) delete window.__polarisIosPageAction;
      sync.current = undefined;
      clear();
      cancelAnimationFrame(frame);
      buttonObserver.disconnect();
      directionObserver.disconnect();
      stackObserver.disconnect();
      publishBackdrop(false);
      sheetObserver.disconnect();
      for (const slot of document.querySelectorAll('[data-ios-page-action-covered]')) {
        slot.removeAttribute('data-ios-page-action-covered');
      }
      offLayers();
      offReadiness();
      window.removeEventListener(UNAVAILABLE, clearOnLoss);
    };
  }, [enabled, setDialogOpen, setSheetBackdrop]);
  useLayoutEffect(() => sync.current?.(), [locked, selected]);
  return action;
}

/** Coordinate UIKit tab presentation. */
export function useIosTabNavigation(
  selected: DestinationId,
  visible: boolean,
  select: (id: DestinationId) => void,
  uiTheme: ThemeInput['uiTheme'],
  locked: boolean,
  homeIndicator?: IosTabIndicator,
): boolean {
  const { t } = useTranslation();
  const items = useMemo(() => DESTINATIONS.map(({ id, labelKey }) => ({
    id, title: t(labelKey), ...(id === 'home' && homeIndicator ? { indicator: homeIndicator } : {}),
  })), [t, homeIndicator]);
  const ready = useSyncExternalStore(subscribeReadiness, readiness, () => 'waiting');
  const documentId = useSyncExternalStore(subscribeReadiness, currentDocumentId, () => null);
  const [owner, setOwner] = useState<'web' | 'native' | 'unavailable'>('web');
  const [dialogOpen, setDialogOpen] = useState(false);
  const [sheetBackdrop, setSheetBackdrop] = useState<IosSheetBackdrop>();
  const pageAction = useIosPageAction(locked, owner === 'native', selected, setDialogOpen, setSheetBackdrop);
  const desired = useRef({ items, selected, visible, select, uiTheme });
  desired.current = { items, selected, visible, select, uiTheme };
  const started = useRef<string | null>(null);
  const lost = useRef(false);
  const acceptsIntent = useRef(false);
  const needsRelease = useRef(false);
  const pending = useRef<Promise<void>>(Promise.resolve());

  useLayoutEffect(() => {
    if (document.documentElement.dataset.mobileOs !== 'ios') return;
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
      window.removeEventListener(INTENT, onIntent);
      window.removeEventListener(UNAVAILABLE, onUnavailable);
      const documentId = started.current;
      if (!documentId || lost.current) return;
      const { items, selected, uiTheme } = desired.current;
      pending.current = pending.current.then(async () => {
        if (currentDocumentId() !== documentId) return;
        await appApi.setTabNavigation({ documentId, items, selected, visible: false, uiTheme: uiTheme ?? 'system' }).catch(() => {});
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
        sheetBackdrop: owner === 'native' && !locked && !document.hidden && document.querySelector(DIALOG) ? sheetBackdrop : undefined,
      };
      const giveBackToWeb = (): void => {
        if (!canPublish()) return;
        lost.current = true;
        acceptsIntent.current = false;
        setOwner('unavailable');
      };
      const hideBeforeGiveBack = async (): Promise<void> => {
        const result = await appApi.setTabNavigation({ ...request, visible: false, pageAction: null, sheetBackdrop: null }).catch(() => null);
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
  }, [dialogOpen, documentId, items, locked, owner, pageAction, ready, selected, sheetBackdrop, uiTheme, visible]);

  return owner === 'native';
}
