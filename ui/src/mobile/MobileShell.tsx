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
import { createContext, useLayoutEffect, useRef, useState, useSyncExternalStore, type ReactElement, type ReactNode } from 'react';
import { resolveTheme } from '@/components/layout/theme-state';
import type { UserConfig } from '@/contracts/types';
import { captureTopDismissal } from './back-stack';
import { BottomNavigation } from './BottomNavigation';
import type { IosTabIndicator } from '@/ipc/api/system';
import type { DestinationId } from './destinations';
import { useIosTabNavigation } from './ios-tab-navigation';

/*
 * ═══════════ 压栈状态：**每个目的地一格**，值 = 该栈顶上的二级页 id ═══════════
 *
 * # 为什么外壳要知道它（spec 的硬话）
 *
 * `mobile-screen-shell.md#Variants`：a pushed detail screen has a platform back affordance and
 * **no duplicate bottom navigation**；原稿 round5 的 UIKit 侧栏仍保留主导航和当前页返回。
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
  useLayoutEffect(() => {
    if (uiTheme === undefined) return; // Keep the native theme seed until config is known.
    const root = document.documentElement;
    const pageColor = root.dataset.mobileOs === 'ios'
      ? document.head.querySelector<HTMLMetaElement>('meta[name="theme-color"]') ??
        document.head.appendChild(document.createElement('meta'))
      : null;
    if (pageColor && !pageColor.name) pageColor.name = 'theme-color';
    const media = uiTheme === 'system' ? window.matchMedia('(prefers-color-scheme: dark)') : undefined;
    const apply = (): void => {
      const theme = resolveTheme({ uiTheme, seed: undefined, systemDark: media?.matches ?? false });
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
    return () => {
      media.removeEventListener('change', apply);
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [uiTheme]);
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
      const leftPadding = parseFloat(style.paddingLeft) - (railSide === 'left' ? edgeInset : 0);
      const rightPadding = parseFloat(style.paddingRight) - (railSide === 'right' ? edgeInset : 0);
      const left = rect.left + (railSide === 'left' ? railWidth : 0) + (rect.width - railWidth - pageWidth) / 2 + leftPadding;
      const width = pageWidth - leftPadding - rightPadding;
      // Leave room for the category list and an editable detail column; large text falls back naturally.
      let split = width >= 42 * font;
      for (const property of ['--settings-fold-columns', '--settings-fold-gap', '--settings-fold-offset', '--settings-fold-width']) page.style.removeProperty(property);
      if (root.dataset.foldPosture === 'book') {
        const start = parseFloat(rootStyle.getPropertyValue('--fold-start'));
        const end = parseFloat(rootStyle.getPropertyValue('--fold-end'));
        if (Number.isFinite(start) && Number.isFinite(end)) {
          const before = Math.max(0, Math.min(width, start - left - 8));
          const afterStart = Math.max(0, Math.min(width, end - left + 8));
          const after = width - afterStart;
          split = before >= 12 * font && after >= 20 * font;
          if (split) {
            page.style.setProperty('--settings-fold-columns', root.dir === 'rtl' ? `minmax(0, 1fr) ${before}px` : `${before}px minmax(0, 1fr)`);
            page.style.setProperty('--settings-fold-gap', `${afterStart - before}px`);
          } else {
            // A single pane uses the current page bounds rather than a hypothetical rail.
            const compactLeft = rect.left + parseFloat(style.paddingLeft);
            const compactWidth = rect.width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
            const compactBefore = Math.max(0, Math.min(compactWidth, start - compactLeft - 8));
            const compactAfterStart = Math.max(0, Math.min(compactWidth, end - compactLeft + 8));
            const compactAfter = compactWidth - compactAfterStart;
            page.style.setProperty('--settings-fold-offset', `${compactAfter > compactBefore ? compactAfterStart : 0}px`);
            page.style.setProperty('--settings-fold-width', `${Math.max(compactBefore, compactAfter)}px`);
          }
        }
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
    return () => {
      resize.disconnect();
      appearance.disconnect();
      window.removeEventListener('polaris-fold-layout-change', measure);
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
  const managed = useIosTabNavigation(active, !locked && (!pushed || rail !== 'none'), handleSelect, uiTheme, locked, homeIndicator);
  // UIKit's contentLayoutGuide already places the WebView inside the bar.
  // Only the Web fallback contributes a row/rail and moves its Back button.
  const navigationVisible = !managed && (!pushed || rail === 'guide');
  const [actionDock, setActionDock] = useState<HTMLDivElement | null>(null);
  const [canDockActions, setCanDockActions] = useState(false);
  useLayoutEffect(() => {
    const viewport = viewportRef.current;
    const dock = actionDock?.parentElement;
    const nav = dock?.querySelector<HTMLElement>('.m-nav');
    const tabs = nav?.querySelector<HTMLElement>('.m-nav-tabs');
    if (!viewport || !actionDock || !dock || !nav || !tabs || !navigationVisible) return;
    const root = document.documentElement;
    let raf = 0;
    const measure = () => {
      raf = 0;
      const box = viewport.getBoundingClientRect();
      const keyboard = window.visualViewport && root.clientHeight - window.visualViewport.height > 128;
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
      const lowerDock = root.dataset.mobileOs === 'android' && posture === 'tabletop' &&
        !root.hasAttribute('data-fold-lower-pane') && !blocked && box.width >= 320 && lowerHeight >= 3 * tap + gap;
      dock.toggleAttribute('data-action-lower-dock', lowerDock);
      if (lowerDock) {
        dock.style.setProperty('--m-action-lower-height', `${lowerHeight}px`);
        setCanDockActions(true);
        return;
      }
      if (side && root.dataset.mobileOs === 'android' && posture !== 'tabletop') {
        const surface = nav.getBoundingClientRect();
        const usable = surface.height - inset('--safe-t') - inset('--safe-b');
        const paneEnd = posture === 'book' && side === 'left' ? Math.min(box.right, inset('--fold-start')) : box.right;
        const width = paneEnd - box.left;
        const slotsAtBottom = posture === 'book' || box.width >= 52.5 * parseFloat(style.fontSize);
        dock.toggleAttribute('data-action-rail-low', slotsAtBottom);
        const fits = !blocked && width >= 240 && (editingPanel || usable >= 6 * tap + 4 * gap);
        setCanDockActions(fits);
        if (!fits || actionDock.childElementCount === 0) return;
        const capsule = tabs.getBoundingClientRect();
        const lowest = surface.bottom - inset('--safe-b') - tap;
        const y = Math.min(lowest, capsule.bottom + gap);
        const x = capsule.left + (capsule.width - tap) * 0.5;
        actionDock.style.setProperty('--m-rail-action-x', `${x}px`);
        actionDock.style.setProperty('--m-rail-action-y', `${y}px`);
        actionDock.style.setProperty('--m-rail-panel-width', `${Math.min(300, width - 2 * gap)}px`);
        actionDock.style.setProperty('--m-rail-panel-height', `${Math.max(0, y + tap - box.top - gap)}px`);
        return;
      }
      dock.removeAttribute('data-action-rail-low');
      setCanDockActions(!blocked && !side && !posture && box.width >= 320 &&
        (editingPanel || box.height >= 360));
    };
    const schedule = () => { if (!raf) raf = requestAnimationFrame(measure); };
    measure();
    const observer = new ResizeObserver(schedule);
    observer.observe(viewport);
    observer.observe(nav);
    observer.observe(tabs);
    const layout = new MutationObserver(schedule);
    layout.observe(root, { attributes: true, attributeFilter: ['data-mobile-navigation-rail', 'data-fold-posture'] });
    layout.observe(actionDock, { childList: true });
    const pendingSlot = dock.querySelector('.m-pending-slot');
    if (pendingSlot) layout.observe(pendingSlot, { childList: true });
    window.visualViewport?.addEventListener('resize', schedule);
    return () => {
      cancelAnimationFrame(raf);
      observer.disconnect();
      layout.disconnect();
      window.visualViewport?.removeEventListener('resize', schedule);
    };
  }, [actionDock, navigationVisible]);

  return (
    <SettingsLayoutContext.Provider value={twoPaneSettings}>
      <div className="m-shell" data-responsive-scope="mchrome" data-navigation={managed ? 'native' : navigationVisible ? 'visible' : 'hidden'}
        data-rail-detail={pushed && navigationVisible ? '' : undefined} data-settings-layout={twoPaneSettings ? 'split' : 'compact'}>
        {/* 不滚动的边界承接断点和屏内 fixed 弹层；内层只滚动正文。字号继续继承根缩放。 */}
        <div className="m-screen-viewport" ref={viewportRef}>
          <div className="m-scroll" ref={scrollRef}>
            <FloatingActionDock.Provider value={navigationVisible && canDockActions && !locked ? actionDock : null}>
              <div className="m-page" ref={pageRef}>{children}</div>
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
