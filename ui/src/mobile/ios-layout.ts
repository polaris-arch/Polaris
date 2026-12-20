import { isIosInnerFlatPortrait } from './ios-inner-portrait';
/** UIKit regions use physical WebView points. These helpers never partition the scroll/list DOM. */
export interface LayoutRect { x: number; y: number; width: number; height: number }
export interface ReservedRegion extends LayoutRect {
  kind: 'division' | 'occlusion'; orientation?: 'horizontal' | 'vertical'; isFlatHinge?: boolean;
  isSeparating?: boolean; occlusionType?: 'full' | 'none';
}
interface VerticalBarLayout { frame: LayoutRect; statusBar?: LayoutRect }
export interface IosViewportValue {
  width: number;
  height: number;
  top?: number;
  right?: number;
  bottom?: number;
  left?: number;
  keyboardVisibleBottom?: number;
  windowAspectRatio?: number;
  multiWindow?: boolean;
  verticalBarSide: 'left' | 'right' | 'unspecified';
  portraitBottomSide?: 'left' | 'right';
  verticalBarLayout?: VerticalBarLayout;
  reservedRegions: ReservedRegion[];
}
export interface IosViewportFrame extends LayoutRect { scale: number }

declare global {
  interface Window {
    __polarisIosViewport?: {
      value: IosViewportValue & {
        isPad?: boolean;
        horizontalSizeClass?: 'compact' | 'regular' | 'unspecified';
        verticalSizeClass?: 'compact' | 'regular' | 'unspecified';
      };
      sequence: number;
      documentId?: string;
    };
    __polarisAndroidViewport?: { value: IosViewportValue; sequence: number };
  }
}

const right = (r: LayoutRect): number => r.x + r.width;
const bottom = (r: LayoutRect): number => r.y + r.height;
const finite = (n: unknown): n is number => typeof n === 'number' && Number.isFinite(n);
const clamp = (n: number, low: number, high: number): number => Math.max(low, Math.min(high, n));

function readRect(value: unknown): LayoutRect | null {
  if (!value || typeof value !== 'object') return null;
  const { x, y, width, height } = value as Record<string, unknown>;
  return finite(x) && x >= 0 && finite(y) && y >= 0 &&
    finite(width) && width > 0 && finite(height) && height > 0 ? { x, y, width, height } : null;
}

export function readIosViewport(value: unknown): IosViewportValue | null {
  if (!value || typeof value !== 'object') return null;
  const v = value as Record<string, unknown>;
  if (!finite(v.width) || !finite(v.height) || v.width <= 0 || v.height <= 0 || !Array.isArray(v.reservedRegions)) return null;
  const reservedRegions = v.reservedRegions.filter((r): r is ReservedRegion => {
    if (!r || typeof r !== 'object') return false;
    const a = r as Record<string, unknown>;
    return (a.kind === 'division' || a.kind === 'occlusion') &&
      finite(a.x) && finite(a.y) && finite(a.width) && finite(a.height) && a.width >= 0 && a.height >= 0 &&
      (a.kind === 'division' ? a.width > 0 || a.height > 0 : a.width > 0 && a.height > 0);
  });
  const insets = Object.fromEntries(['top', 'right', 'bottom', 'left', 'keyboardVisibleBottom']
    .filter((key) => finite(v[key]) && v[key] >= 0).map((key) => [key, v[key]]));
  const bar = v.verticalBarLayout as { frame?: unknown; statusBar?: unknown } | undefined;
  const frame = readRect(bar?.frame), statusBar = readRect(bar?.statusBar);
  const verticalBarLayout = frame && (bar?.statusBar === undefined || statusBar)
    ? { frame, statusBar: statusBar ?? undefined } : undefined;
  return { width: v.width, height: v.height, ...insets,
    multiWindow: typeof v.multiWindow === 'boolean' ? v.multiWindow : undefined,
    windowAspectRatio: finite(v.windowAspectRatio) && v.windowAspectRatio > 0 ? v.windowAspectRatio : undefined,
    portraitBottomSide: v.portraitBottomSide === 'left' || v.portraitBottomSide === 'right' ? v.portraitBottomSide : undefined,
    verticalBarSide: v.verticalBarSide === 'left' || v.verticalBarSide === 'right' ? v.verticalBarSide : 'unspecified',
    verticalBarLayout,
    reservedRegions };
}

/** Android reports WebView pixels. Clip a partially visible feature without
 * turning an out-of-window rectangle into a zero-width division. */
export function readAndroidViewport(value: unknown): IosViewportValue | null {
  const viewport = readIosViewport(value);
  if (!viewport) return null;
  const unique = new Map<string, ReservedRegion>();
  for (const region of viewport.reservedRegions) {
    const { kind, isSeparating, occlusionType } = region;
    // The earlier Android producer only emitted divisions. Accept that
    // shape during a WebView update, but require coherent explicit metadata.
    const legacy = isSeparating === undefined && occlusionType === undefined;
    const division = kind === 'division';
    if (legacy ? !division : isSeparating !== division ||
      (occlusionType !== 'full' && !(division && occlusionType === 'none'))) continue;
    const { width, height } = region;
    const orientation = region.orientation === undefined ? width > height ? 'horizontal' : 'vertical' : region.orientation;
    if (orientation !== 'horizontal' && orientation !== 'vertical') continue;
    if ((width === 0 && (orientation !== 'vertical' || region.x <= 0 || region.x >= viewport.width)) ||
      (height === 0 && (orientation !== 'horizontal' || region.y <= 0 || region.y >= viewport.height))) continue;
    const endX = right(region), endY = bottom(region);
    if (!finite(endX) || !finite(endY)) continue;
    const x = Math.max(0, region.x), y = Math.max(0, region.y);
    const clippedWidth = Math.min(viewport.width, endX) - x;
    const clippedHeight = Math.min(viewport.height, endY) - y;
    if ((width > 0 && clippedWidth <= 0) || (height > 0 && clippedHeight <= 0)) continue;
    const normalized: ReservedRegion = {
      kind, orientation, x, y, width: clippedWidth, height: clippedHeight,
      ...(legacy ? {} : { isSeparating, occlusionType }),
      ...(region.isFlatHinge === true && division && width > 0 && height > 0 && orientation === 'horizontal' &&
        (legacy || occlusionType === 'full') ? { isFlatHinge: true } : {}),
    };
    unique.set(JSON.stringify(normalized), normalized);
  }
  viewport.reservedRegions = [...unique.values()];
  return viewport;
}

