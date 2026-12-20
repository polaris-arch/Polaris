/**
 * 移动端屏外壳（spec：`~/docs/polaris/design/mobile-kit/component-specs/mobile-screen-shell.md`）。
 *
 * 它拥有五件事，**每一屏都不该再自己做一遍**：
 *  1. 安全区（状态栏 / 手势条 / 横屏两侧刘海）；
 *  2. 纵向滚动（内容滚，底部导航不滚）；
 *  3. 断点（容器查询选出 compact / medium / expanded，并把 `--page-inset` `--section-gap`
 *     `--card-padding` 三个响应标量解析一次，卡片继承，卡片**不得**自己写死 16）；
 *  4. section 节奏（`.m-page` 是 flex 列，间距 = `--section-gap`）；
 *  5. 底部导航停靠 + 待应用/待保存条槽位；
 *  6. **压栈深度**（哪个目的地正停在二级页）—— 它决定导航出不出现，见下面的 [`usePushedPage`]。
 *
 * # 三处结构是语义的一部分，挪了就变味
 *
 * **① 底部导航在滚动区之外。** spec「Bottom navigation docking」写明 docked outside the scroll area。
 * 放进滚动区就会随内容滚走，"固定导航"名不副实；放在外面还让滚动区的可用高度天然扣掉导航，
 * 内容不需要再补一段"导航高度 + 安全区"的假底部内边距（那种补法在导航高度变化时必然漂）。
 *
 * **② 待应用/待保存条挂外壳，不挂某一屏**（IA 裁定 #2）。移动端三个产生方俱在（节点变更 / 订阅刷新 /
 * 设置改动）。挂单屏 = 把桌面已经修过一次的 bug 重新引进来：用户在 A 屏改完切到 B 屏，待应用状态从
 * 视野里消失。桌面的实况是 `ui/src/components/layout/AppShell.tsx:234` 把 `<PendingChangesBar />`
 * 挂在全局 chrome 上，而且那是**迁移的结果**（它原来在首页）。
 *
 * **③ 槽位在导航之上、滚动区之下。** 与桌面同构（那边是 `.main-scroll` 与 `<StatusBar/>` 之间）。
 *
 * # 槽位里的两件东西由**外部注入**（2026-09-06 接线）
 *
 * `pendingBar` / `toastHost` 是两个 `ReactNode` 入参，本组件对它们的内容一无所知 —— 外壳不认识
 * store、不认识 `api`、不认识 `error-handler`，这条边界是判据能把整棵外壳单独渲染的前提。
 * 实体由 `MobileApp` 装配（`MobilePendingBar` / `MobileToaster`），理由与那两条腿为什么必须挂在
 * `MobileApp` 一致：它是这棵树上唯一既是组件、又在五个屏之上的位置。
 *
 * 桌面的 `PendingChangesBar` / `Toaster` **不能直接复用**：它们的外观全部落在 `.pending-bar` /
 * `.btn flow` / `.toast` 这些类上，而这些类住在 `prototype.css` / `components.css` —— 即桌面那条
 * 五层层叠链。移动入口只许走 `tokens.resolved.css`（契约 A1），`import` 它就等于把整条桌面 CSS
 * 拖进移动包，`mobile-entry.test.ts` 会当场红。**逻辑**则原样复用（`pending-bar-logic.ts` 的两条
 * 正交维度合成、`toast-queue.ts` 的队列语义），缺的只是一套移动端的呈现。
 *
 * # `TsExitWarning` 的挂点（IA 裁定 #3）：本批不实现，但结构得留得住
 *
 * 要移植的不变量是"**紧贴每一个能产生该状态的控件**"，不是"落在某一屏"。外壳因此**不**给它设全局槽位
 * ——设了就等于把它钉死成"全应用一处"，正好是裁定否掉的那个形态。屏内容区是自由的普通流，
 * 控件旁边随时插得进一条警示，这就是它需要的全部结构条件。
 */

import { FloatingActionDock } from '@/shared/FloatingActions';
import { placeUpperRailPopup } from './rail-popup-layout';
import { createContext, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactElement, type ReactNode } from 'react';
import { resolveTheme, type ThemeAttr } from '@/components/layout/theme-state';
import type { UserConfig } from '@/contracts/types';
import { captureTopDismissal } from './back-stack';
import { BottomNavigation } from './BottomNavigation';
import type { IosTabIndicator } from '@/ipc/api/system';
import type { DestinationId } from './destinations';
import { useIosTabNavigation } from './ios-tab-navigation';
import { isIosInnerFlatPortrait } from './ios-inner-portrait';

declare global {
  interface Window { __polarisIosSystemTheme?: ThemeAttr }
}

/** The outer reading panes share one projection. Primary hinge geometry still
 * owns the navigation-side popup and single-pane anchors. */
function bookEdges(style: CSSStyleDeclaration, rail: CSSStyleDeclaration, gutter: number) {
  const primaryStart = parseFloat(style.getPropertyValue('--fold-start'));
  const primaryEnd = parseFloat(style.getPropertyValue('--fold-end'));
  return {
    // Predict outer padding before the split mounts. The hinge keeps its full gutter.
    leftPadding: parseFloat(rail.getPropertyValue('--m-rail-gap-l')) || gutter,
    rightPadding: parseFloat(rail.getPropertyValue('--m-rail-gap-r')) || gutter,
    primaryStart,
    primaryEnd,
    start: parseFloat(style.getPropertyValue('--fold-book-start')) || primaryStart,
    end: parseFloat(style.getPropertyValue('--fold-book-end')) || primaryEnd,
  };
}

