const PARTS = '.m-page, .m-nav, .floating-action-dock, .m-pending-slot, .m-select-panel, .mn-sheet, .mr-sheet, .mc-sheet, .h-sheet, .m-form-panel';
const GEOMETRY = ['resize', 'polaris-android-viewport-change', 'polaris-fold-layout-change'];
const SETTLED_FRAMES = 4;
const SETTLED_MS = 80;
const LIMIT_MS = 600;

/**
 * A turned Android phone reports its window, size, insets and rail side one by one, and
 * the page rearranges after each. Hide it for those frames, then fade in the
 * final layout. The scrim stays, so an open sheet never flashes the page.
 * iOS rotates the page itself and reports the new orientation only afterwards,
 * so covering it there would blank a finished turn.
 */
export function installTurnCover(): () => void {
  const root = document.documentElement;
  // Android tells the window's new shape before the WebView has it.
  const read = (): (boolean | undefined)[] => {
    const aspect = window.__polarisAndroidViewport?.value.windowAspectRatio;
    return [screen.orientation.type.startsWith('landscape'), aspect === undefined ? undefined : aspect > 1];
  };
  let landscape = read(), frame = 0, frames = 0, moved = 0, deadline = 0;
  const reveal = (): void => {
    frame = 0;
    root.removeAttribute('data-turning');
    if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    for (const part of document.querySelectorAll(PARTS)) {
      part.animate([{ opacity: 0 }, {}], { duration: 180, easing: 'ease-out' });
    }
  };
  const wait = (): void => {
    const now = performance.now();
    frames += 1;
    if ((frames > SETTLED_FRAMES && now - moved > SETTLED_MS) || now > deadline) reveal();
    else frame = requestAnimationFrame(wait);
  };
  const move = (): void => {
    const before = landscape;
    landscape = read();
    moved = performance.now();
    frames = 0;
    if (frame ||
        !landscape.some((value, index) => before[index] !== undefined && value !== before[index])) return;
    root.toggleAttribute('data-turning', true);
    deadline = moved + LIMIT_MS;
    frame = requestAnimationFrame(wait);
  };
  screen.orientation.addEventListener('change', move);
  for (const event of GEOMETRY) window.addEventListener(event, move);
  return () => {
    cancelAnimationFrame(frame);
    root.removeAttribute('data-turning');
    screen.orientation.removeEventListener('change', move);
    for (const event of GEOMETRY) window.removeEventListener(event, move);
  };
}