function navigationRailSide(root: HTMLElement, ios: boolean, value: IosViewportValue | null): 'left' | 'right' | null {
  if (root.dataset.foldPosture === 'tabletop') return null;
  const systemSide = ios ? root.dataset.iosVerticalBarSide : undefined;
  if (systemSide === 'left' || systemSide === 'right') return systemSide;
  const width = root.clientWidth;
  const pad = ios && root.hasAttribute('data-ios-pad');
  const compactHeight = root.dataset.iosVerticalSizeClass === 'compact';
  if (pad && (root.dataset.iosHorizontalSizeClass === 'regular' || compactHeight)) {
    return root.dir === 'rtl' ? 'left' : 'right';
  }
  if (ios && (!value || pad || !compactHeight)) return null;
  // Use the window aspect, not the keyboard-obscured viewport. Keep room for
  // the existing 320px compact content after the rail and both side insets.
  const aspect = value ? value.windowAspectRatio ?? value.width / value.height : width / root.clientHeight;
  const style = getComputedStyle(root);
  const pixels = (name: string): number => parseFloat(style.getPropertyValue(name)) || 0;
  const left = pixels('--safe-l'), right = pixels('--safe-r');
  const available = width - pixels('--m-navigation-rail-width') - left - right;
  // A phone's portrait bottom is a physical edge, not the logical trailing
  // edge. A separating hinge and UIKit's own bar retain their layouts.
  if (!root.dataset.foldPosture && aspect >= 4 / 3 && available >= 320 && value?.portraitBottomSide) {
    return value.portraitBottomSide;
  }
  // Match the expanded content breakpoint for Android's wide tablet layout.
  const expanded = !ios && available >= 52.5 * parseFloat(style.fontSize);
  if (expanded) return 'left';
  if (aspect < 4 / 3 || available < 320) return null;
  // Keep the established left rail in Android book posture. In a flat phone
  // window, use the physical side with less system chrome, even in RTL.
  if (!ios && root.dataset.foldPosture === 'book') return 'left';
  if (!ios && left === right) return root.dir === 'rtl' ? 'left' : 'right';
  return left <= right ? 'left' : 'right';
}

interface AndroidFoldLayout {
  readonly viewport: Readonly<IosViewportFrame> | null;
  readonly regions: readonly Readonly<ReservedRegion>[];
}
let androidFoldLayout: AndroidFoldLayout = { viewport: null, regions: [] };
let androidFoldLayoutKey = '';

/** Read the full CSS-space snapshot on polaris-fold-layout-change. */
export function getAndroidFoldLayout(): AndroidFoldLayout {
  return androidFoldLayout;
}

/** Active native divisions share the existing reserved-region CSS coordinates,
 * including visual viewport offsets/zoom, before navigation and page padding. */
export function applyNativeFoldLayout(value: IosViewportValue | null): void {
  const root = document.documentElement;
  const android = root.dataset.mobileOs === 'android';
  const visual = window.visualViewport;
  const viewport: IosViewportFrame = { x: visual?.offsetLeft ?? 0, y: visual?.offsetTop ?? 0,
    width: visual?.width ?? window.innerWidth, height: visual?.height ?? window.innerHeight, scale: visual?.scale || 1 };
  const converted = value ? iosRegionsInCss(value, root.clientWidth, viewport) : [];
  const regions = android ? converted.filter((r) => [r.x, r.y, right(r), bottom(r)].every(finite)) : converted;
  const divisions = regions.filter((r) => r.kind === 'division');
  const isHorizontal = (region: ReservedRegion) => region.orientation === 'horizontal' ||
    (region.orientation !== 'vertical' && region.width > region.height);
  const factor = value ? root.clientWidth / value.width / viewport.scale : 0;
  const multiple = android && divisions.length > 1;
  // Prefer the topmost interior split, independent of Android report order.
  const tabletopLimit = viewport.y + (value?.height ?? 0) * factor;
  const tabletop = multiple
    ? divisions.filter(region => isHorizontal(region) && region.y > viewport.y && bottom(region) < tabletopLimit)
        .sort((a, b) => a.y - b.y || b.height - a.height || Number(!!b.isFlatHinge) - Number(!!a.isFlatHinge))
    : [];
  // Android book navigation sits on the left. Select its nearest division
  // from geometry, not from the order of the reported features.
  const bookLimit = viewport.x + (value?.width ?? 0) * factor;
  const bookPrimary = multiple && !tabletop.length
    ? divisions.filter(region => !isHorizontal(region) && region.x > viewport.x && right(region) < bookLimit)
        .sort((a, b) => a.x - b.x || b.width - a.width)[0]
    : undefined;
  const primary = multiple ? tabletop[0] ?? bookPrimary : divisions[0];
  const horizontal = primary && isHorizontal(primary);
  const flatHinge = horizontal && primary.isFlatHinge === true;
  // The legacy shell can occupy either outside pane. Measure the lower one
  // from the last hinge and publish that actual hinge if the lower pane wins.
  const lower = tabletop.length > 1
    ? tabletop.reduce((last, item) => bottom(item) > bottom(last) ? item : last)
    : primary;
  const visibleBottom = Math.min(tabletopLimit, bottom(viewport));
  const lowerPane = flatHinge && lower.isFlatHinge &&
    visibleBottom - Math.max(viewport.y, bottom(lower)) > Math.max(0, primary.y - viewport.y);
  const division = lowerPane ? lower : primary;
  const origin = horizontal ? viewport.y : viewport.x;
  const start = division ? horizontal ? division.y : division.x : 0;
  const gap = division ? horizontal ? division.height : division.width : 0;
  const limit = value ? origin + (horizontal ? value.height : value.width) * factor : 0;
  const end = start + gap;
  const fits = flatHinge ? lowerPane || Math.min(visibleBottom, start) > viewport.y : start > origin && end < limit;
  const posture = division && finite(factor) && factor > 0 && finite(start) && finite(gap) && finite(limit) && fits
    ? horizontal ? 'tabletop' : 'book' : '';
  const layoutKey = () => [
    root.dataset.foldPosture ?? '', root.dataset.foldBookOccluding ?? 'clear',
    ...['--fold-start', '--fold-end', '--fold-book-start', '--fold-book-end']
      .map(key => root.style.getPropertyValue(key)),
  ].join(':');
  const previous = layoutKey();
  const usesLowerPane = Boolean(posture && lowerPane);
  const paneChanged = (root.dataset.foldLowerPane !== undefined) !== usesLowerPane;
  if (paneChanged) {
    if (usesLowerPane) root.dataset.foldLowerPane = '';
    else delete root.dataset.foldLowerPane;
  }
  if (posture) {
    root.dataset.foldPosture = posture;
    root.style.setProperty('--fold-start', `${start}px`);
    root.style.setProperty('--fold-end', `${end}px`);
    root.style.setProperty('--fold-gap', `${gap}px`);
  } else {
    delete root.dataset.foldPosture;
    for (const key of ['--fold-start', '--fold-end', '--fold-gap']) root.style.removeProperty(key);
  }
  // Keep navigation and its popup anchored to the primary division. Book
  // content reuses the two outside tracks without covering another hinge.
  const book = posture === 'book' ? divisions.filter(r =>
    !isHorizontal(r) && r.x > origin && right(r) < limit) : [];
  // An interval between two zero-width creases is not itself a hidden area.
  if (book.some(r => r.width > 0)) root.dataset.foldBookOccluding = '';
  else delete root.dataset.foldBookOccluding;
  if (book.length > 1) {
    root.dataset.foldBookMulti = '';
    root.style.setProperty('--fold-book-start', `${Math.min(...book.map(r => r.x))}px`);
    root.style.setProperty('--fold-book-end', `${Math.max(...book.map(right))}px`);
  } else {
    delete root.dataset.foldBookMulti;
    root.style.removeProperty('--fold-book-start');
    root.style.removeProperty('--fold-book-end');
  }
  const next = layoutKey();
  let regionsChanged = false;
  if (android) {
    const key = regions.length ? JSON.stringify([viewport, regions.map((region) => JSON.stringify(region)).sort()]) : '';
    regionsChanged = key !== androidFoldLayoutKey;
    androidFoldLayoutKey = key;
    androidFoldLayout = { viewport: regions.length ? viewport : null, regions };
  }
  if (next !== previous || paneChanged || regionsChanged) window.dispatchEvent(new Event('polaris-fold-layout-change'));
}