/*
 * ═══════════ 压栈状态：**每个目的地一格**，值 = 该栈顶上的二级页 id ═══════════
 *
 * # 为什么外壳要知道它（spec 的硬话）
 *
 * `mobile-screen-shell.md#Variants`：a pushed detail screen has a platform back affordance and
 * **no duplicate bottom navigation**；p107 Android 紧凑设置用同一个导航位承载返回，
 * UIKit 继续走原生路径。
 * 导航归外壳、压栈状态归屏，两者共用下面的每目的地栈位。
 *
 * # 为什么不是 context 上报、不是屏内 `useState`、也不是 zustand
 *
 *  · **context 只能父 → 子**，这里要的是子告诉父；
 *  · **effect 上报**（子挂载后回调外壳 `setState`）在本仓**没有任何门守得住**：vitest 跑 node 环境、
 *    刻意不装 jsdom，而 `renderToStaticMarkup` 不跑 effect ⇒ 判据里导航恒在，接线断了也不红；
 *  · **zustand** 差一格：v5 的 `useStore` 把 `getInitialState` 当 server snapshot
 *    （`node_modules/zustand/esm/react.mjs`），SSR 下读到的是**建store 那一刻**的值 ⇒ 判据先 `push`
 *    再渲染，读回来的仍是空栈，整条判据恒绿。这里用 React 自带的 `useSyncExternalStore`，
 *    并把 server snapshot 指成**同一个** live 读法：本仓的「SSR」只有判据在用，它要的正是当前值。
 *
 * 两条合起来 ⇒ 压栈状态在 render 期可读，判据能把栈写成 `dns` 再渲染**整棵生产树**，直接看导航在不在。
 * `MobileApp.tsx` 头注早写了提升条件：「等第二个消费者出现（底部导航要读该栈）再谈提升」——
 * 第二个消费者就是这条。栈住在外壳这一层还顺手消掉「切 tab 回来栈位复位」。
 *
 * 值是裸 `string`：外壳不认识、也不该认识任何一屏的页 id 枚举（认识就等于把屏的内容契约搬进外壳），
 * 读回时由屏自己收窄（设置屏走 `settings/settings-pages.ts` 的 `isSettingsPageId`）。
 */

let pushStack: Readonly<Partial<Record<DestinationId, string | null>>> = {};
const pushListeners = new Set<() => void>();

function subscribePushStack(onChange: () => void): () => void {
  pushListeners.add(onChange);
  return () => {
    pushListeners.delete(onChange);
  };
}

/** 屏上报自己停在哪一页。`null` = 回到根页。 */
export function setPushedPage(destination: DestinationId, page: string | null): void {
  pushStack = { ...pushStack, [destination]: page };
  for (const listen of [...pushListeners]) listen();
}

/** 读某个目的地的栈位。外壳与屏共用这一个入口，故两边不可能各持一份会漂移的真相。 */
export function usePushedPage(destination: DestinationId): string | null {
  const read = (): string | null => pushStack[destination] ?? null;
  return useSyncExternalStore(subscribePushStack, read, read);
}

/** The shell measures the usable screen after safe areas and the navigation rail. */
export const SettingsLayoutContext = createContext(false);

function nativeRail(): 'guide' | 'system' | 'none' {
  const root = document.documentElement;
  if (root.hasAttribute('data-ios-native-bar')) return 'guide';
  return root.dataset.iosVerticalBarSide === 'left' || root.dataset.iosVerticalBarSide === 'right' ? 'system' : 'none';
}

function subscribeNativeRail(onChange: () => void): () => void {
  const root = document.documentElement;
  if (root.dataset.mobileOs !== 'ios') return () => {};
  const observer = new MutationObserver(onChange);
  observer.observe(root, { attributes: true, attributeFilter: ['data-ios-native-bar', 'data-ios-vertical-bar-side'] });
  return () => observer.disconnect();
}

function isEdgeSwipeTarget(target: Element): boolean {
  if (target.closest(
    'input, textarea, select, button, a[href], [contenteditable], [role="slider"], [draggable="true"]',
  )) return false;
  for (let element: Element | null = target; element; element = element.parentElement) {
    if (element.scrollWidth > element.clientWidth && /^(auto|scroll)$/.test(getComputedStyle(element).overflowX)) {
      return false;
    }
  }
  return true;
}

function listenForIosDetailBack(page: HTMLElement, pushed: boolean): () => void {
  const root = document.documentElement;
  const controller = new AbortController();
  const options = { passive: true, signal: controller.signal };
  const hasDraft = (scope: Element) => scope.querySelector('[data-ios-edge-back-blocked]') !== null;
  let start: { touch: Touch; dir: string; scope: Element; dismiss: () => void } | undefined;
  const reset = () => { start = undefined; };
  const canSwipe = () => {
    const viewport = window.__polarisIosViewport?.value;
    return !document.hidden && (window.visualViewport?.scale ?? 1) === 1 &&
      (viewport?.keyboardVisibleBottom === undefined || viewport.keyboardVisibleBottom >= viewport.height - 1);
  };
  const inward = (from: Touch, to: Touch, dir: string) =>
    (to.clientX - from.clientX) * (dir === 'rtl' ? -1 : 1);

  // Keep the WebView and OS in charge of scrolling and gesture cancellation.
  document.addEventListener('touchstart', event => {
    reset();
    if (event.defaultPrevented || event.touches.length !== 1 || !canSwipe()) return;
    const touch = event.touches[0];
    const dir = root.dir;
    const edge = dir === 'rtl' ? root.clientWidth - touch.clientX : touch.clientX;
    const target = event.target;
    if (edge < 0 || edge > 24 || !(target instanceof Element) || !isEdgeSwipeTarget(target)) return;
    const scope = target.closest('[role="dialog"], dialog') ?? page;
    if (hasDraft(scope)) return;
    let owner: string | undefined;
    if (!pushed) {
      if (!scope.matches('.m-form-layer:not([data-compact])') || !target.closest('.m-form-panel')) return;
      owner = scope.querySelector<HTMLElement>('[data-ios-page-action="close"]')?.dataset.iosPageLayer;
      if (!owner) return;
    }
    const dismiss = captureTopDismissal(owner);
    if (dismiss) start = { touch, dir, scope, dismiss };
  }, options);
  document.addEventListener('touchmove', event => {
    if (!start) return;
    const touch = event.touches[0];
    if (event.defaultPrevented || event.touches.length !== 1 || touch.identifier !== start.touch.identifier) {
      reset();
      return;
    }
    const dy = Math.abs(touch.clientY - start.touch.clientY);
    if (dy > 12 && dy > inward(start.touch, touch, start.dir)) reset();
  }, options);
  document.addEventListener('touchend', event => {
    const gesture = start;
    reset();
    if (!gesture || event.defaultPrevented || event.touches.length !== 0 || event.changedTouches.length !== 1 ||
        root.dir !== gesture.dir || !canSwipe() || hasDraft(gesture.scope)) return;
    const touch = event.changedTouches[0];
    const dx = inward(gesture.touch, touch, gesture.dir);
    if (touch.identifier === gesture.touch.identifier && dx >= 72 &&
        dx >= 1.5 * Math.abs(touch.clientY - gesture.touch.clientY)) gesture.dismiss();
  }, options);
  document.addEventListener('touchcancel', reset, options);
  document.addEventListener('visibilitychange', reset, options);
  window.addEventListener('resize', reset, options);
  return () => controller.abort();
}

