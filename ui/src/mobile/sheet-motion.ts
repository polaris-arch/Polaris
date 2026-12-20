const DIALOG = '[role="dialog"], [role="alertdialog"]';

/**
 * A sheet at the bottom edge rises while its page dims. One that floats, as on a
 * half-folded phone, grows in place. Once React has removed it, it goes back for
 * one last, inert pass and leaves the same way. UIKit moves its own cards.
 */
export function installSheetMotion(panel: HTMLElement, scrim: HTMLElement): () => void {
  if (typeof panel.animate !== 'function' || window.__polarisIosPresentsCards === true ||
      matchMedia('(prefers-reduced-motion: reduce)').matches) return () => {};
  const docked = window.innerHeight - panel.getBoundingClientRect().bottom <= 48;
  const play = (leaving: boolean): Animation => {
    const options: KeyframeAnimationOptions = leaving
      ? { duration: 240, easing: 'cubic-bezier(.32, .72, 0, 1)', fill: 'forwards' }
      : { duration: docked ? 380 : 240, easing: 'cubic-bezier(.32, .72, 0, 1)' };
    const away: Keyframe = !docked ? { opacity: 0, scale: .94 } : { translate: `0 ${Math.ceil(window.innerHeight - panel.getBoundingClientRect().top)}px` };
    const frames = (end: Keyframe): Keyframe[] => leaving ? [{}, end] : [end, {}];
    scrim.animate(frames({ opacity: 0 }), { ...options, pseudoElement: '::before' });
    scrim.animate(frames(away), { ...options, pseudoElement: '::after' });
    return panel.animate(frames(away), options);
  };
  play(false);

  const chains = [scrim, panel].map(element => {
    const chain: [HTMLElement, HTMLElement][] = [];
    for (let node = element; node.parentElement; node = node.parentElement) chain.push([node, node.parentElement]);
    return chain;
  });
  const scrolled = new Map<Element, number>();
  const remember = ({ target }: Event): void => {
    if (target instanceof Element) scrolled.set(target, target.scrollTop);
  };
  panel.addEventListener('scroll', remember, true);
  return () => {
    panel.removeEventListener('scroll', remember, true);
    const painted = [scrim, panel].map(element => ({
      element, attributes: Array.from(element.attributes, ({ name, value }) => [name, value] as const),
    }));
    // React removes the nodes later in this same commit.
    queueMicrotask(() => {
      if (panel.isConnected) return;
      const removed = new Map(chains.flatMap(chain => chain.filter(([node]) => !node.parentElement)));
      if (![...removed.values()].every(parent => parent.isConnected)) return;
      for (const { element, attributes } of painted) {
        for (const [name, value] of attributes) element.setAttribute(name, value);
      }
      for (const [node, parent] of removed) {
        for (const dialog of [node, ...node.querySelectorAll(DIALOG)]) dialog.removeAttribute('role');
        node.inert = true;
        parent.append(node);
      }
      for (const [region, top] of scrolled) region.scrollTop = top;
      void play(true).finished.finally(() => { for (const node of removed.keys()) node.remove(); });
    });
  };
}