/** Android publishes separating fold and hinge divisions in WebView pixels, through the same
 * raw viewport shape as UIKit. No native report means ordinary window layout. */
export function installAndroidFoldLayout(): () => void {
  if (document.documentElement.dataset.mobileOs !== 'android') return () => {};
  return installNativeLayout(false);
}

/** Recompute from raw UIKit points after WebKit settles or zooms, even at the
 * same native sequence. innerWidth can still hold the old rotation/zoom width. */
export function refreshNativeViewportCss(): { width: number; height: number } | null {
  const root = document.documentElement;
  if (root.dataset.mobileOs !== 'ios' || root.dataset.iosLayoutSource !== 'uikit-viewport') return null;
  const value = readIosViewport(window.__polarisIosViewport?.value);
  const width = root.clientWidth;
  if (!value || !finite(width) || width <= 0) return null;
  const factor = width / value.width;
  const height = value.height * factor;
  if (!finite(factor) || factor <= 0 || !finite(height) || height <= 0) return null;
  for (const [edge, key] of [['t', 'top'], ['r', 'right'], ['b', 'bottom'], ['l', 'left']] as const) {
    const inset = value[key];
    const converted = inset === undefined ? undefined : inset * factor;
    if (finite(converted)) root.style.setProperty(`--safe-${edge}`, `${converted}px`);
  }
  if (value.keyboardVisibleBottom !== undefined) {
    root.style.setProperty('--ios-keyboard-visible-bottom', `${Math.min(value.height, value.keyboardVisibleBottom) * factor}px`);
  }
  return { width, height };
}

/** offsetTop/Left locate the visible area in layout coordinates, just as the keyboard form layer does. */
export function iosRegionsInCss(value: IosViewportValue, layoutWidth: number, viewport: IosViewportFrame): ReservedRegion[] {
  const factor = layoutWidth / value.width / viewport.scale;
  if (!finite(factor) || factor <= 0) return [];
  return value.reservedRegions.map((r) => ({ ...r,
    x: viewport.x + r.x * factor, y: viewport.y + r.y * factor,
    width: r.width * factor, height: r.height * factor }));
}

/** A zero-thickness division is a barrier when a target straddles it, not an empty occlusion. */
export function intersectsReserved(rect: LayoutRect, region: ReservedRegion): boolean {
  const x = region.width === 0
    ? rect.x < region.x && right(rect) > region.x
    : rect.x < right(region) && right(rect) > region.x;
  const y = region.height === 0
    ? rect.y < region.y && bottom(rect) > region.y
    : rect.y < bottom(region) && bottom(rect) > region.y;
  return x && y;
}

export function intersectRects(a: LayoutRect, b: LayoutRect): LayoutRect | null {
  const x = Math.max(a.x, b.x), y = Math.max(a.y, b.y);
  const width = Math.min(right(a), right(b)) - x, height = Math.min(bottom(a), bottom(b)) - y;
  return width > 0 && height > 0 ? { x, y, width, height } : null;
}

function contains(a: LayoutRect, b: LayoutRect): boolean {
  return a.x <= b.x && a.y <= b.y && right(a) >= right(b) && bottom(a) >= bottom(b);
}

/** Candidate rectangles belong to one component's containing block, never to the shell as a whole. */
export function avoidReserved(
  target: LayoutRect, bounds: LayoutRect, regions: readonly ReservedRegion[], minimum = { width: 48, height: 48 },
): { frame: LayoutRect; available: LayoutRect } | null {
  if (![target, bounds].every((r) => [r.x, r.y, r.width, r.height].every(finite) && r.width > 0 && r.height > 0) ||
    !finite(minimum.width) || !finite(minimum.height) || minimum.width <= 0 || minimum.height <= 0) return null;
  if (contains(bounds, target) && !regions.some((r) => intersectsReserved(target, r))) return { frame: target, available: bounds };
  let free = [bounds];
  for (const region of regions) {
    const next = free.flatMap((r) => {
      if (!intersectsReserved(r, region)) return [r];
      return [
        { x: r.x, y: r.y, width: region.x - r.x, height: r.height },
        { x: right(region), y: r.y, width: right(r) - right(region), height: r.height },
        { x: r.x, y: r.y, width: r.width, height: region.y - r.y },
        { x: r.x, y: bottom(region), width: r.width, height: bottom(r) - bottom(region) },
      ].filter((part) => part.width >= minimum.width && part.height >= minimum.height && contains(r, part));
    });
    free = next.filter((r, index) => !next.some((other, i) => i !== index && contains(other, r) &&
      (other.width > r.width || other.height > r.height || i < index)));
    if (!free.length) return null;
  }
  const candidates = free.filter((r) => r.width >= minimum.width && r.height >= minimum.height).map((available) => {
    const width = Math.min(target.width, available.width), height = Math.min(target.height, available.height);
    const frame = { x: clamp(target.x, available.x, right(available) - width),
      y: clamp(target.y, available.y, bottom(available) - height), width, height };
    return { frame, available };
  });
  candidates.sort((a, b) => {
    const loss = (r: LayoutRect): number => 1 - r.width * r.height / (target.width * target.height);
    const distance = (r: LayoutRect): number => (r.x - target.x) ** 2 + (r.y - target.y) ** 2;
    return loss(a.frame) - loss(b.frame) || distance(a.frame) - distance(b.frame);
  });
  return candidates.find((c) => !regions.some((r) => intersectsReserved(c.frame, r))) ?? null;
}

