import type { IosCard } from '@/ipc/api/system';

interface CardArea { width: number; height: number; bottom: number }

declare global {
  interface Window {
    /** Set by UIKit, with a polaris:ios-cards event, on a device with a hinge. */
    __polarisIosPresentsCards?: boolean;
    __polarisIosCard?: {
      layout(area: CardArea): Promise<void>;
      settle(): Promise<void>;
      perform(action: { kind: 'close' | 'cancel' | 'submit' }): void;
    };
  }
}

export function subscribeIosCards(update: () => void): () => void {
  window.addEventListener('polaris:ios-cards', update);
  return () => window.removeEventListener('polaris:ios-cards', update);
}

const DIALOG = '[role="dialog"], dialog';
const HEADING = ':scope > :is(.m-sheet-heading, .h-sheethead)';
const painted = (): Promise<void> => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));

function controls(panel: HTMLElement) {
  return {
    close: panel.querySelector<HTMLButtonElement>(`${HEADING} > :is(.m-sheet-close, .h-sheetclose)`),
    cancel: panel.querySelector<HTMLButtonElement>(':scope > .m-form-foot > .m-form-btn:not(.primary)'),
    submit: panel.querySelector<HTMLButtonElement>(':scope > .m-form-foot > .m-form-btn.primary'),
  };
}

/** Screens contain their fixed sheets below the status area. The card starts at the web view's origin. */
function pinToOrigin(panel: HTMLElement): void {
  panel.style.removeProperty('translate');
  const { left, top } = panel.getBoundingClientRect();
  if (left || top) panel.style.translate = `${-left}px ${-top}px`;
}

/** UIKit adds the bottom safe area to an edge-attached detent. Keep the padding
 * for scrolling, but don't feed it back into the requested content height. */
function naturalHeight(panel: HTMLElement): number {
  const hidden = [panel, ...panel.children].filter(region => /^(auto|scroll)$/.test(getComputedStyle(region).overflowY))
    .map(region => region.scrollHeight - region.clientHeight);
  const bottom = parseFloat(document.documentElement.style.getPropertyValue('--ios-card-bottom')) || 0;
  return Math.ceil(panel.offsetHeight + Math.max(0, ...hidden) - bottom);
}

function readCard(panel: HTMLElement, height: number, color: number): IosCard | undefined {
  const { close, cancel, submit } = controls(panel);
  if (!close) return;
  const button = (element: HTMLButtonElement, label = element.textContent?.trim()) => ({
    label: label ?? '', disabled: element.disabled, danger: element.matches('.danger'),
  });
  return {
    title: panel.querySelector(`${HEADING} > :is(.m-sheet-title, .h-sheettitle)`)?.textContent ?? '',
    ...(close.dataset.iosPageAction === 'back' ? { back: true } : {}),
    close: button(close, close.getAttribute('aria-label') ?? ''),
    ...(cancel ? { cancel: button(cancel) } : {}),
    ...(submit ? { submit: button(submit) } : {}),
    height,
    color,
  };
}

/**
 * On a foldable, UIKit presents the topmost sheet as its own card and borrows
 * the web view for the body. The sheet keeps its React state, its Back layer
 * and its buttons; UIKit's bar buttons press those same buttons.
 *
 * data-ios-card: pending (UIKit takes the page's picture), open, closing (UIKit
 * is taking the web view back while the removed sheet stays painted).
 */
export function installIosNativeCard(readColor: (element: HTMLElement) => number, publish: (card: IosCard | undefined) => void,
  requests: { readonly current: Promise<void> }) {
  const root = document.documentElement;
  const scrolled = new Map<Element, number>();
  let panels: readonly HTMLElement[] = [];
  let leaving: HTMLElement | undefined;
  let published = '';
  let pressed: number | undefined;
  let x: number | undefined;

  const keepPainted = (records: readonly MutationRecord[]): void => {
    for (const { target, removedNodes, nextSibling } of records) {
      for (const node of removedNodes) {
        if (!(node instanceof HTMLElement) || !(node.matches(DIALOG) || node.querySelector(DIALOG))) continue;
        leaving = node;
        for (const dialog of [node, ...node.querySelectorAll(DIALOG)]) dialog.removeAttribute('role');
        node.inert = true;
        if (target.isConnected) target.insertBefore(node, nextSibling?.parentNode === target ? nextSibling : null);
        else document.body.append(node);
        for (const [region, top] of scrolled) if (node.contains(region)) region.scrollTop = top;
        return;
      }
    }
  };
  const dropLeaving = (): void => {
    if (leaving) scrolled.clear();
    leaving?.remove();
    leaving = undefined;
  };
  const remember = (event: Event): void => {
    if (event.target instanceof Element && !leaving) scrolled.set(event.target, event.target.scrollTop);
  };
  // UIKit's bar buttons press the Web buttons with an untrusted click.
  const press = (event: MouseEvent): void => { pressed = event.isTrusted ? event.clientX : undefined; };
  document.addEventListener('scroll', remember, true);
  document.addEventListener('click', press, true);
  window.__polarisIosCard = {
    async layout({ width, height, bottom }) {
      if (root.dataset.iosCard === 'closing') return;
      root.style.setProperty('--ios-card-width', `${width}px`);
      root.style.setProperty('--ios-card-height', `${height}px`);
      root.style.setProperty('--ios-card-bottom', `${bottom}px`);
      root.dataset.iosCard = 'open';
      for (const panel of panels) pinToOrigin(panel);
      await painted();
    },
    async settle() {
      dropLeaving();
      if (panels.length) root.dataset.iosCard = 'pending';
      else delete root.dataset.iosCard;
      await painted();
      if (!panels.length) return;
      // UIKit takes the next picture of the page. Its buttons follow the posture too.
      let request;
      while (request !== requests.current) {
        request = requests.current;
        await request;
        await painted();
      }
    },
    perform({ kind }) {
      const panel = panels[panels.length - 1];
      if (!panel || root.dataset.iosCard !== 'open') return;
      // A bar button takes no Web focus. Let the edited field commit first.
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      controls(panel)[kind]?.click();
    },
  };
  return {
    update(next: readonly HTMLElement[], records: readonly MutationRecord[]): void {
      const top = next[next.length - 1];
      if (!panels.length) x = pressed;
      panels = next;
      if (top && !root.dataset.iosCard) root.dataset.iosCard = 'pending';
      else if (!top && root.dataset.iosCard === 'pending') delete root.dataset.iosCard;
      else if (!top && root.dataset.iosCard === 'open') {
        root.dataset.iosCard = 'closing';
        keepPainted(records);
      } else if (top && root.dataset.iosCard === 'closing') {
        // UIKit may still be moving the card and then see only this sheet, never the gap before it.
        dropLeaving();
        root.dataset.iosCard = 'open';
      }
      if (top) pinToOrigin(top);
      // A short picker does not shrink the form it opened from.
      const card = top && readCard(top, Math.max(...next.map(naturalHeight)), readColor(top));
      const key = card ? JSON.stringify(card) : '';
      if (key === published) return;
      published = key;
      publish(card && { ...card, x });
    },
    dispose(): void {
      document.removeEventListener('scroll', remember, true);
      document.removeEventListener('click', press, true);
      delete window.__polarisIosCard;
      leaving?.remove();
      delete root.dataset.iosCard;
      publish(undefined);
    },
  };
}
