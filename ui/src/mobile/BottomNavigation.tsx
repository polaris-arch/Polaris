/** Shared Web primary navigation; native UIKit owns its own bar. */
import { useEffect, useLayoutEffect, useRef, useState, type ReactElement, type SVGProps } from 'react';
import { useTranslation } from 'react-i18next';
import {
  NavConnectionsIcon,
  NavHomeIcon,
  NavNodesIcon,
  NavRulesIcon,
  NavSettingsIcon,
} from '@/components/Icons';
import type { IosTabIndicator } from '@/ipc/api/system';
import { DESTINATIONS, type DestinationId } from './destinations';

/** id → 图标。`Record<DestinationId, …>` ⇒ 新增目的地却忘了配图标，编译期即红。 */
const ICONS: Record<DestinationId, (p: SVGProps<SVGSVGElement>) => ReactElement> = {
  home: NavHomeIcon,
  nodes: NavNodesIcon,
  rules: NavRulesIcon,
  connections: NavConnectionsIcon,
  settings: NavSettingsIcon,
};

/** Use the real tap box, not viewport, font scale, or the glyph's intrinsic size. */
export function mobileNavGlyphSize(width: number, height: number): number {
  return Math.min(26, Math.max(14, Math.floor(Math.min(width, height) / 2)));
}

export function BottomNavigation({
  active,
  onSelect,
  homeIndicator,
}: {
  active: DestinationId;
  homeIndicator?: IosTabIndicator;
  /** 点非当前项 = 切换；**再点当前项** = 该栈回顶（spec「Interaction」），由外壳消费。 */
  onSelect: (id: DestinationId) => void;
}): ReactElement {
  const { t } = useTranslation();
  const navRef = useRef<HTMLElement>(null);
  const markRef = useRef<HTMLSpanElement>(null);
  // The plate answers the tap in the next frame. The page behind it may take longer to build.
  const [picked, setPicked] = useState<DestinationId>();
  const current = picked ?? active;
  const pick = (id: DestinationId) => {
    if (id === active) { onSelect(id); return; }
    setPicked(id);
    requestAnimationFrame(() => setTimeout(() => onSelect(id)));
  };
  const placeMark = () => {
    const mark = markRef.current;
    const item = navRef.current?.querySelector<HTMLElement>(".m-nav-item[aria-current='page']");
    if (!mark || !item?.offsetWidth) return;
    const size = Math.min(item.offsetWidth, item.offsetHeight) - 4;
    mark.style.width = mark.style.height = `${size}px`;
    mark.style.transform = `translate(${item.offsetLeft + (item.offsetWidth - size) / 2}px, ${
      item.offsetTop + (item.offsetHeight - size) / 2}px)`;
  };
  useLayoutEffect(placeMark, [current]);
  useEffect(() => setPicked(undefined), [active]);
  useLayoutEffect(() => {
    const items = navRef.current?.querySelectorAll<HTMLElement>('.m-nav-item');
    if (!items) return;
    const measure = () => {
      // A new size moves the plate at once. Only a new tab slides it.
      const mark = markRef.current!;
      mark.style.transition = 'none';
      placeMark();
      void mark.offsetWidth;
      mark.style.transition = '';
      // The five tabs and their companion share the smallest available icon box.
      let glyph = Infinity;
      for (const item of items) {
        if (!item.offsetWidth || !item.offsetHeight) continue;
        glyph = Math.min(glyph, mobileNavGlyphSize(item.offsetWidth, item.offsetHeight));
      }
      if (Number.isFinite(glyph)) navRef.current?.parentElement?.style.setProperty('--m-nav-glyph', `${glyph}px`);
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    for (const item of items) observer.observe(item, { box: 'border-box' });
    return () => observer.disconnect();
  }, []);
  return (
    // aria-label 复用桌面侧栏那条 `sidebar.primaryNav`（"主要导航"/"Primary navigation"）——
    // 它描述的是同一件事，且五语种早已齐备；为它另开一条 key 只会多一份要翻译的同义文案。
    <nav ref={navRef} className="m-nav" aria-label={t('sidebar.primaryNav')}>
      <div className="m-nav-tabs">
        <span ref={markRef} className="m-nav-mark" aria-hidden="true" />
        {DESTINATIONS.map((d) => {
          const Icon = ICONS[d.id];
          const isActive = d.id === current;
          const indicator = d.id === 'home' ? homeIndicator : undefined;
          const title = t(d.labelKey);
          return (
            <button
              aria-label={indicator ? t('mobileHome.navWithStatus', { title, status: t(
                indicator === 'connected' ? 'home.statusConnected' : 'home.statusProxyUnavailable',
              ) }) : title}
              aria-current={isActive ? 'page' : undefined}
              className="m-nav-item"
              key={d.id}
              onClick={() => pick(d.id)}
              type="button"
            >
              <span className="m-nav-icon-wrap">
                <Icon className="m-nav-icon" aria-hidden="true" />
                {indicator && <span className="m-nav-indicator" data-state={indicator} aria-hidden="true">
                  {indicator === 'connected' ? (
                    <svg viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8"
                      strokeLinecap="round" strokeLinejoin="round"><path d="m2.3 6 2.4 2.4L9.7 3.5" /></svg>
                  ) : '!'}
                </span>}
              </span>
            </button>
          );
        })}
      </div>
    </nav>
  );
}