export const FORM_TEXT_ENTRY = [
  'input:not([readonly], :disabled, [type="button"], [type="checkbox"], [type="color"], [type="file"], [type="hidden"], [type="image"], [type="radio"], [type="range"], [type="reset"], [type="submit"])',
  'textarea:not([readonly], :disabled)',
  '[contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"]',
].join(',');

/** Reveal only the still-focused editor in its own scrollport, never the page. */
export function revealFocusedFormField(win: Window, focused: Element | null): void {
  if (!(focused instanceof HTMLElement) || win.document.activeElement !== focused ||
    !focused.matches(FORM_TEXT_ENTRY) || focused.closest('[hidden], [inert]') ||
    !focused.getClientRects().length) return;
  const body = focused.closest<HTMLElement>('.m-form-body');
  if (!body) return;
  const panel = focused.closest<HTMLElement>('.m-form-panel');
  const scroller = win.getComputedStyle(body).overflowY === 'visible' ? panel : body;
  if (!scroller || scroller.scrollHeight <= scroller.clientHeight) return;
  const field = focused.getBoundingClientRect();
  const fieldStyle = win.getComputedStyle(focused);
  // Outlines paint outside the border box returned by getBoundingClientRect.
  const outline = fieldStyle.outlineStyle === 'none' ? 0 : Math.max(0,
    (Number.parseFloat(fieldStyle.outlineWidth) || 0) +
    (Number.parseFloat(fieldStyle.outlineOffset) || 0),
  );
  const fieldTop = field.top - outline;
  const fieldBottom = field.bottom + outline;
  const bounds = scroller.getBoundingClientRect();
  const scrollerStyle = win.getComputedStyle(scroller);
  // The scrollport excludes its border, when present.
  const top = bounds.top + (Number.parseFloat(scrollerStyle.borderTopWidth) || 0);
  const innerBottom = bounds.bottom - (Number.parseFloat(scrollerStyle.borderBottomWidth) || 0);
  const footer = panel?.querySelector<HTMLElement>('.m-form-foot');
  const bottom = scroller === panel && footer && win.getComputedStyle(footer).position === 'sticky'
    ? Math.min(innerBottom, footer.getBoundingClientRect().top)
    : innerBottom;
  if (fieldTop < top) scroller.scrollTop += fieldTop - top;
  else if (fieldBottom > bottom) {
    scroller.scrollTop += Math.min(fieldBottom - bottom, fieldTop - top);
  }
}

const BAR_CSS = ['--ios-nav-space', '--ios-nav-width', '--ios-nav-height',
  '--ios-nav-top', '--ios-nav-left', '--ios-nav-right'] as const;
type BarCss = Record<(typeof BAR_CSS)[number], number>;

/** UIKit stands its bar on the side only on foldables. Other phones get the same strip in landscape for the Web rail. */
function withPhoneRail(root: HTMLElement, value: IosViewportValue | null, rail: 'left' | 'right' | null): IosViewportValue | null {
  if (!value || !rail || value.verticalBarSide !== 'unspecified' || rail !== value.portraitBottomSide ||
      root.hasAttribute('data-ios-pad')) return value;
  const strip = 80, edge = 16; // The capsule stands at the outer end of the strip, clear of the screen edge.
  return { ...value, verticalBarSide: rail, verticalBarLayout: {
    frame: { x: rail === 'left' ? edge : value.width - strip, y: 0, width: strip - edge, height: value.height },
  } };
}

function placeNativeBar(
  root: HTMLElement, native: IosViewportValue | null, rail: 'left' | 'right' | null,
  viewport: IosViewportFrame, regions: ReservedRegion[],
): { css: BarCss; fitsBack: boolean } | null {
  if (!rail || !native?.verticalBarLayout || native.verticalBarSide !== rail ||
    root.dataset.foldPosture === 'tabletop' || viewport.scale !== 1 || viewport.x !== 0 || viewport.y !== 0) return null;
  const width = root.clientWidth, scale = width / native.width;
  const top = (native.top ?? 0) * scale;
  const low = Math.min(viewport.height, (native.height - (native.bottom ?? 0)) * scale);
  const edge = (native[rail] ?? 0) * scale;
  const toCss = (r: LayoutRect): LayoutRect => ({ x: r.x * scale, y: r.y * scale, width: r.width * scale, height: r.height * scale });
  const guide = toCss(native.verticalBarLayout.frame);
  if (guide.x < 0 || right(guide) > width + 0.01) return null;
  const space = Math.max(edge, rail === 'left' ? right(guide) : width - guide.x);
  if (space > width / 2) return null;
  const status = native.verticalBarLayout.statusBar && toCss(native.verticalBarLayout.statusBar);
  const topOfTabs = status && intersectRects(guide, status) ? Math.max(top, bottom(status)) : top;
  const bounds = intersectRects(guide, { x: 0, y: topOfTabs, width, height: low - topOfTabs });
  const tap = Number.parseFloat(getComputedStyle(root).getPropertyValue('--tap-min')) || 48;
  if (!bounds || guide.width < tap || bounds.width + 0.01 < guide.width || bounds.height < tap) return null;
  const clear = avoidReserved(bounds, bounds, regions, { width: bounds.width, height: tap });
  if (!clear) return null;
  const { frame } = clear;
  const innerX = rail === 'left' ? 0 : width - space;
  return {
    // Leave a full touch target for a tab below Back even in a short scrollport.
    fitsBack: frame.height >= 2 * tap,
    css: {
      '--ios-nav-space': space,
      '--ios-nav-width': frame.width,
      '--ios-nav-height': frame.height,
      '--ios-nav-top': frame.y - top,
      '--ios-nav-left': Math.max(0, frame.x - innerX),
      '--ios-nav-right': Math.max(0, innerX + space - right(frame)),
    },
  };
}

