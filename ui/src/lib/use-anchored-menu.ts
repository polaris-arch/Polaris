/**
 * 锚定下拉菜单的**定位 + 首项聚焦** —— 原型 `miniMenu`（`proto:3245-3253`）的两条腿。
 *
 * # 为什么是一个 hook 而不是每处各写一遍
 *
 * 本仓有 5 处 `.mini-menu`（节点页 3 处、订阅信息条 1 处、应用分流策略 pill 1 处）。此前：
 *  - 前 4 处是纯 CSS 锚定（`top:calc(100% + 6px)` + `left/right:0`），**零测量零 clamp**
 *    ⇒ 窄窗 / 触发钮靠边时菜单溢出窗口（`proto:3249-3251` 的四向夹紧没移植）；
 *  - 第 5 处自己写了一份测量 + `Math.min(...)`，**缺 `Math.max(8, …)` 那一半**
 *    ⇒ 容器比菜单还窄时给出负坐标。这正是 `overlay-position.ts:56` 头注说的「抄第二遍必然分叉」。
 *
 * 边界数学收在 `placeAnchoredMenu`（纯函数，可在 node 环境直测）；本 hook 只做「量 → 落位 → 聚焦」，
 * 与 `lib/confirm-twice.ts` 同一分层理由（vitest 是 `environment:'node'`，hook 本身渲染不了）。
 *
 * # 为什么保留 `position:absolute`
 *
 * `.win` 是 `container: win / inline-size`（`prototype.css:108`），隐含 layout containment ⇒ 它会给
 * `position:fixed` 后代建包含块，「fixed 相对视口」在这里不成立。菜单继续相对最近的定位祖先绝对定位，
 * 只把坐标改成**实测 + 在 `.win` 内 clamp** 的结果（算完再减去定位祖先的偏移换回本地坐标系）。
 *
 * # 关闭腿不在这里
 *
 * 点外部 / ESC 关闭各消费点已有各自的 effect。把它们收口是另一条判定（浮层关闭腿无单点收口），
 * 需要先裁定事件类型（`click` vs `mousedown`）与跨浮层的 ESC 优先级链，**不在本 hook 射程内**。
 */
import { useLayoutEffect, useRef, useState } from 'react';
import { placeAnchoredMenu, placeDockSideMenu, type MenuAlign, type OverlayBox } from './overlay-position';

/** 菜单与触发钮的竖直间距 —— 沿用本仓既有的 6px（原型是 4px，此处不为对拍去动既定观感）。 */
export const ANCHORED_MENU_GAP = 6;

/** 菜单项选择器（原型 `:3253` 的 `m.querySelector('.mi')`）。 */
const MENU_ITEM_SELECTOR = '.mi';

export interface AnchoredMenu<A extends HTMLElement, M extends HTMLElement> {
  /** 挂在触发钮（或包住它的定位容器）上。 */
  anchorRef: React.RefObject<A | null>;
  /** 挂在 `.mini-menu` 根上。 */
  menuRef: React.RefObject<M | null>;
  /** Keeps the menu unpainted before the first measurement. */
  style: React.CSSProperties;
  /** The desktop dock child is inert while its first geometry is measured. */
  positioned: boolean;
}

export function useAnchoredMenu<A extends HTMLElement, M extends HTMLElement>(
  open: boolean,
  align: MenuAlign,
  placement?: 'desktop-dock-aside',
): AnchoredMenu<A, M> {
  const anchorRef = useRef<A>(null);
  const menuRef = useRef<M>(null);
  const aside = placement === 'desktop-dock-aside';
  const focusedMenu = useRef<M | null>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);

  useLayoutEffect(() => {
    if (!open) {
      setPos(null);
      focusedMenu.current = null;
      return;
    }
    const anchor = anchorRef.current;
    const menu = menuRef.current;
    if (!anchor || !menu) return;

    const wrapEl = document.querySelector('.win');
    const dock = aside ? anchor.closest<HTMLElement>('.floating-actions-panel') : null;
    const position = () => {
      const wrapRect = wrapEl?.getBoundingClientRect();
      // Clamp into the app window if mounted, else into the viewport.
      const box: OverlayBox = wrapRect ??
        { left: 0, top: 0, width: window.innerWidth, height: window.innerHeight };
      const triggerRect = anchor.getBoundingClientRect();
      const menuRect = menu.getBoundingClientRect();
      const size = { w: menuRect.width, h: menuRect.height };
      const placed = dock
        ? placeDockSideMenu(triggerRect, dock.getBoundingClientRect(), size, box, ANCHORED_MENU_GAP)
        : placeAnchoredMenu(triggerRect, size, box, align, ANCHORED_MENU_GAP);

      // Convert client coordinates back to the nearest positioning ancestor.
      const parent = (menu.offsetParent as HTMLElement | null)?.getBoundingClientRect();
      const left = placed.left - (parent?.left ?? 0);
      const top = placed.top - (parent?.top ?? 0);
      setPos(old => old?.left === left && old.top === top ? old : { left, top });
    };

    position();
    if (!aside) {
      menu.querySelector<HTMLElement>(MENU_ITEM_SELECTOR)?.focus();
      return;
    }
    const observer = new ResizeObserver(position);
    observer.observe(menu);
    if (dock) observer.observe(dock);
    window.addEventListener('resize', position);
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', position);
    };
  }, [open, align, aside]);

  // The desktop dock child becomes focusable only after its measured position
  // unhides it. Do this once per opening, not on every resize or scroll.
  useLayoutEffect(() => {
    const menu = menuRef.current;
    if (!aside || !open || !pos || !menu || focusedMenu.current === menu) return;
    focusedMenu.current = menu;
    menu.querySelector<HTMLElement>(MENU_ITEM_SELECTOR)?.focus({ preventScroll: true });
  }, [aside, open, pos]);

  return {
    anchorRef,
    menuRef,
    positioned: pos !== null,
    // Opacity plus inert avoids inherited hidden visibility persisting onto the
    // first item as layout commits and programmatic focus enters the menu.
    style: pos
      ? { position: 'absolute', left: pos.left, top: pos.top }
      : { position: 'absolute', left: 0, top: 0, ...(aside ? { opacity: 0 } : { visibility: 'hidden' }) },
  };
}
