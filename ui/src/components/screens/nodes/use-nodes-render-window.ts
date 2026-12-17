/**
 * 节点屏的可见集投影（`visibleServers`）和渲染窗口（`renderedServers` 与网格要用的 ref、style）。
 *
 * 只切渲染，不切数据：`visibleServers` 是搜索和协议筛选之后的完整结果，全选、测速和批选条都读它；
 * `renderedServers` 只喂网格的 `.map()`。`nodes-render-budget.test.tsx` 钉住这一条。
 */
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { ServerGroup } from '@/domain/server-grouping';
import { useRowWindow } from '@/lib/use-row-window';
import { useQualifiedLatencies } from '@/mobile/use-qualified-latencies';
import { projectVisibleServers, type NodesListSortKey } from './nodes-list-projection';

const useIsomorphicLayoutEffect = typeof window === 'undefined' ? useEffect : useLayoutEffect;

export function useNodesRenderWindow(params: {
  activeGroup: ServerGroup | undefined;
  search: string;
  protoFilter: string;
  sortKey: NodesListSortKey;
  /** 卡片还是列表；列数由样式决定，换视图后要重新量。 */
  view: string;
}) {
  const { activeGroup, search, protoFilter, sortKey, view } = params;
  // 只有按延迟排序时才订整张表，那时顺序要随每次回包重排。其余排序下父层不读延迟，
  // 每张 `NodeCard` 按自己的 id 订阅。
  const latencies = useQualifiedLatencies(activeGroup?.servers ?? [], sortKey === 'lat');
  const visibleServers = useMemo(
    () => projectVisibleServers(activeGroup, search, protoFilter, sortKey, latencies),
    [activeGroup, search, protoFilter, sortKey, latencies],
  );

  const gridRef = useRef<HTMLDivElement>(null);
  const [columns, setColumns] = useState(1);
  const { start, end, style, reveal } = useRowWindow(gridRef, '.main-scroll', visibleServers, columns);
  const renderedServers = useMemo(() => visibleServers.slice(start, end), [visibleServers, start, end]);
  useIsomorphicLayoutEffect(() => {
    const grid = gridRef.current;
    if (!grid) return;
    const measure = () => setColumns(getComputedStyle(grid).gridTemplateColumns.split(' ').length);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(grid);
    return () => observer.disconnect();
  }, [view]);

  /** 目标没画出来就滚过去，返回 `true`；下一次提交它就在了。 */
  const revealMissing = (index: number): boolean => {
    if (index >= start && index < end) return false;
    reveal(index);
    return true;
  };

  return { visibleServers, renderedServers, gridRef, gridStyle: style, revealMissing };
}