function setNativeBarCss(root: HTMLElement, bar: ReturnType<typeof placeNativeBar>): void {
  const state = bar ? (bar.fitsBack ? '' : 'short') : undefined;
  if (root.dataset.iosNativeBar !== state) {
    if (state === undefined) delete root.dataset.iosNativeBar;
    else root.dataset.iosNativeBar = state;
  }
  for (const key of BAR_CSS) {
    const css = bar ? `${bar.css[key]}px` : '';
    if (root.style.getPropertyValue(key) === css) continue;
    if (bar) root.style.setProperty(key, css);
    else root.style.removeProperty(key);
  }
}

// Rule sheets also share the measured window on either side of a UIKit rail.
const BOOK_SHEETS = '.h-sheet,.mc-sheet,.mn-sheet,.m-form-panel,.m-select-panel,:is([data-fold-posture="book"],[data-ios-native-bar]) .mr-sheet';
const TARGETS = `.m-nav,.m-pending-slot,.m-toast-host,.rc-section,${BOOK_SHEETS}`;
const OWNED = ['--ios-region-left', '--ios-region-top', '--ios-region-bottom', '--ios-region-width', '--ios-region-height', '--ios-region-align', '--resource-sheet-left'];
const rectOf = (el: Element): LayoutRect => {
  const r = el.getBoundingClientRect();
  return { x: r.left, y: r.top, width: r.width, height: r.height };
};
const actionRect = (el: HTMLElement): LayoutRect => {
  const r = rectOf(el), style = getComputedStyle(el);
  const outline = document.activeElement === el && style.outlineStyle !== 'none'
    ? Math.max(0, (Number.parseFloat(style.outlineWidth) || 0) + (Number.parseFloat(style.outlineOffset) || 0)) : 0;
  return { x: r.x - outline, y: r.y - outline, width: r.width + outline * 2, height: r.height + outline * 2 };
};

function bottomNavAtSafeEdge(
  root: HTMLElement, native: IosViewportValue | null, windowHeight: number | undefined,
  viewport: IosViewportFrame, regions: ReservedRegion[],
): HTMLElement | null {
  if (!native?.bottom || !windowHeight || viewport.scale !== 1 || viewport.x !== 0 || viewport.y !== 0) return null;
  const shell = root.querySelector<HTMLElement>('.m-shell[data-navigation="visible"]');
  const nav = shell?.querySelector<HTMLElement>('.m-nav');
  if (!shell || !nav || Math.abs(bottom(rectOf(shell)) - windowHeight) >= 1) return null;
  // The shell can paint to the window edge. Only the buttons must fit the visible viewport.
  const touchBottom = (native.height - native.bottom) * (windowHeight / native.height);
  if (touchBottom <= 0 || viewport.height + 1 <= touchBottom) return null;
  if (regions.length === 0) return nav;
  const bounds = rectOf(nav), style = getComputedStyle(nav);
  // Use the uncompressed minimum even while compact, and include taller text without the paint-only inset.
  const contentHeight = bounds.height - Number.parseFloat(style.paddingBottom) - Number.parseFloat(style.borderTopWidth);
  const rowHeight = Math.max(Number.parseFloat(style.getPropertyValue('--nav-h')), contentHeight);
  const row = { ...bounds, y: touchBottom - rowHeight, height: rowHeight };
  return regions.some(region => region.kind === 'division' || intersectsReserved(row, region)) ? null : nav;
}

/** Install only on the native iOS entry. All adjustment stays in existing nodes and containing blocks. */
export function installIosLayout(onApplied: () => void = () => {}): () => void {
  if (document.documentElement.dataset.mobileOs !== 'ios') return () => {};
  return installNativeLayout(true, onApplied);
}

/** Bind already-reported book geometry before Home is first painted. */
export function layoutHomeBook(flow: HTMLElement, root: HTMLElement | null): void {
  const lanes = flow.querySelectorAll<HTMLElement>(':scope > .h-home-lane');
  if (root) {
    const style = getComputedStyle(root);
    const start = Number.parseFloat(style.getPropertyValue('--fold-start'));
    const end = Number.parseFloat(style.getPropertyValue('--fold-end'));
    const { left, right } = flow.getBoundingClientRect();
    if (end >= start && start < right && end > left) {
      const leftPane = Math.max(0, start - left - 8);
      const rightPane = Math.max(0, right - end - 8);
      const [before, after] = style.direction === 'rtl' ? [rightPane, leftPane] : [leftPane, rightPane];
      const flowStyle = getComputedStyle(flow);
      const trackStart = Number.parseFloat(flowStyle.getPropertyValue('--book-reading-start'));
      const trackEnd = Number.parseFloat(flowStyle.getPropertyValue('--book-reading-end'));
      // A full-width book page already measures both tracks after the rail and
      // page gutters. Retain the native geometry path when no tracks are provided.
      const hasReadingTracks = trackStart > 0 && trackEnd > 0;
      const [first, last] = hasReadingTracks ? [trackStart, trackEnd] : [before, after];
      const minimum = 18 * Number.parseFloat(style.fontSize);
      // Multi-hinge books already validate both outer reading tracks in the
      // shell. Don't apply a second, wider cutoff to those same panes.
      const split = hasReadingTracks && root.dataset.foldBookMulti !== undefined ||
        first >= minimum && last >= minimum;
      flow.style.setProperty('--home-book-columns', `${first}px minmax(0, 1fr) ${last}px`);
      flow.dataset.homeBook = split ? 'split' : first >= last ? 'start' : 'end';
      const host = flow.closest('.m-screen-viewport')?.getBoundingClientRect();
      if (host) {
        for (const lane of lanes) {
          const frame = lane.getBoundingClientRect();
          lane.style.setProperty('--home-sheet-left', `${Math.max(0, frame.left - host.left)}px`);
          lane.style.setProperty('--home-sheet-right', `${Math.max(0, host.right - frame.right)}px`);
        }
      }
      return;
    }
  }
  if (flow.dataset.homeBook === undefined) return;
  delete flow.dataset.homeBook;
  flow.style.removeProperty('--home-book-columns');
  for (const lane of lanes) {
    lane.style.removeProperty('--home-sheet-left');
    lane.style.removeProperty('--home-sheet-right');
  }
}

