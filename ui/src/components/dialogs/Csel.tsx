/**
 * <Csel> —— 全应用统一的自定义下拉。
 *
 * 原型坑：csel 是全局单例菜单 `#csel-menu` 挂 winEl（`cselMenuEl` :5422）。在原生 `<dialog>` 下
 * **被 top-layer 遮盖 + inert 冻结**（菜单在 dialog 子树外）→ 不可见不可点。**从原型照搬会踩的第一个坑。**
 *
 * React 版实现：
 *  - dialog 内保留 listbox 子树以遵循 top-layer；其他位置 portal 到 body，避开 containment。
 *  - listbox 用 `position:fixed` 按触发器 getBoundingClientRect() 定位 + 近边翻转（computeCselPosition）
 *    → fixed 逃出 `.dlg-body` 的 `overflow-y:auto` 裁切（R8 下拉遮挡根治），坐标视口相对；
 *  - 键盘协议照原型（↑/↓/Enter/Space/Tab，cselKeyReduce）。Esc 在菜单内先关闭菜单，保留外层表单。
 *  - 受控组件 value/onChange，不保留隐藏原生 select（React 无存量 .value 读取包袱）；
 *  - 打开态经 ModalContext.cselCloseRef 上报 Modal（供 ESC/scrim 先关菜单）。
 *
 * 分组 <optgroup>（规则 15 类型 5 分组，D4）：options 由 `CselOption[]` 拓宽为
 * `CselOption[] | CselGroup[]`（ADDITIVE，扁平 100% 向后兼容——D3/D5/FieldRenderer 仍传扁平数组）。
 * 分组只改渲染结构（组头 + 选项行），导航仍走 flatIndex 数学（buildCselRows/cselKeyReduce），组头不占索引。
 */

