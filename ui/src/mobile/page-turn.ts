import { flushSync } from 'react-dom';

let current: ViewTransition | undefined;

/**
 * A tab fades in. On iOS, push and pop slide like a navigation controller.
 * Without view transitions, or with reduced motion, the page just changes.
 */
export function turnPage(kind: 'push' | 'pop' | 'tab', show: () => void): void {
  const root = globalThis.document?.documentElement;
  if (!root || (kind !== 'tab' && root.dataset.mobileOs !== 'ios') || !('startViewTransition' in document) ||
      matchMedia('(prefers-reduced-motion: reduce)').matches) {
    show();
    return;
  }
  root.dataset.pageTurn = kind;
  const turn = current = document.startViewTransition(() => flushSync(show));
  turn.ready.catch(() => {}); // Skipped, e.g. by another turn. The page still changes.
  void turn.finished.finally(() => { if (current === turn) delete root.dataset.pageTurn; });
}