/** Native chrome/panels share avoidance; connect-action repair remains iOS-only. */
function installNativeLayout(ios: boolean, onApplied: () => void = () => {}): () => void {
  const root = document.documentElement;
  const event = ios ? 'polaris-ios-viewport-change' : 'polaris-android-viewport-change';
  const tracked = new Set<HTMLElement>();
  let raf = 0, disposed = false, nativeSequence = -1, critical = false;
  let criticalRow: HTMLElement | null = null;
  let criticalAction: HTMLElement | null = null;
  let homeFlow: HTMLElement | null = null;
  const clear = (el: HTMLElement): void => {
    for (const key of OWNED) el.style.removeProperty(key);
    delete el.dataset.iosReservedAdjusted;
    delete el.dataset.iosReservedUnresolved;
    delete el.dataset.iosReservedShort;
    delete el.dataset.iosReservedTiny;
  };
  const schedule = (): void => {
    if (!disposed && !raf) raf = window.requestAnimationFrame(update);
  };
  const resize = new ResizeObserver(schedule);
  const refreshTargets = (): void => {
    const next = new Set(document.querySelectorAll<HTMLElement>(ios ? TARGETS : '.m-nav,.m-pending-slot,.m-form-panel,.m-select-panel,.mc-sheet,.rc-section'));
    for (const el of tracked) if (!next.has(el)) { resize.unobserve(el); clear(el); tracked.delete(el); }
    for (const el of next) if (!tracked.has(el)) { tracked.add(el); resize.observe(el); }
  };
  const mutation = new MutationObserver((records) => {
    if (records.some((r) => r.type === 'childList' || r.attributeName === 'dir')) { refreshTargets(); schedule(); }
  });
  mutation.observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ['dir'] });

  function update(): void {
    raf = 0;
    if (disposed) return;
    const snapshot = ios ? window.__polarisIosViewport : window.__polarisAndroidViewport;
    if (snapshot && snapshot.sequence < nativeSequence) return;
    const value = ios
      ? root.dataset.iosLayoutSource === 'uikit-viewport' ? readIosViewport(snapshot?.value) : null
      : readAndroidViewport(snapshot?.value);
    applyNativeFoldLayout(value);
    root.toggleAttribute('data-android-multi-window', !ios && value?.multiWindow === true);
    const nativeViewport = ios ? refreshNativeViewportCss() : null;
    const rail = navigationRailSide(root, ios, value);
    if (rail && root.dataset.mobileNavigationRail !== rail) root.dataset.mobileNavigationRail = rail;
    else if (!rail) delete root.dataset.mobileNavigationRail;
    if (snapshot && snapshot.sequence !== nativeSequence) { nativeSequence = snapshot.sequence; critical = ios; }
    const visual = window.visualViewport;
    const scale = visual?.scale || 1;
    const nativeBottom = ios ? Number.parseFloat(getComputedStyle(root).getPropertyValue('--ios-keyboard-visible-bottom')) : NaN;
    const viewport: IosViewportFrame = { x: visual?.offsetLeft ?? 0, y: visual?.offsetTop ?? 0,
      width: visual?.width ?? window.innerWidth,
      height: Math.max(0, Math.min(visual?.height ?? window.innerHeight, Number.isFinite(nativeBottom) ? nativeBottom / scale : Infinity)), scale };
    const regions = value ? iosRegionsInCss(value, root.clientWidth, viewport) : [];
    const bookHinge = root.dataset.foldPosture === 'book'
      ? regions.find(region => region.kind === 'division' && (ios || region.orientation === 'vertical'))
      : undefined;
    const nativeBar = ios ? placeNativeBar(root, withPhoneRail(root, value, rail), rail, viewport, regions) : null;
    if (ios) setNativeBarCss(root, nativeBar);
    let railSheetPane: LayoutRect | null = null;
    let railSheetMaxHeight = viewport.height;
    let railSheetMaxWidth = 640;
    let railConnectionSheetMaxWidth = 600;
    if (nativeBar && value?.verticalBarSide === rail) {
      // The validated UIKit guide reserves space on its physical edge, independent of text direction.
      const space = nativeBar.css['--ios-nav-space'];
      const geometry = getComputedStyle(root);
      const gap = Number.parseFloat(geometry.getPropertyValue('--sp-2')) || 8;
      const ratio = Number.parseFloat(geometry.getPropertyValue('--mobile-rail-sheet-max-ratio')) || .85;
      railSheetMaxHeight = viewport.height * ratio;
      railSheetMaxWidth = Number.parseFloat(geometry.getPropertyValue('--mobile-rail-sheet-max-width')) || 640;
      railConnectionSheetMaxWidth = Number.parseFloat(geometry.getPropertyValue('--mobile-rail-log-sheet-max-width')) || 600;
      const left = (rail === 'left' ? viewport.x + space : bookHinge ? right(bookHinge) : viewport.x) + gap;
      const end = (rail === 'left' ? bookHinge?.x ?? right(viewport) : right(viewport) - space) - gap;
      const nativeScale = value && value.width > 0 ? root.clientWidth / value.width / viewport.scale : 1;
      const nativeSafeBottom = value ? (value.height - (value.bottom ?? 0)) * nativeScale : bottom(viewport);
      const height = Math.max(0, Math.min(bottom(viewport), nativeSafeBottom) - viewport.y);
      if (end > left && height > 0) railSheetPane = { ...viewport, x: left, width: end - left, height };
    }
    const bookFlow = root.dataset.foldPosture === 'book'
      ? document.querySelector<HTMLElement>('.h-flow:has(> .h-home-lane)')
      : null;
    if (bookFlow !== homeFlow) {
      if (homeFlow) { resize.unobserve(homeFlow); layoutHomeBook(homeFlow, null); }
      homeFlow = bookFlow;
      if (homeFlow) resize.observe(homeFlow);
    }
    if (homeFlow) layoutHomeBook(homeFlow, root);
    if (criticalAction && (!regions.length || !criticalAction.isConnected)) {
      delete criticalAction.dataset.iosReservedUnresolved;
      criticalAction = null;
    }
    if ((critical || !regions.length) && criticalRow) { clear(criticalRow); criticalRow = null; }
    refreshTargets();
    // Restore baseline in this coalesced frame before measuring; no intermediate state is painted.
    for (const el of tracked) clear(el);
    const bottomNav = ios && !rail ? bottomNavAtSafeEdge(root, value, nativeViewport?.height, viewport, regions) : null;
    if (ios) {
      root.toggleAttribute('data-ios-bottom-nav-edge', bottomNav !== null);
      root.toggleAttribute('data-ios-inner-flat-portrait', isIosInnerFlatPortrait());
    }
    let changed = false;
    const appliedBounds = new Map<HTMLElement, LayoutRect>();
    const order = (el: HTMLElement): number => el.matches('.m-nav') ? 0 : el.matches('.m-pending-slot') ? 1 : 2;
    // Flow chrome reserves its space first; overlays then measure their real, updated owner.
    for (const el of [...tracked].sort((a, b) => order(a) - order(b))) {
      // Shared sheet material owns the chosen tabletop pane; generic
      // reserved-region avoidance must not move it to the other display or
      // reintroduce the zero-width divider in a clear-book row policy.
      if (el === bottomNav || el.matches('[data-tabletop-sheet],[data-book-editor-sheet],[data-book-editor-picker],[data-book-opener-pane],[data-book-flat-short-sheet],[data-book-clear-policy-sheet]')) continue;
      const target = rectOf(el);
      if (el.matches('.rc-section')) {
        // Keep each resource group and its action sheet in one usable pane while the page scrolls.
        const owner = el.closest('.m-screen-viewport');
        if (!owner || !bookHinge) continue;
        const horizontal = { ...target, y: bookHinge.y, height: 1 };
        // Even when the containing page already clears the hinge, the fixed
        // resource sheet still needs the pane's explicit width and origin.
        const frame = intersectsReserved(horizontal, bookHinge)
          ? avoidReserved(horizontal, horizontal, [bookHinge], { width: 48, height: 1 })?.frame
          : horizontal;
        if (!frame) continue;
        const { x, width } = frame;
        el.style.setProperty('--ios-region-left', `${x - target.x}px`);
        el.style.setProperty('--ios-region-width', `${width}px`);
        el.style.setProperty('--resource-sheet-left', `${x - rectOf(owner).x}px`);
        el.dataset.iosReservedAdjusted = 'true';
        continue;
      }
      const connectionSheet = el.matches('.mc-sheet');
      const rulesSheet = el.matches('.mr-sheet');
      // Without UIKit placement, the log More sheet stays with its controls.
      const logControls = connectionSheet && bookHinge ? el.closest('.mc[data-log-book]')?.querySelector('.mc-top') : null;
      const barPane = el.matches(BOOK_SHEETS) ? railSheetPane : null;
      const needsAvoidance = logControls || regions.some((r) => intersectsReserved(target, r));
      if (!target.width || !target.height || (!barPane && !needsAvoidance)) continue;
      const isNav = el.matches('.m-nav'), isPending = el.matches('.m-pending-slot');
      const rail = isNav && getComputedStyle(el).flexDirection === 'column';
      const owner = connectionSheet || rulesSheet || el.matches('.m-form-panel,.mn-sheet,.m-select-panel') ? el.parentElement
        : el.closest<HTMLElement>('.m-scroll') ?? document.querySelector<HTMLElement>('.m-scroll');
      let bounds = owner ? intersectRects(rectOf(owner), viewport) : null;
      const homeLane = el.matches('.h-sheet') ? el.closest('.h-flow[data-home-book] > .h-home-lane') : null;
      if (bounds && el.matches('.mn-sheet')) {
        const scroll = el.closest<HTMLElement>('.m-scroll');
        if (scroll) bounds = intersectRects(bounds, rectOf(scroll));
      }
      if (isNav || isPending) {
        // Flow chrome can reserve vertical space, but cannot move into another column's text.
        bounds = { x: target.x, y: rail ? target.y : viewport.y,
          width: target.width, height: rail ? Math.min(target.height, bottom(viewport) - target.y)
            : Math.min(bottom(target), bottom(viewport)) - viewport.y };
      }
      if (!bounds) { el.dataset.iosReservedUnresolved = 'true'; continue; }
      if (el.matches('.m-form-panel,.m-select-panel')) {
        const style = getComputedStyle(owner!);
        const top = Number.parseFloat(style.paddingTop) || 0, low = Number.parseFloat(style.paddingBottom) || 0;
        bounds = { ...bounds, y: bounds.y + top, height: Math.max(0, bounds.height - top - low) };
      }
      const panel = el.matches('.m-form-panel');
      const select = el.matches('.m-select-panel');
      const panelStyle = getComputedStyle(el);
      const footer = panel ? el.querySelector<HTMLElement>('.m-form-foot') : null;
      const buttons = footer?.querySelectorAll('button').length ?? 0;
      const padding = (Number.parseFloat(panelStyle.paddingLeft) || 0) + (Number.parseFloat(panelStyle.paddingRight) || 0);
      const gap = footer ? Number.parseFloat(getComputedStyle(footer).gap) || 0 : 0;
      const minimumWidth = rail ? target.width : panel ? Math.min(target.width, padding + buttons * 48 + Math.max(0, buttons - 1) * gap)
        : select ? Math.min(target.width, padding + 48) : Math.min(48, target.width);
      const minimumHeight = Math.max(Math.min(48, target.height), Number.parseFloat(panelStyle.minHeight) || 0);
      const preferred = barPane && intersectRects(bounds, barPane);
      if (preferred) {
        // Match the bottom rail spacing: keep the sheet anchored to its safe
        // bottom, letting long content scroll inside rather than consume the pane.
        const editorCap = el.hasAttribute('data-landscape-form-sheet')
          ? Number.parseFloat(panelStyle.getPropertyValue('--m-sheet-landscape-cap')) : NaN;
        const height = Math.min(preferred.height, Number.isFinite(editorCap) ? editorCap : railSheetMaxHeight);
        preferred.y += preferred.height - height;
        preferred.height = height;
      }
      const requiredWidth = Math.max(minimumWidth, Math.min(target.width, padding + 48));
      const width = preferred ? Math.min(preferred.width,
        Math.max(requiredWidth, connectionSheet ? railConnectionSheetMaxWidth : railSheetMaxWidth)) : target.width;
      const railTarget = preferred ? { ...target, x: Math.round(preferred.x + (preferred.width - width) / 2), width } : target;
      let result = preferred && avoidReserved(railTarget, preferred, regions, { width: requiredWidth, height: minimumHeight });
      if (preferred && result) {
        bounds = preferred;
      } else {
        if (!needsAvoidance) continue;
        const pane = homeLane ?? logControls;
        if (pane) {
          const { x, width } = rectOf(pane);
          bounds = intersectRects(bounds, { ...bounds, x, width });
        }
        result = bounds && avoidReserved(target, bounds, regions, { width: minimumWidth, height: minimumHeight });
      }
      if (!bounds || !result) { el.dataset.iosReservedUnresolved = 'true'; continue; }
      const { frame, available } = result;
      // A fixed home sheet may use the viewport rather than m-scroll as its
      // CSS containing block. Its baseline edges and resolved offsets reveal
      // the actual anchors without assuming offsetParent behavior in WebKit.
      const fixedOwner = el.matches('.h-sheet') && panelStyle.position === 'fixed';
      const origin = owner ? rectOf(owner) : viewport;
      const leftAnchor = fixedOwner && !homeLane ? target.x - (Number.parseFloat(panelStyle.left) || 0) : origin.x;
      const bottomAnchor = fixedOwner ? bottom(target) + (Number.parseFloat(panelStyle.bottom) || 0) : bottom(origin);
      const panelLeft = connectionSheet ? available.x + (available.width - frame.width) / 2 : frame.x;
      el.style.setProperty('--ios-region-left', `${Math.max(0, panelLeft - (isNav || isPending ? target.x : leftAnchor))}px`);
      el.style.setProperty('--ios-region-top', `${Math.max(0, frame.y - target.y)}px`);
      const anchorBottom = isNav || isPending ? bottom(target) : panel && ios ? bottom(bounds) : bottomAnchor;
      el.style.setProperty('--ios-region-bottom', `${Math.max(0, anchorBottom - bottom(connectionSheet ? available : frame))}px`);
      el.style.setProperty('--ios-region-width', `${frame.width}px`);
      el.style.setProperty('--ios-region-height', `${available.height}px`);
      const shell = el.closest('.m-shell');
      el.style.setProperty('--ios-region-align', getComputedStyle(shell ?? owner ?? root).direction === 'rtl' ? 'end' : 'start');
      el.dataset.iosReservedAdjusted = rail ? 'rail' : 'true';
      appliedBounds.set(el, bounds);
      if (panel) {
        const font = Number.parseFloat(getComputedStyle(root).fontSize) || 16;
        if (available.height < 15 * font) el.dataset.iosReservedShort = 'true';
        if (available.height < 6.5 * font) el.dataset.iosReservedTiny = 'true';
      }
      changed = true;
    }
    if (ios && critical && regions.length && !document.querySelector('.m-form-panel,.m-select-panel,.h-sheet,.mn-sheet')) {
      const action = document.querySelector<HTMLElement>('[data-write-control="connect"]');
      const scroller = action?.closest<HTMLElement>('.m-scroll');
      if (action && scroller) {
        if (criticalAction && criticalAction !== action) delete criticalAction.dataset.iosReservedUnresolved;
        criticalAction = action;
        const target = actionRect(action), bounds = intersectRects(rectOf(scroller), viewport);
        if (bounds && regions.some((r) => intersectsReserved(target, r))) {
          let result = avoidReserved(target, bounds, regions, { width: target.width, height: target.height });
          if (!result || result.frame.x !== target.x) {
            const row = action.closest<HTMLElement>('.h-nodetop');
            const rowRect = row ? rectOf(row) : null;
            const local = rowRect ? { ...bounds, x: rowRect.x, width: rowRect.width } : null;
            const narrow = local ? avoidReserved(target, local, regions, { width: 48, height: target.height }) : null;
            if (row && rowRect && narrow && narrow.available.width < rowRect.width) {
              row.style.setProperty('--ios-region-left', `${Math.ceil(Math.max(0, narrow.available.x - rowRect.x))}px`);
              row.style.setProperty('--ios-region-width', `${Math.floor(narrow.available.width)}px`);
              row.dataset.iosReservedAdjusted = 'row';
              criticalRow = row;
              const adjusted = actionRect(action);
              result = avoidReserved(adjusted, bounds, regions, { width: adjusted.width, height: adjusted.height });
            }
          }
          // Only a vertical scroll within the same existing list; never translate a button over siblings.
          const current = actionRect(action);
          if (result && result.frame.x === current.x) {
            // A geometry repair must not inherit the list's optional smooth-scroll animation.
            const oldBehavior = scroller.style.scrollBehavior;
            scroller.style.scrollBehavior = 'auto';
            scroller.scrollTop += current.y - result.frame.y;
            if (oldBehavior) scroller.style.scrollBehavior = oldBehavior;
            else scroller.style.removeProperty('scroll-behavior');
            const actual = actionRect(action);
            if (regions.some((r) => intersectsReserved(actual, r)) || !contains(bounds, actual)) action.dataset.iosReservedUnresolved = 'true';
            else delete action.dataset.iosReservedUnresolved;
          }
          else action.dataset.iosReservedUnresolved = 'true';
        } else delete action.dataset.iosReservedUnresolved;
        critical = false;
      }
    }
    // CSS reflow can increase a component's intrinsic height. Report unresolved
    // geometry honestly instead of treating a predicted frame as proof.
    for (const el of tracked) {
      if (el.hasAttribute('data-tabletop-sheet')) continue;
      const rect = rectOf(el), ownerBounds = appliedBounds.get(el);
      if (regions.some((r) => intersectsReserved(rect, r)) || (ownerBounds && !contains(ownerBounds, rect))) el.dataset.iosReservedUnresolved = 'true';
    }
    if (!regions.length) critical = false;
    if (changed) onApplied();
  }
  const focus = (event: FocusEvent): void => {
    if (ios && event.target instanceof Element && event.target.closest('[data-write-control="connect"]')) critical = true;
    schedule();
  };
  window.addEventListener(event, schedule);
  window.addEventListener('resize', schedule);
  window.visualViewport?.addEventListener('resize', schedule);
  window.visualViewport?.addEventListener('scroll', schedule);
  document.addEventListener('focusin', focus);
  // Resolve the rail before Settings first measures and selects a detail pane.
  update();
  return () => {
    disposed = true;
    window.cancelAnimationFrame(raf);
    resize.disconnect(); mutation.disconnect();
    for (const el of tracked) clear(el);
    if (homeFlow) layoutHomeBook(homeFlow, null);
    if (criticalRow) clear(criticalRow);
    if (criticalAction) delete criticalAction.dataset.iosReservedUnresolved;
    window.removeEventListener(event, schedule);
    window.removeEventListener('resize', schedule);
    window.visualViewport?.removeEventListener('resize', schedule);
    window.visualViewport?.removeEventListener('scroll', schedule);
    document.removeEventListener('focusin', focus);
    applyNativeFoldLayout(null);
    if (ios) setNativeBarCss(root, null);
    delete root.dataset.mobileNavigationRail;
    if (ios) {
      root.removeAttribute('data-ios-bottom-nav-edge');
      root.removeAttribute('data-ios-inner-flat-portrait');
    }
    else root.removeAttribute('data-android-multi-window');
  };
}