import {
  useCallback,
  useContext,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from 'react';
import { createPortal } from 'react-dom';
import { PeerBadges } from '@/shared/PeerBadges';
import { getControlBoundary } from '@/lib/overlay-position';
import { ModalContext } from './Modal';
import { onAnchorScroll, revealSiblingGroup, useRevealAfterCommit } from '@/components/reveal';
import {
  buildCselRows,
  cselGroupIdAt,
  cselKeyReduce,
  computeCselPosition,
  cselFieldHorizontalBounds,
  CSEL_GAP,
  CSEL_EDGE,
  CSEL_ASIDE_MIN_WIDTH,
  getCselAside,
  getCselAsideSpace,
  flattenCselOptions,
  type CselGroup,
  type CselOptionLike,
  type CselPosition,
  type Rect,
} from './csel-logic';

export type CselOption = CselOptionLike;

export type { CselGroup } from './csel-logic';

export interface CselProps {
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
  /**
   * 选项：扁平 `CselOption[]`（向后兼容，绝大多数消费方）**或** 分组 `CselGroup[]`（D4 规则类型 5 分组）。
   * 二选一由 isCselGrouped 判别，扁平路径行为与分组前逐字一致。
   */
  options: readonly CselOption[] | readonly CselGroup[];
  id?: string;
  ariaLabel?: string;
  triggerButtonRef?: RefObject<HTMLButtonElement | null>;
  /** Return an open selector to its owning control if its trigger becomes disabled. */
  disabledFocusFallback?: RefObject<HTMLButtonElement | null>;
  /** Optional decorative leading glyph; the trigger keeps its accessible name. */
  leadingIcon?: ReactNode;
  /** 附加到 `.sel.csel` 外层的类名（工具栏 `.nt-proto`/`.nh-sort` 布局类须落在 `.sel` 上——
   *  `.node-toolbar > .sel` flex 规则依赖 `.sel` 为直接子；Settings 下拉的布局类同理）。 */
  className?: string;
  /** Prefer a sibling list beside the desktop floating actions panel. */
  panelAside?: boolean;
  /** Keep the first choice visible in a scrollable list (desktop protocol filter). */
  stickyFirstOption?: boolean;
  /** Keep a direct listbox at the trigger width and its inner field edges. */
  matchTriggerWidth?: boolean;
  /**
   * 可折叠分组（`CselGroup.id`）的**初始展开集**，每次打开菜单时重置为它。
   *
   * 折叠态是「本次打开」的临时视图态，不跨次残留：菜单关着的期间 `value` 可能被别处改掉，
   * 沿用上次的展开集就会展开错组。默认展开哪一组由调用方按语义算（节点选择器一律用
   * `domain/server-grouping` 的 `defaultOpenGroupIds`：只展开含当前选中项的那组）。
   * 省略 = 不折叠任何组（扁平 / 无 id 分组的既有消费方逐字不受影响）。
   */
  openGroupIds?: ReadonlySet<string>;
  /**
   * `value` 命中不了任何选项时触发器显示的文案（原生 `<select>` 的空态 placeholder 语义）。
   *
   * 存在的理由是**去掉一个 hack**，不是加能力：规则集选择器那类「动作型下拉」（选中即追加一条
   * 引用、`value` 恒为空串）此前靠塞一个 `{value:'', label:'从已下载的规则集添加…'}` 的假选项
   * 来给触发器供文案 —— 那个假选项会占一个扁平索引、能被 ↑/↓ 走到、能被 Enter「选中」（no-op），
   * 且**分组化之后无处安放**（它不属于内置也不属于外置，硬塞进任一组就是说谎）。
   * 省略 ⇒ 行为与之前逐字一致（命不中就显空串）。
   */
  placeholder?: string;
}

/** 未传 `openGroupIds` 时的稳定空集（每次新建会让 useState 初值/依赖数组无谓抖动）。 */
const NO_OPEN_GROUPS: ReadonlySet<string> = new Set();

interface OpenState {
  open: boolean;
  /** 触发器矩形（打开瞬间捕获，供菜单宽度锁定 + 定位测量） */
  rect: Rect | null;
}

export function Csel({
  value,
  onChange,
  disabled,
  options,
  id,
  ariaLabel,
  triggerButtonRef,
  disabledFocusFallback,
  leadingIcon,
  className,
  panelAside,
  stickyFirstOption,
  matchTriggerWidth,
  openGroupIds,
  placeholder,
}: CselProps) {
  const ctx = useContext(ModalContext);
  const wrapRef = useRef<HTMLDivElement>(null);
  const localTriggerRef = useRef<HTMLButtonElement>(null);
  const triggerRef = triggerButtonRef ?? localTriggerRef;
  const menuRef = useRef<HTMLDivElement>(null);

  const [state, setState] = useState<OpenState>({ open: false, rect: null });
  const [pos, setPos] = useState<CselPosition | null>(null);
  const [activeValue, setActiveValue] = useState<string>();
  const peerValueId = useId();
  const [openGroups, setOpenGroups] = useState<ReadonlySet<string>>(openGroupIds ?? NO_OPEN_GROUPS);

  // 扁平选项列表（value↔flatIndex 的单一口径，**与折叠无关**）+ 渲染行（分组时含组头，
  // 折叠组只渲染组头但索引照占，见 buildCselRows 头注）。
  const flat = useMemo(() => flattenCselOptions(options), [options]);
  const rows = useMemo(() => buildCselRows(options, openGroups), [options, openGroups]);

  const currentIndex = flat.findIndex((o) => o.value === value);
  const current = flat[currentIndex];
  // Live lists can reorder between ArrowDown and Enter. Removed options have no active index.
  const active = state.open ? flat.findIndex((o) => o.value === activeValue) : -1;
  /**
   * 触发器也吃 `danger` —— 菜单里表达不了「已选中的危险项」。
   *
   * 理由是层叠事实而非偏好：菜单内选中态由 `.csel-opt.on`（styles/index.css，**全仓共享、无容器
   * 前缀**、三处节点选择器统一门在守）占着 flow-weak/flow-hi，它必须赢过 `.danger`，否则那道门
   * 描述的「下拉里被选中的那一项在全仓是同一个视觉」就破了。⇒ 选中态的红只能落在触发器上，而
   * 触发器恰恰是菜单关着时（99% 的时间）唯一可见的那一格。
   */
  const currentDanger = current?.danger === true;

  const closeMenu = useCallback(() => {
    setState((s) => (s.open ? { open: false, rect: null } : s));
    setPos(null);
    // 焦点在 csel 内（trigger 或即将卸载的 option）→ 收回 trigger；在别处→不抢焦点。
    const wrap = wrapRef.current;
    if (wrap?.contains(document.activeElement) || menuRef.current?.contains(document.activeElement)) triggerRef.current?.focus();
  }, [triggerRef]);

  useLayoutEffect(() => {
    if (!state.open || !disabled || !disabledFocusFallback) return;
    const focused = document.activeElement;
    const ownedFocus = focused === document.body || wrapRef.current?.contains(focused) || menuRef.current?.contains(focused);
    closeMenu();
    if (ownedFocus) disabledFocusFallback.current?.focus({ preventScroll: true });
  }, [state.open, disabled, disabledFocusFallback, closeMenu]);

  const openMenu = useCallback(() => {
    const trig = triggerRef.current;
    if (!trig) return;
    const r = trig.getBoundingClientRect();
    // 折叠态每次开菜单重置（见 openGroupIds 的注释）。
    setOpenGroups(openGroupIds ?? NO_OPEN_GROUPS);
    setState({ open: true, rect: { left: r.left, top: r.top, bottom: r.bottom, width: r.width } });
    setActiveValue((current ?? flat[0])?.value);
  }, [current, flat, openGroupIds]);

  /** 展开/收起一个可折叠组（多组可同时展开，非手风琴互斥——与 `.mini-menu`/`.node-menu` 同款）。 */
  const scheduleReveal = useRevealAfterCommit();
  const toggleGroup = useCallback((gid: string) => {
    setOpenGroups((prev) => {
      const next = new Set(prev);
      if (next.has(gid)) next.delete(gid);
      else next.add(gid);
      return next;
    });
  }, []);

  const choose = useCallback(
    (i: number) => {
      const opt = flat[i];
      if (!opt || opt.disabled) return;
      if (opt.value !== value) onChange(opt.value);
      closeMenu();
    },
    [flat, value, onChange, closeMenu],
  );

  // 定位：菜单渲染后（layout 阶段）测高 → 计算 fixed 坐标 + 翻转，避免闪跳。
  // `openGroups` 进依赖：展开一个组会把菜单撑高，不重算就会从视口下沿溢出（翻转判据用的是旧高度）。
  useLayoutEffect(() => {
    if (!state.open || !state.rect) {
      setPos(null);
      return;
    }
    const menu = menuRef.current;
    if (!menu) return;
    const trigger = triggerRef.current;
    if (!trigger) return;
    const dock = trigger.closest<HTMLElement>('.floating-actions-panel');
    const panel = panelAside ? dock : null;
    const update = () => {
      const rect = trigger.getBoundingClientRect();
      const vp = { width: window.innerWidth, height: window.innerHeight };
      const boundary = getControlBoundary(trigger, { left: 0, top: 0, ...vp }, false);
      const panelRect = panel?.getBoundingClientRect();
      const asideSpace = panelRect && getCselAsideSpace(panelRect.left, boundary);
      const matchField = !panelAside && (matchTriggerWidth === true || !!trigger.closest('.dlg-body'));
      const maxWidth = asideSpace ? asideSpace.maxWidth : matchField
        ? cselFieldHorizontalBounds(boundary, vp.width).width
        : Math.max(0, Math.min(320, boundary.width - 2 * CSEL_EDGE));
      // Apply width constraints BEFORE measuring: wrapping changes the required height.
      const triggerWidth = Math.min(rect.width, maxWidth);
      menu.style.width = matchField ? `${triggerWidth}px` : 'max-content';
      menu.style.direction = getComputedStyle(trigger).direction;
      menu.style.minWidth = `${asideSpace ? CSEL_ASIDE_MIN_WIDTH : triggerWidth}px`;
      menu.style.maxWidth = `${maxWidth}px`;
      const border = menu.offsetHeight - menu.clientHeight;
      const naturalHeight = menu.scrollHeight + border;
      const height = Math.min(300, vp.height * 0.52, naturalHeight);
      const width = menu.getBoundingClientRect().width;
      const aside = asideSpace && panelRect && getCselAside(panelRect.left, rect.top, width, naturalHeight, boundary);
      const next: CselPosition = aside ? { ...aside, width, usable: true, flipped: false }
        : computeCselPosition(rect, height, vp, width, boundary, menu.style.direction === 'rtl', matchField);
      if (!next.usable) {
        menu.style.visibility = 'hidden';
        closeMenu();
        return;
      }
      setPos((old) => old && Object.keys(next).every((key) => old[key as keyof CselPosition] === next[key as keyof CselPosition]) ? old : next);
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(menu);
    observer.observe(trigger);
    if (panel) observer.observe(panel);
    for (const boundary of new Set([
      trigger.closest('[data-overlay-boundary], .card, .dlg-body, dialog'),
      trigger.closest('[data-overlay-boundary]'),
      trigger.closest('.dlg-body'),
      trigger.closest('dialog'),
    ])) {
      if (boundary) observer.observe(boundary);
    }
    // A dropdown can open before its owning dock finishes translating.
    // ResizeObserver does not report transform-only changes to a fixed menu's anchor.
    const settleDockAnchor = (event: TransitionEvent) => {
      if (event.target === dock && event.propertyName === 'transform' && dock?.dataset.expanded === 'true') update();
    };
    dock?.addEventListener('transitionend', settleDockAnchor);
    dock?.addEventListener('transitioncancel', settleDockAnchor);
    return () => {
      observer.disconnect();
      dock?.removeEventListener('transitionend', settleDockAnchor);
      dock?.removeEventListener('transitioncancel', settleDockAnchor);
    };
  }, [state.open, state.rect, openGroups, options, closeMenu, panelAside, matchTriggerWidth]);

  // 打开态副作用：上报 Modal（ESC/scrim 先关菜单）+ 外部点击/滚动/缩放关菜单（对齐原型 :5502）。
  useLayoutEffect(() => {
    if (!state.open) return;
    if (ctx) ctx.cselCloseRef.current = closeMenu;

    const onDown = (e: PointerEvent) => {
      const t = e.target as Node;
      // Modal handles the backdrop on pointerup. Closing here would also dismiss the form.
      if (ctx && t === wrapRef.current?.closest('dialog')) return;
      // 菜单可能 portal 到 body（脱离 wrapRef 子树，见下方 createPortal）→ 须同时查 menuRef，
      // 否则点菜单项时 pointerdown 先判「外部」关闭、卸载按钮 → onClick 落空（选不中）。
      if (wrapRef.current?.contains(t) || menuRef.current?.contains(t)) return;
      closeMenu();
    };
    const stopWatching = onAnchorScroll(triggerRef.current, closeMenu);
    document.addEventListener('pointerdown', onDown, true);
    window.addEventListener('resize', closeMenu);
    return () => {
      if (ctx && ctx.cselCloseRef.current === closeMenu) ctx.cselCloseRef.current = null;
      document.removeEventListener('pointerdown', onDown, true);
      stopWatching();
      window.removeEventListener('resize', closeMenu);
    };
  }, [state.open, ctx, closeMenu]);

  // 高亮项滚入可视（长列表）。
  useLayoutEffect(() => {
    if (!state.open || !pos) return;
    const el = menuRef.current?.querySelector<HTMLElement>('.csel-opt.active');
    el?.scrollIntoView({ block: 'nearest' });
  }, [state.open, pos, active]);

  const dismissOnEscape = (e: React.KeyboardEvent) => {
    // After repeated dismissals a dialog's native cancel event can be non-cancelable.
    if (e.key !== 'Escape' || e.defaultPrevented ||
        e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
    e.preventDefault();
    e.stopPropagation();
    if (!e.repeat) closeMenu();
  };

  const onTriggerKeyDown = (e: React.KeyboardEvent<HTMLButtonElement>) => {
    if (!state.open) {
      if (e.key === 'ArrowDown' || e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        openMenu();
      }
      return;
    }
    if (e.key === 'Escape') {
      dismissOnEscape(e);
      return;
    }
    // LOW-8：↑/↓ 跳过 disabled 选项，禁用行永不落为 active（否则 Enter 在其上是无声 no-op，体感卡死）。
    const key = e.key === 'Unidentified' && e.code === 'Tab' ? 'Tab' : e.key;
    const from = active < 0 && key === 'ArrowUp' ? 0 : active;
    const { active: next, action } = cselKeyReduce(from, flat.length, key, (i) => flat[i]?.disabled === true);
    if (action === 'close-blur') {
      // The event reaches Modal before React unmounts the options. Exclude them from this Tab's focus order.
      if (ctx && menuRef.current) menuRef.current.inert = true;
      closeMenu(); // Tab：不 preventDefault，放行默认焦点移出
      return;
    }
    if (action === 'none') return;
    e.preventDefault();
    if (action === 'move') {
      setActiveValue(flat[next]?.value);
      // 落进折叠组 ⇒ 就地展开那一组。组头不在焦点链里（菜单一 Tab 就关），不展开的话折叠组里的
      // 选项对键盘用户是**不可达的死区** —— 折叠是给鼠标省滚动的，不该顺手把一批节点藏死。
      const gid = cselGroupIdAt(options, next);
      if (gid !== undefined && !openGroups.has(gid)) toggleGroup(gid);
    } else if (action === 'choose') choose(active);
  };

  // Align width to the nearest card; ordinary shallow cards do not clip portalled list height.
  const menuStyle: React.CSSProperties = {
    position: 'fixed',
    boxSizing: 'border-box',
    width: 'max-content',
    maxHeight: pos?.maxHeight,
    left: pos?.left ?? state.rect?.left ?? 0,
    top: pos?.top ?? (state.rect ? state.rect.bottom + CSEL_GAP : 0),
    visibility: pos?.usable ? 'visible' : 'hidden',
  };

  // 菜单节点。`position:fixed` 本应相对视口，但 `.win`/`.main` 用 `container-type:inline-size`（container
  // query 需要）——container-type 隐含 layout containment，会给 fixed 后代建**包含块** → 菜单坐标被容器
  // 左上角偏移（工具栏/Settings 下拉右漂 148px 并裁切，真机实测）。dialog 内的 Csel 在 `<dialog>` top-layer
  // 里逃逸 containment（ctx 存在），故仅在**非 dialog（!ctx）**时 portal 到 body 逃出容器；坐标即恢复视口相对。
  const menuNode = (
    <div ref={menuRef} className="csel-menu" role="listbox" onKeyDown={dismissOnEscape} data-panel-aside={(panelAside && stickyFirstOption) || undefined} style={menuStyle}>
      {rows.map((row) => {
        if (row.kind === 'header') {
          const gid = row.groupId;
          // 不可折叠的组（规则类型 15×5 等）：组头仍是纯视觉分隔，不占扁平索引、不可聚焦。
          if (gid === undefined) {
            return (
              <div key={row.key} className="csel-grp" role="presentation">
                {row.label}
              </div>
            );
          }
          // 可折叠组：组头变成展开钮。**不给 role** —— listbox 里没有「可展开的组头」这个角色，
          // 硬套 `option`/`presentation` 都是撒谎（前者会被读成一个可选项，后者对可点元素非法）；
          // 用原生 button 的隐含角色 + aria-expanded，与 `.mini-menu`/`.node-menu` 的 `.ns-grp` 同形。
          return (
            <button
              key={row.key}
              type="button"
              className={`csel-grp csel-grp-t${row.collapsed ? '' : ' open'}`}
              aria-expanded={!row.collapsed}
              onClick={(e) => {
                const header = e.currentTarget;
                toggleGroup(gid);
                scheduleReveal(row.collapsed ? () => revealSiblingGroup(header) : null);
              }}
            >
              <svg
                className="csel-grp-chev"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth={2}
              >
                <path d="M9 6l6 6-6 6" />
              </svg>
              <span>{row.label}</span>
              <span className="csel-grp-c">{row.count}</span>
            </button>
          );
        }
        return (
          <button
            key={row.opt.online === undefined ? `opt-${row.flatIndex}` : `peer-${row.opt.value}`}
            type="button"
            className={`csel-opt${row.opt.value === value ? ' on' : ''}${row.flatIndex === active ? ' active' : ''}${row.opt.disabled ? ' disabled' : ''}${row.opt.danger ? ' danger' : ''}`}
            role="option"
            aria-selected={row.opt.value === value}
            aria-disabled={row.opt.disabled || undefined}
            data-online={row.opt.online}
            onClick={() => choose(row.flatIndex)}
            onMouseMove={() => setActiveValue(row.opt.value)}
          >
            {row.opt.icon}
            {/* `.csel-lbl`：有图标时 label 不再是 `:first-child`，prototype.css:1540 那条
                `.csel-opt > span:first-child`（flex:1 + 省略号）就命不中它 ⇒ 把 flex/截断钉在类上
                （规则在 styles/index.css 覆盖层）。无图标时两条同时命中，取值一致，行为不变。 */}
            <span className={`csel-lbl${row.opt.description ? ' has-description' : ''}`}>
              <span className="csel-primary">{row.opt.label}</span>
              {row.opt.description && <span className="csel-description">{row.opt.description}</span>}
              {row.opt.online !== undefined && <PeerBadges online={row.opt.online} capability={row.opt.capability} />}
            </span>
            <svg className="csel-ck" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2.4}>
              <path d="M5 12l5 5 9-11" />
            </svg>
          </button>
        );
      })}
    </div>
  );
  const menu = ctx ? menuNode : createPortal(menuNode, document.body);

  return (
    <div ref={wrapRef} className={`sel csel${state.open ? ' open' : ''}${className ? ` ${className}` : ''}`}>
      <button
        ref={triggerRef}
        type="button"
        disabled={disabled}
        id={id}
        className={`csel-trigger${currentDanger ? ' danger' : ''}`}
        aria-haspopup="listbox"
        aria-expanded={state.open}
        aria-label={ariaLabel}
        aria-describedby={ariaLabel && current?.online !== undefined ? peerValueId : undefined}
        onClick={(e) => {
          e.preventDefault();
          if (state.open) closeMenu();
          else openMenu();
        }}
        onKeyDown={onTriggerKeyDown}
      >
        {leadingIcon && <span className="csel-leading-icon" aria-hidden="true">{leadingIcon}</span>}
        <span className="csv" id={current?.online !== undefined ? peerValueId : undefined}>
          {current?.label ?? placeholder ?? ''}
          {current?.online !== undefined && current.description && ` · ${current.description}`}
          {current?.online !== undefined && <PeerBadges compact online={current.online} capability={current.capability} />}
        </span>
        <svg className="csel-chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
          <path d="M6 9l6 6 6-6" />
        </svg>
      </button>

      {state.open && menu}
    </div>
  );
}

export default Csel;