export function MobileShell({
  active,
  onSelect,
  children,
  pendingBar,
  toastHost,
  locked = false,
  uiTheme,
  homeIndicator,
}: {
  active: DestinationId;
  onSelect: (id: DestinationId) => void;
  children: ReactNode;
  /** 待应用/待保存条。缺省 `undefined` ⇒ 槽位空 ⇒ `.m-pending-slot:empty` 零高度零 DOM 影响。 */
  pendingBar?: ReactNode;
  /** toast 宿主。停靠区的 `absolute` 子元素，压栈的二级页上照常在场（见下面那处注释）。 */
  toastHost?: ReactNode;
  locked?: boolean;
  uiTheme?: UserConfig['uiTheme'];
  homeIndicator?: IosTabIndicator;
}): ReactElement {
  const scrollRef = useRef<HTMLDivElement>(null);
  const viewportRef = useRef<HTMLDivElement>(null);
  const pageRef = useRef<HTMLDivElement>(null);
  // Top-level destinations share one scroll container. Reset only after a
  // different destination commits, not when its cards or detail state change.
  const opened = useRef(active);
  useLayoutEffect(() => {
    scrollRef.current?.scrollTo({ top: 0, behavior: 'instant' });
    if (opened.current === active) return;
    opened.current = active;
    if (matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    pageRef.current?.animate?.([{ opacity: 0 }, {}], { duration: 180, easing: 'ease-out' });
  }, [active]);
  useLayoutEffect(() => {
    if (uiTheme === undefined) return; // Keep the native theme seed until config is known.
    const root = document.documentElement;
    const ios = root.dataset.mobileOs === 'ios';
    if (root.dataset.mobileOs === 'android') {
      // Native splash needs the saved choice, even when "system" and "light" look identical.
      const bars = Reflect.get(window, 'polarisStatusBar') as { postMessage(value: string): void } | undefined;
      bars?.postMessage(`mode:${uiTheme}`);
    }
    const pageColor = ios
      ? document.head.querySelector<HTMLMetaElement>('meta[name="theme-color"]') ??
        document.head.appendChild(document.createElement('meta'))
      : null;
    if (pageColor && !pageColor.name) pageColor.name = 'theme-color';
    const media = uiTheme === 'system' ? window.matchMedia('(prefers-color-scheme: dark)') : undefined;
    const apply = (): void => {
      const system = ios ? window.__polarisIosSystemTheme : undefined;
      const systemDark = system === undefined ? (media?.matches ?? false) : system === 'dark';
      const theme = resolveTheme({ uiTheme, seed: undefined, systemDark });
      if (root.dataset.theme !== theme) root.dataset.theme = theme;
      if (pageColor) {
        const background = getComputedStyle(document.body).backgroundColor;
        if (pageColor.content !== background) pageColor.content = background;
      }
    };
    apply();
    if (!media) return;
    const onVisibility = (): void => { if (!document.hidden) apply(); };
    media.addEventListener('change', apply);
    document.addEventListener('visibilitychange', onVisibility);
    if (ios) window.addEventListener('polaris-ios-system-theme-change', apply);
    return () => {
      media.removeEventListener('change', apply);
      document.removeEventListener('visibilitychange', onVisibility);
      if (ios) window.removeEventListener('polaris-ios-system-theme-change', apply);
    };
  }, [uiTheme]);
  useLayoutEffect(() => {
    const root = document.documentElement;
    const scroll = scrollRef.current;
    const page = pageRef.current;
    if (!scroll || !page || active === 'settings' || locked) return;
    const clear = () => {
      delete page.dataset.bookPane;
      delete page.dataset.bookTracks;
      delete page.dataset.bookOccluding;
      page.style.removeProperty('--book-track-start');
      page.style.removeProperty('--book-track-gap');
      page.style.removeProperty('--book-track-end');
      page.style.removeProperty('--book-pane-width');
      page.style.removeProperty('--book-pane-offset');
    };
    const measure = () => {
      const isAndroid = root.dataset.mobileOs === 'android';
      if (root.dataset.foldPosture !== 'book') return clear();
      const { left, right, width } = scroll.getBoundingClientRect();
      const style = getComputedStyle(root);
      const inset = parseFloat(style.getPropertyValue('--sp-3')) || 12;
      const pageStyle = getComputedStyle(page);
      const { primaryStart: hingeStart, primaryEnd: hingeEnd, start: outerStart, end: outerEnd,
        leftPadding, rightPadding } = bookEdges(style, getComputedStyle(scroll), inset);
      if (!Number.isFinite(hingeStart) || !Number.isFinite(hingeEnd)) return clear();
      // The scroll bounds already exclude rail space. The page inherits zero
      // on an edge consumed by the rail and retains the opposite safe inset.
      const safeLeft = parseFloat(pageStyle.getPropertyValue('--safe-l')) || 0;
      const safeRight = parseFloat(pageStyle.getPropertyValue('--safe-r')) || 0;
      const firstTrack = Math.max(0, outerStart - left - inset - leftPadding - safeLeft);
      const lastTrack = Math.max(0, right - outerEnd - inset - rightPadding - safeRight);
      // The root and its ordinary one-pane fallback remain the owners of fold geometry.
      const minimumTrack = 245;
      const usable = firstTrack >= minimumTrack && lastTrack >= minimumTrack;
      page.toggleAttribute('data-book-tracks', usable);
      page.toggleAttribute('data-book-occluding', usable && root.hasAttribute('data-fold-book-occluding'));
      if (usable) {
        page.style.setProperty('--book-track-start', `${firstTrack}px`);
        page.style.setProperty('--book-track-gap', `${outerEnd - outerStart + 2 * inset}px`);
        page.style.setProperty('--book-track-end', `${lastTrack}px`);
      }
      // UIKit Home shares measured content tracks, but native one-pane
      // fallback keeps its existing full-width owner and safe-area rules.
      if (active === 'home' && !isAndroid) {
        if (!usable) clear();
        return;
      }
      const before = Math.max(0, Math.min(width, hingeStart - left - 8));
      // Preserve the leading preference when both outer tracks can read, or
      // when neither can. A readable trailing track is preferable to a
      // collapsed leading card on a physically occluding Android book fold.
      const readableTrailing = isAndroid && hingeEnd > hingeStart && !usable &&
        firstTrack < minimumTrack && lastTrack >= minimumTrack;
      const trailingStart = readableTrailing ? outerEnd : hingeEnd;
      const after = Math.max(0, Math.min(width, right - trailingStart - 8));
      const preferAfter = readableTrailing || before === 0 || (!isAndroid && after > before);
      const size = preferAfter ? after : before;
      if (size === 0) return clear();
      page.style.setProperty('--book-pane-width', `${size}px`);
      page.style.setProperty('--book-pane-offset', `${preferAfter ? Math.max(0, trailingStart + 8 - left) : 0}px`);
      page.dataset.bookPane = preferAfter ? 'right' : 'left';
    };
    const resize = new ResizeObserver(measure);
    resize.observe(scroll);
    const railChange = new MutationObserver(measure);
    railChange.observe(root, { attributes: true, attributeFilter: ['data-mobile-navigation-rail'] });
    measure();
    window.addEventListener('polaris-fold-layout-change', measure);
    return () => {
      resize.disconnect();
      railChange.disconnect();
      window.removeEventListener('polaris-fold-layout-change', measure);
      clear();
    };
  }, [active, locked]);
  const [twoPaneSettings, setTwoPaneSettings] = useState(false);
  useLayoutEffect(() => {
    if (active !== 'settings') {
      setTwoPaneSettings(false);
      return;
    }
    const viewport = viewportRef.current;
    const scroll = scrollRef.current;
    const page = pageRef.current;
    if (!viewport || !scroll || !page) return;
    const root = document.documentElement;
    const measure = (): void => {
      const rect = page.getBoundingClientRect();
      const style = getComputedStyle(page);
      const rootStyle = getComputedStyle(root);
      const shell = viewport.parentElement!;
      const shellStyle = getComputedStyle(shell);
      const railSide = shellStyle.getPropertyValue('--m-navigation-rail-side').trim();
      // Measure the same usable width before and after a pushed page restores its rail.
      const hiddenRail = shell.dataset.navigation === 'hidden' && (railSide === 'left' || railSide === 'right');
      const edgeInset = hiddenRail ? parseFloat(rootStyle.getPropertyValue(railSide === 'left' ? '--safe-l' : '--safe-r')) || 0 : 0;
      const guideWidth = parseFloat(rootStyle.getPropertyValue('--ios-nav-space'));
      const railWidth = hiddenRail ? (Number.isFinite(guideWidth)
        ? guideWidth : parseFloat(shellStyle.getPropertyValue('--m-navigation-rail-width')) + edgeInset) : 0;
      const pageWidth = Math.min(rect.width, scroll.clientWidth - railWidth);
      const font = parseFloat(rootStyle.fontSize);
      const gutter = parseFloat(rootStyle.getPropertyValue('--sp-3')) || 12;
      const book = root.dataset.foldPosture === 'book' ? bookEdges(rootStyle, shellStyle, gutter) : null;
      const continuousAndroidPortrait = root.dataset.mobileOs === 'android' && !root.dataset.foldPosture &&
        !root.dataset.mobileNavigationRail && window.matchMedia('(orientation: portrait)').matches;
      const safeInset = (side: 'l' | 'r', source = rootStyle) => parseFloat(source.getPropertyValue(`--safe-${side}`)) || 0;
      // Predict the same net pane width before the split markup has mounted.
      // The page still owns the safe inset on the physical edge opposite the rail.
      const leftPadding = book ? book.leftPadding + (hiddenRail && railSide === 'left' ? 0 : safeInset('l', style))
        : continuousAndroidPortrait ? gutter + safeInset('l')
        : parseFloat(style.paddingLeft) - (railSide === 'left' ? edgeInset : 0);
      const rightPadding = book ? book.rightPadding + (hiddenRail && railSide === 'right' ? 0 : safeInset('r', style))
        : continuousAndroidPortrait ? gutter + safeInset('r')
        : parseFloat(style.paddingRight) - (railSide === 'right' ? edgeInset : 0);
      const left = rect.left + (railSide === 'left' ? railWidth : 0) + (rect.width - railWidth - pageWidth) / 2 + leftPadding;
      const width = pageWidth - leftPadding - rightPadding;
      // Leave room for the category list and an editable detail column; large text falls back naturally.
      const relaxedDuo = isIosInnerFlatPortrait();
      const splitGap = parseFloat(rootStyle.getPropertyValue('--sp-6')) || 24;
      let split = width >= (relaxedDuo ? 32 * font + splitGap : 42 * font);
      page.toggleAttribute('data-settings-duo-flat', relaxedDuo && split);
      const foldStyle = {
        '--settings-fold-columns': '',
        '--settings-fold-gap': '',
        '--settings-fold-offset': '',
        '--settings-fold-width': '',
      };
      if (book) {
        const { start, end } = book;
        if (Number.isFinite(start) && Number.isFinite(end)) {
          const before = Math.max(0, Math.min(width, start - left - gutter));
          const afterStart = Math.max(0, Math.min(width, end - left + gutter));
          const after = width - afterStart;
          split = before >= 12 * font && after >= 20 * font;
          if (split) {
            foldStyle['--settings-fold-columns'] = root.dir === 'rtl' ? `minmax(0, 1fr) ${before}px` : `${before}px minmax(0, 1fr)`;
            foldStyle['--settings-fold-gap'] = `${afterStart - before}px`;
          } else {
            // A single pane uses the current page bounds rather than a hypothetical rail.
            const compactLeft = rect.left + parseFloat(style.paddingLeft);
            const compactWidth = rect.width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
            const compactBefore = Math.max(0, Math.min(compactWidth, start - compactLeft - 8));
            const compactAfterStart = Math.max(0, Math.min(compactWidth, end - compactLeft + 8));
            const compactAfter = compactWidth - compactAfterStart;
            foldStyle['--settings-fold-offset'] = `${compactAfter > compactBefore ? compactAfterStart : 0}px`;
            foldStyle['--settings-fold-width'] = `${Math.max(compactBefore, compactAfter)}px`;
          }
        }
      }
      // Keep the current panes in place until all geometry reads finish.
      // Reading with temporary fallback columns can clamp the detail scroll.
      for (const [property, value] of Object.entries(foldStyle)) {
        if (page.style.getPropertyValue(property) === value) continue;
        if (value) page.style.setProperty(property, value);
        else page.style.removeProperty(property);
      }
      setTwoPaneSettings(split);
    };
    measure();
    const resize = new ResizeObserver(measure);
    resize.observe(viewport);
    resize.observe(page);
    const appearance = new MutationObserver(measure);
    appearance.observe(root, { attributes: true, attributeFilter: ['style', 'dir', 'data-fold-posture', 'data-mobile-navigation-rail'] });
    window.addEventListener('polaris-fold-layout-change', measure);
    window.addEventListener('polaris-ios-viewport-change', measure);
    return () => {
      resize.disconnect();
      appearance.disconnect();
      window.removeEventListener('polaris-fold-layout-change', measure);
      window.removeEventListener('polaris-ios-viewport-change', measure);
      page.removeAttribute('data-settings-duo-flat');
    };
  }, [active]);
  /** 当前目的地是否停在二级页。只看**当前**这一格：别的目的地还压着栈不影响本屏的导航。 */
  const pushedPage = usePushedPage(active);
  const pushed = pushedPage !== null && !(active === 'settings' && twoPaneSettings);
  useLayoutEffect(() => {
    const page = pageRef.current;
    if (page && !locked && document.documentElement.dataset.mobileOs === 'ios') return listenForIosDetailBack(page, pushed);
  }, [active, locked, pushed, pushedPage]);
  const rail = useSyncExternalStore(subscribeNativeRail, nativeRail, () => 'none');

  /* 重按当前主导航滚到顶部；并列设置滚动详情栏。compact 压栈页的返回由 back-stack 处理。 */
  const handleSelect = (id: DestinationId): void => {
    if (id === active) {
      const target = twoPaneSettings ? pageRef.current?.querySelector('.ms-detail') : scrollRef.current;
      target?.scrollTo({ top: 0, behavior: 'smooth' });
      return;
    }
    onSelect(id);
  };
  const settingsDetail = active === 'settings' && pushed && !locked;
  const managed = useIosTabNavigation(active, !locked && (!pushed || settingsDetail || rail !== 'none'), handleSelect, uiTheme, locked, homeIndicator);
  // UIKit's contentLayoutGuide already places the WebView inside the bar.
  // Only the Web fallback contributes a row/rail and hosts its independent Back action.
  const webPlatform = typeof document === 'undefined' ? undefined : document.documentElement.dataset.mobileOs;
  const webSettingsBack = !managed && settingsDetail && (webPlatform === 'android' || webPlatform === 'ios');
  const navigationVisible = !managed && (!pushed || rail === 'guide' || webSettingsBack);
  const [actionDock, setActionDock] = useState<HTMLDivElement | null>(null);
  const [canDockActions, setCanDockActions] = useState(false);
  const nodeSearchScreen = active === 'nodes';
  const rulesScreen = active === 'rules';
  const connectionsScreen = active === 'connections';
  const settingsCatalogue = active === 'settings' && pushedPage === null && !twoPaneSettings;
  useLayoutEffect(() => {
    const viewport = viewportRef.current;
    const dock = actionDock?.parentElement;
    const nav = dock?.querySelector<HTMLElement>('.m-nav');
    const tabs = nav?.querySelector<HTMLElement>('.m-nav-tabs');
    const scroll = scrollRef.current;
    const page = pageRef.current;
    const rulesView = rulesScreen ? page?.querySelector<HTMLElement>('.mr-screen[data-rules-view]') : null;
    const connectionsView = connectionsScreen ? page?.querySelector('[data-conn-scope="mobile-connections"]') : null;
    if (!viewport || !actionDock || !dock || !nav || !tabs || !navigationVisible) return;
    const root = document.documentElement;
    let raf = 0;
    const clearNodeSearchReveal = (): void => {
      scroll?.removeAttribute('data-node-search-reveal');
      scroll?.style.removeProperty('--m-node-search-reveal');
    };
    const closeCompanionFace = '--m-close-companion-face';
    const closeCompanionShadow = '--m-close-companion-shadow';
    const clearClosePaint = () => {
      root.style.removeProperty(closeCompanionFace);
      root.style.removeProperty(closeCompanionShadow);
    };
    const paint = (closeOnly = false) => {
      const shell = dock.parentElement;
      if (!shell) return;
      const isPainted = (css: CSSStyleDeclaration) => css.display !== 'contents' &&
        (css.backgroundColor !== 'rgba(0, 0, 0, 0)' || css.backgroundImage !== 'none' ||
          (css.backdropFilter || 'none') !== 'none');
      const tabsPaint = getComputedStyle(tabs);
      const material = isPainted(tabsPaint) ? tabsPaint : getComputedStyle(nav);
      const painted = isPainted(material);
      if (root.dataset.mobileOs === 'ios' && root.dataset.iosLayoutSource === 'uikit-viewport' &&
          !root.hasAttribute('data-ios-pad') && painted) {
        // Dialogs and selectors portal to body, outside the shell's sampled
        // capsule paint. Publish only these two paint tokens for their Close.
        for (const [property, value] of [
          [closeCompanionFace, material.backgroundColor],
          [closeCompanionShadow, material.boxShadow === 'none' ? '0 0 0 0 transparent' : material.boxShadow],
        ]) {
          if (root.style.getPropertyValue(property) !== value) root.style.setProperty(property, value);
        }
      } else clearClosePaint();
      if (closeOnly) return;
      shell.toggleAttribute('data-companion-capsule-paint', painted);
      if (!painted) return;
      for (const [key, value] of [
        ['face', material.backgroundColor], ['image', material.backgroundImage],
        ['edge', material.borderTop], ['shadow', material.boxShadow], ['glass', material.backdropFilter || 'none'],
      ]) {
        const property = `--m-companion-${key}`;
        if (shell.style.getPropertyValue(property) !== value) shell.style.setProperty(property, value);
      }
    };
    const clearSettingsBackInset = (): void => {
      page?.removeAttribute('data-settings-side-back');
      page?.style.removeProperty('--m-settings-back-content-inset');
    };
    const measure = () => {
      raf = 0;
      const keyboard = Boolean(window.visualViewport && root.clientHeight - window.visualViewport.height > 128);
      dock.toggleAttribute('data-action-ime-occluded', keyboard);
      // Blocking screen sheets hide the navigation without dismantling the dock.
      // Do not reclassify their hidden rail as a short window and remount commands inline.
      if (nav.getClientRects().length === 0) {
        // A theme change while a modal is open still repaints its Close; the
        // hidden navigation must not be measured as a shorter layout.
        clearNodeSearchReveal();
        if (root.dataset.mobileOs === 'ios') paint(true);
        return;
      }
      const box = viewport.getBoundingClientRect();
      const editingPanel = Boolean(document.activeElement?.closest('.floating-actions-panel'));
      const side = root.dataset.mobileNavigationRail;
      const posture = root.dataset.foldPosture;
      const style = getComputedStyle(root);
      const tap = parseFloat(style.getPropertyValue('--tap-min')) || 44;
      const gap = parseFloat(style.getPropertyValue('--sp-2')) || 8;
      const inset = (name: string) => parseFloat(style.getPropertyValue(name)) || 0;
      const pending = !!dock.querySelector('.m-pending-slot:not(:empty)');
      const blocked = pending || (keyboard && !editingPanel);
      // Only use a lower tabletop pane actually present in the visual viewport.
      // A shortened WebView during IME, a flat hinge already using the lower pane, and UIKit retain their existing layout.
      const visualBottom = (window.visualViewport?.offsetTop ?? 0) + (window.visualViewport?.height ?? root.clientHeight);
      const lowerHeight = visualBottom - inset('--fold-end') - inset('--safe-b');
      const webOs = root.dataset.mobileOs;
      const lowerDock = (webOs === 'android' || webOs === 'ios') && posture === 'tabletop' &&
        !root.hasAttribute('data-fold-lower-pane') && !blocked && box.width >= 320 && lowerHeight >= 3 * tap + gap;
      // Keep the portrait capsule the same size when the companion appears or disappears.
      const compactPortrait = !!webOs && !root.hasAttribute('data-ios-pad') && !side && !posture &&
        window.matchMedia('(orientation: portrait)').matches && box.width >= 320;
      const compactAndroidPortrait = webOs === 'android' && compactPortrait;
      const compactBottom = lowerDock || compactPortrait;
      dock.toggleAttribute('data-action-compact-bottom', compactBottom);
      dock.toggleAttribute('data-action-lower-dock', lowerDock);
      // Inset and accessibility labels can grow or lift the real capsule
      // independently of --nav-h. Anchor the Web companion to its center; UIKit owns its own row.
      const webNavCenter = '--m-web-nav-center-from-end';
      const webNavHeight = '--m-web-nav-height';
      const webBottomDock = webOs === 'android' || (webOs === 'ios' && !root.hasAttribute('data-ios-native-bar'));
      if (webBottomDock && !side && (!posture || lowerDock)) {
        const capsule = nav.getBoundingClientRect();
        // The iOS dock is display:contents; its absolute child resolves
        // against the surrounding shell rather than the empty dock box.
        const anchorBox = getComputedStyle(dock).display === 'contents' ? dock.parentElement ?? dock : dock;
        const dockEnd = anchorBox.getBoundingClientRect().bottom - (parseFloat(getComputedStyle(anchorBox).borderBottomWidth) || 0);
        const write = (name: string, px: number) => {
          const value = `${px}px`;
          if (actionDock.style.getPropertyValue(name) !== value) actionDock.style.setProperty(name, value);
        };
        write(webNavCenter, dockEnd - capsule.top - capsule.height / 2);
        write(webNavHeight, capsule.height);
      } else {
        actionDock.style.removeProperty(webNavCenter);
        actionDock.style.removeProperty(webNavHeight);
      }
      let reveal = 0;
      // A filtered empty result can scroll above the dock without moving the
      // dock, transferring focus or scrolling on the person's behalf.
      if (nodeSearchScreen && compactAndroidPortrait && !blocked && !keyboard &&
          !root.hasAttribute('data-android-multi-window') && scroll && page) {
        const panel = actionDock.querySelector<HTMLElement>('.floating-actions-panel[data-expanded="true"]:has(.mn-page-actions input[type="search"])');
        const empty = page.querySelector<HTMLElement>('.mn > .mn-empty[data-empty-kind="search"]');
        const content = empty?.parentElement;
        if (panel && empty && content && getComputedStyle(panel).visibility === 'visible') {
          const popup = panel.getBoundingClientRect(), area = scroll.getBoundingClientRect();
          const text = Array.from(empty.querySelectorAll('p, small'), node => node.getBoundingClientRect());
          const affected = text.filter(rect => rect.width && rect.right > popup.left && rect.left < popup.right &&
            rect.top + scroll.scrollTop < popup.bottom && rect.bottom + scroll.scrollTop > popup.top);
          if (affected.length > 0) {
            const top = Math.min(...text.map(rect => rect.top)) + scroll.scrollTop;
            const bottom = Math.max(...affected.map(rect => rect.bottom)) + scroll.scrollTop;
            const dy = Math.ceil(bottom - popup.top + gap);
            const end = content.getBoundingClientRect().bottom + scroll.scrollTop +
              (parseFloat(getComputedStyle(page).paddingBottom) || 0);
            if (dy > Math.max(0, end - area.bottom) && top - dy >= area.top) reveal = scroll.clientHeight + dy;
          }
        }
      }
      if (reveal && scroll) {
        const size = `${reveal}px`;
        if (scroll.style.getPropertyValue('--m-node-search-reveal') !== size) {
          scroll.style.setProperty('--m-node-search-reveal', size);
        }
        scroll.toggleAttribute('data-node-search-reveal', true);
      } else clearNodeSearchReveal();
      if (lowerDock) {
        clearSettingsBackInset();
        dock.removeAttribute('data-action-rail-tight');
        dock.style.setProperty('--m-action-lower-height', `${lowerHeight}px`);
        setCanDockActions(true);
        paint();
        return;
      }
      const androidRail = root.dataset.mobileOs === 'android';
      const guidedWebRail = root.dataset.mobileOs === 'ios' && root.hasAttribute('data-ios-native-bar');
      if (side && (androidRail || guidedWebRail) && posture !== 'tabletop') {
        const surface = nav.getBoundingClientRect();
        const paneStart = posture === 'book' && side === 'right' ? Math.max(box.left, inset('--fold-end')) : box.left;
        const paneEnd = posture === 'book' && side === 'left' ? Math.min(box.right, inset('--fold-start')) : box.right;
        const width = paneEnd - paneStart;
        const bottom = Math.min(surface.bottom, visualBottom) - Math.max(gap, inset('--safe-b'));
        const top = Math.max(box.top + gap, surface.top + gap, (window.visualViewport?.offsetTop ?? 0) + inset('--safe-t'));
        dock.setAttribute('data-action-rail-layout', '');
        dock.setAttribute('data-action-rail-low', '');
        dock.removeAttribute('data-action-rail-compact');
        dock.removeAttribute('data-action-rail-short');
        dock.removeAttribute('data-action-rail-tight');
        const regularSize = Math.max(tap, Math.round(tabs.getBoundingClientRect().width));
        const compact = androidRail && tabs.scrollHeight + tabs.offsetHeight - tabs.clientHeight > bottom - top - regularSize - gap;
        // All five destinations stay visible. Tight windows use the existing
        // compact hit size and smaller visual gaps, never a scrolling rail.
        dock.toggleAttribute('data-action-rail-compact', compact);
        const compactHeight = tabs.scrollHeight + tabs.offsetHeight - tabs.clientHeight;
        // App Policy and Connections have existing in-page command owners.
        // The Settings catalogue has no action; a pushed page retains Back.
        const ordinaryAndroidRail = androidRail && !posture && !root.hasAttribute('data-android-multi-window');
        const compactSize = Math.round(tabs.getBoundingClientRect().width);
        const connectionsSegment = connectionsView?.querySelector(':scope > .mc-body[data-segment]')?.getAttribute('data-segment');
        const connectionsOverview = connectionsSegment === 'overview';
        const connectionsInline = connectionsSegment === 'active' || connectionsSegment === 'closed' || connectionsSegment === 'logs';
        const shortCompanionSlot = ordinaryAndroidRail && compact && compactHeight + compactSize + gap > bottom - top;
        const rulesSegment = rulesView?.dataset.rulesView;
        const dnsSegment = rulesView?.dataset.dnsView;
        const rulesInlineActions = rulesSegment === 'resources' ||
          (rulesSegment === 'dns' && (dnsSegment === 'servers' || dnsSegment === 'groups'));
        const hasInlineActions = rulesInlineActions || connectionsInline;
        // A compact capsule can clip before the companion slot itself fails.
        const clippedInlineRail = ordinaryAndroidRail && compact && hasInlineActions &&
          tabs.scrollHeight > tabs.clientHeight;
        const releaseActionSpace = clippedInlineRail || (shortCompanionSlot &&
          (rulesSegment === 'apps' || settingsCatalogue || connectionsOverview || hasInlineActions));
        const roomForRail = width >= 240;
        const visualLeft = window.visualViewport?.offsetLeft ?? 0;
        const visualRight = visualLeft + (window.visualViewport?.width ?? root.clientWidth);
        const insideLeft = Math.max(paneStart + gap, visualLeft + inset('--safe-l'));
        const insideRight = Math.min(paneEnd - gap, visualRight - inset('--safe-r'));
        const insideTop = Math.max(top, (window.visualViewport?.offsetTop ?? 0) + inset('--safe-t') + gap);
        const backSize = inset('--mobile-tap') || tap;
        const sideBack = shortCompanionSlot && webSettingsBack && !blocked && roomForRail &&
          insideRight - insideLeft >= backSize && insideTop + backSize <= bottom;
        // Drop unused launcher headroom if the compact rail exceeds the visible pane.
        dock.toggleAttribute('data-action-rail-short', releaseActionSpace || sideBack ||
          (androidRail && compact && compactHeight > bottom - top));
        const placeAction = (x: number, y: number, size: number): void => {
          actionDock.style.setProperty('--m-rail-action-x', `${x}px`);
          actionDock.style.setProperty('--m-rail-action-y', `${y}px`);
          actionDock.style.setProperty('--m-rail-action-size', `${size}px`);
        };
        // Count actual launchers. These registered screen owners can also
        // regain their portal after a previous tight viewport put them inline.
        const mountedCompanions = Array.from(actionDock.querySelectorAll('button'))
          .filter(button => !button.closest('.floating-actions-panel')).length;
        const noCompanion = settingsCatalogue || connectionsOverview;
        const registeredCompanion = active === 'home' || nodeSearchScreen || Boolean(rulesSegment) || connectionsInline;
        const hasCompanion = !noCompanion && !webSettingsBack &&
          (mountedCompanions === 1 || (mountedCompanions === 0 && registeredCompanion));
        const tabCount = tabs.querySelectorAll(':scope > .m-nav-item').length;
        const tightCompanion = hasCompanion && (compactHeight + compactSize + gap > bottom - top || clippedInlineRail);
        const tightTabsOnly = !hasCompanion && (noCompanion || releaseActionSpace) && compactHeight > bottom - top;
        if (ordinaryAndroidRail && compact && !blocked && roomForRail && tabCount > 0 &&
            (tightCompanion || tightTabsOnly)) {
          const css = getComputedStyle(tabs);
          const pixels = (value: string) => parseFloat(value) || 0;
          const capsuleEdges = pixels(css.paddingTop) + pixels(css.paddingBottom) +
            pixels(css.borderTopWidth) + pixels(css.borderBottomWidth);
          const tabGap = pixels(css.rowGap) * (tabCount - 1);
          const actionCount = tightCompanion ? 1 : 0;
          const rows = tabCount + actionCount;
          const usable = bottom - top - capsuleEdges - tabGap - actionCount * gap;
          const companionIcon = pixels(css.getPropertyValue('--m-rail-companion-icon'));
          // Keep the established small-window touch floor independent of visual glyph size.
          const minRow = 32;
          const height = Math.min(backSize, Math.floor(usable / rows));
          if (height > 0 && height >= minRow && (height < backSize || tightCompanion)) {
            dock.dataset.actionRailTight = tightCompanion ? 'companion' : 'tabs';
            dock.style.setProperty('--m-rail-tight-height', `${height}px`);
            dock.style.setProperty('--m-rail-tight-width', `${backSize}px`);
            dock.style.setProperty('--m-rail-tight-companion-icon', `${companionIcon * Math.max(0.75, height / backSize)}px`);
            dock.toggleAttribute('data-action-rail-short', true);
            clearSettingsBackInset();
            setCanDockActions(tightCompanion);
            if (tightCompanion) {
              const capsule = tabs.getBoundingClientRect();
              const y = capsule.top - height - gap;
              const x = capsule.left + (capsule.width - backSize) / 2;
              placeAction(x, y, height);
              // The mounted panel keeps fading after it stops accepting input.
              const panel = actionDock.querySelector<HTMLElement>('.floating-actions-panel');
              const upper = panel ? placeUpperRailPopup(y + height / 2, top, bottom,
                panel.scrollHeight + panel.offsetHeight - panel.clientHeight) : null;
              const panelBottom = Math.min(bottom, y + height * 0.5 + 46);
              actionDock.toggleAttribute('data-rail-panel-anchor', upper !== null);
              actionDock.style.setProperty('--m-rail-panel-width', `${Math.min(300, width - 2 * gap)}px`);
              actionDock.style.setProperty('--m-rail-panel-offset', `${upper ? upper.y - y : y + height - panelBottom}px`);
              actionDock.style.setProperty('--m-rail-panel-gap', `${gap}px`);
              actionDock.style.setProperty('--m-rail-panel-height', `${upper?.maxHeight ?? Math.max(0, Math.min(350, panelBottom - top))}px`);
            }
            paint();
            return;
          }
        }
        if (sideBack) {
          // Keep the existing Web Back portal. Only its anchor moves inward,
          // leaving the bottom-packed five destinations their full height.
          const left = side === 'left';
          const actionX = left ? insideLeft : insideRight - backSize;
          const edgeInset = left ? actionX + backSize + gap - box.left : box.right - actionX + gap;
          if (page) {
            page.dataset.settingsSideBack = side;
            page.style.setProperty('--m-settings-back-content-inset', `${edgeInset}px`);
          }
          placeAction(actionX, insideTop, backSize);
          setCanDockActions(true);
          paint();
          return;
        }
        clearSettingsBackInset();
        const capsule = tabs.getBoundingClientRect();
        const size = Math.round(capsule.width);
        const y = capsule.top - size - gap;
        const fits = !blocked && !releaseActionSpace && roomForRail && y >= top && y + size <= bottom;
        setCanDockActions(fits);
        paint();
        if (!fits || actionDock.childElementCount === 0) return;
        const x = capsule.left + (capsule.width - size) * 0.5;
        // Put the surface on the content side of the opener, not over it.
        const panelBottom = Math.min(bottom, y + size * 0.5 + 46);
        actionDock.style.setProperty('--m-rail-panel-width', `${Math.min(300, width - 2 * gap)}px`);
        const panel = actionDock.querySelector<HTMLElement>('.floating-actions-panel');
        const upper = panel
          ? placeUpperRailPopup(y + size / 2, top, bottom, panel.scrollHeight + panel.offsetHeight - panel.clientHeight)
          : null;
        actionDock.toggleAttribute('data-rail-panel-anchor', upper !== null);
        placeAction(x, y, size);
        actionDock.style.setProperty('--m-rail-panel-offset', `${upper ? upper.y - y : y + size - panelBottom}px`);
        actionDock.style.setProperty('--m-rail-panel-gap', `${gap}px`);
        actionDock.style.setProperty('--m-rail-panel-height', `${upper?.maxHeight ?? Math.max(0, Math.min(350, panelBottom - top))}px`);
        return;
      }
      clearSettingsBackInset();
      actionDock.removeAttribute('data-rail-panel-anchor');
      dock.removeAttribute('data-action-rail-low');
      dock.removeAttribute('data-action-rail-layout');
      dock.removeAttribute('data-action-rail-short');
      dock.removeAttribute('data-action-rail-compact');
      dock.removeAttribute('data-action-rail-tight');
      const horizontalWidth = box.width - inset('--safe-l') - inset('--safe-r');
      const mobileTap = inset('--mobile-tap') || 44;
      // Five destinations plus one action; if edge insets leave too little
      // room, use the existing in-page action rather than cover a tab.
      const fitsAndroidCapsule = root.dataset.mobileOs !== 'android' ||
        horizontalWidth >= 6 * mobileTap + 3 * gap + 2;
      setCanDockActions(!blocked && !side && !posture && box.width >= 320 && fitsAndroidCapsule &&
        (editingPanel || box.height >= 360));
      paint();
    };
    const schedule = () => { if (!raf) raf = requestAnimationFrame(measure); };
    measure();
    const observer = new ResizeObserver(schedule);
    observer.observe(viewport);
    observer.observe(nav);
    observer.observe(tabs);
    const layout = new MutationObserver(schedule);
    layout.observe(root, { attributes: true, attributeFilter: ['data-mobile-navigation-rail', 'data-fold-posture', 'data-android-multi-window', 'data-ios-native-bar', 'data-theme', 'style'] });
    layout.observe(actionDock, { childList: true, subtree: true, attributes: true, attributeFilter: ['data-expanded', 'aria-expanded'] });
    if (nodeSearchScreen && page) layout.observe(page, { childList: true, subtree: true });
    if (rulesView) layout.observe(rulesView, { attributes: true, attributeFilter: ['data-rules-view', 'data-dns-view'] });
    if (connectionsView) layout.observe(connectionsView, { childList: true });
    const pendingSlot = dock.querySelector('.m-pending-slot');
    if (pendingSlot) layout.observe(pendingSlot, { childList: true });
    window.visualViewport?.addEventListener('resize', schedule);
    return () => {
      cancelAnimationFrame(raf);
      observer.disconnect();
      layout.disconnect();
      clearClosePaint();
      clearNodeSearchReveal();
      clearSettingsBackInset();
      dock.removeAttribute('data-action-ime-occluded');
      dock.removeAttribute('data-action-rail-tight');
      window.visualViewport?.removeEventListener('resize', schedule);
    };
  }, [actionDock, active, navigationVisible, nodeSearchScreen, rulesScreen, connectionsScreen, settingsCatalogue, webSettingsBack]);

  return (
    <SettingsLayoutContext.Provider value={twoPaneSettings}>
      <div className="m-shell" data-responsive-scope="mchrome" data-navigation={managed ? 'native' : navigationVisible ? 'visible' : 'hidden'}
        data-settings-floating-back={webSettingsBack && navigationVisible ? '' : undefined}
        data-rail-detail={pushed && navigationVisible && !webSettingsBack ? '' : undefined} data-settings-layout={twoPaneSettings ? 'split' : 'compact'}>
        {/* 不滚动的边界承接断点和屏内 fixed 弹层；内层只滚动正文。字号继续继承根缩放。 */}
        <div className="m-screen-viewport" ref={viewportRef}>
          <div className="m-scroll" ref={scrollRef}
            onScroll={({ currentTarget }) => { currentTarget.toggleAttribute('data-scrolled', currentTarget.scrollTop > 4); }}>
            <FloatingActionDock.Provider value={navigationVisible && canDockActions && !locked ? actionDock : null}>
              <div className="m-page" ref={pageRef} tabIndex={-1}>{children}</div>
            </FloatingActionDock.Provider>
          </div>
        </div>
        {/* 停靠区（不滚）：待应用条槽位在上、底部导航在下。 */}
        <div
          className="m-dock"
          /* 隐藏导航时停靠区**本体留着**：`--safe-b` 那段手势条留白是它给的，
             整块拿掉会让二级页的最后一行压在手势条底下。它此时不该再画成一根条 ⇒ 底色与顶分隔
             线就地取消（外壳 CSS 已定稿，这两笔只能内联；`.m-pending-slot:empty` 那条仍生效）。 */
          style={navigationVisible ? undefined : { background: 'none', borderTop: 'none' }}
        >
          {/* toast 宿主。**停靠区的 `absolute` 子元素**（`bottom:100%`，见 `mobile.css`）：
              ① 不占布局 ⇒ toast 进出场不会把滚动区挤得跳一下；
              ② 隐藏导航时**停靠区本体仍在**（`--safe-b` 那段留白是它给的），
                 故宿主跟着留下，此时贴的是手势条上沿而不是导航上沿 —— 不需要第二套定位。 */}
          {toastHost}
          {/* 待应用/待保存条槽位（IA 裁定 #2）。空槽零 DOM 零高度，与桌面那条"差集为空即 return null"
              同一口径 —— 条自己在无事可做时返 null，槽位随之 `:empty`。 */}
          <div className="m-pending-slot" data-slot="pending-changes">
            {pendingBar}
          </div>
          {navigationVisible && <BottomNavigation active={active} onSelect={handleSelect} homeIndicator={homeIndicator} />}
          {navigationVisible && <div ref={setActionDock} className="floating-action-dock" />}
        </div>
      </div>
    </SettingsLayoutContext.Provider>
  );
}
