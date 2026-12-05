import { IosPageActions } from '../IosPageActions';
import { NodeLocateIcon } from '@/icons/NodeLocateIcon';
import { FloatingActions, FloatingActionDock } from '@/shared/FloatingActions';
import { selectedDeletableIds } from '@/components/screens/nodes/nodes-logic';
import { MeasurementLabel } from '../MeasurementLabel';
import { MobileSpeedTestProgress } from '../MobileSpeedTestProgress';
import { MobileSelect as MobileSelect } from '../MobileSelect';
/**
 * 移动端「节点」屏的**呈现层**（IA spec §2.1）。纯组件：不读 store、不发 IPC、不碰 `document`，
 * 全部输入经 `view-model.ts` 的 props 进来 —— 这样门才能在 node 环境下真渲染它并对着 DOM 断言。
 *
 * ── DOM 序 = 重要性序（IA §2 前言）────────────────────────────────────────────
 *   .mn-top（sticky）  ① 页头（标题 + 次级计数 + 全部测速 + 添加）
 *                      ② 分组段（自建 / 组网 / 每个订阅，带计数角标）
 *                      ③ 工具栏（搜索 + 筛选/排序）
 *   ④ 订阅摘要（仅订阅分组）
 *   ⑤ 安全注脚（TsExitWarning）+ 组网隧道健康
 *   ⑥ 列表
 *   ⑦ 批量条（sticky bottom，仅批选态）
 *
 * 页头与分组段合成**一块** sticky：spec 要求「页头固定 + 分组段吸在页头下」，两者都钉在滚动区顶端，
 * 合成一块与分别两块 sticky 的可见结果逐像素相同，而后者要给第二块算一个「页头有多高」的偏移 ——
 * 那个数会随 Dynamic Type 变，写死就漂。**结构上不需要的数就不要引进来。**
 *
 * ── IA 裁定 #3：`TsExitWarning` 移植的是不变量，不是坐标 ─────────────────────
 * 不变量 =「**紧贴每一个**能产生该状态的控件」。本屏能产生该状态的控件只有一类：每一行的
 * 「设为出口」（整行即按钮，桌面整卡同语义）。它们全部落在 `[data-exit-scope]` 这一个容器里，
 * 警示就渲染在同一个容器内、列表正上方 —— 这是「紧贴」在一个纵向列表上的形态。
 *
 * 每一颗写 exit_node 的控件都必须带 `data-exit-write`。这不是装饰：门会
 *  ① 扫 `ui/src/mobile/**` 全部源码，找出所有绑了出口写入回调的 JSX 元素，
 *     断言它们**逐个**带这个标记（新加一颗不带标记的 ⇒ 当场红）；
 *  ② 真渲染本屏，断言每一个带标记的元素都与一条 `data-ts-exit-warning` 同处一个 scope。
 * 只钉「本屏上有一处警示」守不住第二个入口 —— 那正是这类静默直连泄漏活下来的方式。
 *
 * 卡片和列表复用同一批节点，只有内容区能并排放下两张卡片时才提供切换。
 *
 * ── §4.12：hover 承载的解释全部换常驻通道 ──────────────────────────────────
 * 触屏没有 hover。说明随行内状态、动作行或同一控件旁的详情入口呈现。
 */
import { useCallback, useContext, useLayoutEffect, useRef, useState, type ReactElement, type ReactNode } from 'react';
import { NodeSpeedIcon } from '@/icons/NodeSpeedIcon';
import type { NodeViewMode } from '@/store/use-node-view-store';
/* 延迟分档取桌面**已有**的那条腿，不在这里另写阈值：同一个 42ms 在两个客户端上必须读成同一档，
   就地抄一份阈值等于给「快」这个词造第二个定义。`format.ts` 是纯 `.ts`、无 CSS、不导出组件，
   契约 A1 的两条风险（视觉走桌面层叠链 / 控件藏到门的取材面外）一条都不成立。 */
import { latLevel, type LatLevel } from '@/components/screens/shared/format';
import { useDismissableLayer } from '../back-stack';
import { MobileInfo } from '../MobileInfo';
import { MobileActionReasonButton } from '../MobileActionReasonButton';
import { MobileMeshRouteEvidence, MobileObservedTailnetDetails, meshRouteSummaryKey } from '../MobileMeshRouteEvidence';
import { MobileToolbarSearchField, MobileToolbarSearchToggle, useMobileToolbarSearch } from '../MobileToolbarSearch';
import { TS_EXIT_SUMMARY_KEY } from '../ts-exit-help';
import { SheetHeading } from '../SheetHeading';
import { useSheetFocus } from '../use-sheet-focus';
import { AddIcon, BackIcon, ViewSwitch } from '../screens/rules/Primitives';
import { speedTestBlockedReason } from './view-model';
import type {
  EmptyKind,
  GroupTabVM,
  NodeRowVM,
  NodesScreenViewProps,
  SheetItem,
} from './view-model';

/* ────────────────────────────────────────────────────────────────────────────
 * 图标：只用 `icons/icon-registry.json` 登记过的那几个（policy: reuse-current-client-only，
 * allowRedesign: false，missingIconBehavior: omit the icon or request an approved source;
 * never invent one）。字形的 path data 逐字取自桌面同名控件，**不重画**；内联而不是 import
 * 桌面 `.tsx`（契约 A1）。其余位置一律用文字标签 —— 未登记的图标宁可不画。
 * ──────────────────────────────────────────────────────────────────────────── */

/** `state.warning`：逐字取自桌面 `home/TsExitWarning.tsx` 的三角警示。 */
function NodeToolIcon({ kind }: { kind: 'filter' | 'sort' | 'batch' }): ReactElement {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}
    strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    {kind === 'filter' && <path d="M4 6h16M7 12h10M10 18h4" />}
    {kind === 'sort' && <path d="M4 6h13M4 12h8M4 18h8M17 14v7M14 17l3 3 3-3" />}
    {kind === 'batch' && <>
      <path d="M9 11l3 3L22 4" />
      <path d="M21 12v7a2 2 0 01-2 2H5a2 2 0 01-2-2V5a2 2 0 012-2h11" />
    </>}
  </svg>;
}

function WarningGlyph(): ReactElement {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} aria-hidden>
      <path d="M12 3.2L21 19H3z" />
      <path d="M12 10v4M12 17h.01" />
    </svg>
  );
}

/** `state.info`：逐字取自桌面 `home/MeshTunnelHealth.tsx` 的圆圈感叹号。两条注脚**用不同图标**
 *  区分「公网不经这条隧道」与「这条隧道本身通不通」—— 桌面那条理由原样成立。 */
function InfoGlyph(): ReactElement {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} aria-hidden>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 7.5v5M12 16h.01" />
    </svg>
  );
}

/* ────────────────────────────────────────────────────────────────────────────
 * bottom-sheet（§3.1 第 14 条）：桌面 `dialogs/Modal.tsx` 的三段式结构原样搬到底部锚定容器。
 * 遮罩点击关闭对应桌面那条「两次 pointer 事件都落在遮罩上才关」的规则 —— 理由相同：
 * 不因一个起点在内容里的手势而关闭。
 * ──────────────────────────────────────────────────────────────────────────── */
export function Sheet({
  title,
  onClose,
  closeLabel,
  children,
  nativeClose = false,
}: {
  title: string;
  onClose: () => void;
  closeLabel: string;
  children: ReactNode;
  nativeClose?: boolean;
}): ReactElement {
  /* 系统返回键关掉的就是这一层。本屏五处面板（添加 / 更多 / 行动作 / 订阅 / 筛选排序）都只在
     打开时渲染本组件 ⇒ 恒 `true`。**导出**是为了让门能单独把它渲染开 —— 面板的开合是
     `NodesScreenView` 的屏内 `useState`，容器外驱动不动，不导出就只能靠源码扫描代替行为断言。 */
  const pageLayer = useDismissableLayer(true, onClose);
  const panel = useRef<HTMLDivElement>(null);
  useSheetFocus(panel, true, onClose, { initialFocus: '.mn-sheet-body button:not(:disabled)', allowToast: true });
  return (
    <div className="mn-sheet-layer" role="dialog" aria-modal="true" aria-label={title}>
      <button type="button" className="mn-sheet-scrim" aria-label={closeLabel} onClick={onClose}
        aria-hidden={nativeClose || undefined} tabIndex={nativeClose ? -1 : undefined} />
      <div ref={panel} className="mn-sheet" tabIndex={-1}>
        <div className="mn-sheet-grip" aria-hidden />
        <SheetHeading title={title} onClose={onClose} closeLabel={closeLabel} className="mn-sheet-head m-menu-heading"
          closeClassName="mn-sheet-close" pageLayer={nativeClose ? pageLayer : undefined} />
        <div className="mn-sheet-body">{children}</div>
      </div>
    </div>
  );
}

/** Blocked actions stay in place and explain why on demand. */
function SheetRow({ item, onDone, busy = false, stayOpen = false }: {
  item: SheetItem; onDone: () => void; busy?: boolean; stayOpen?: boolean;
}): ReactElement {
  return (
    <div className={`mn-sheet-row${item.danger === true ? ' danger' : ''}`}>
      <MobileActionReasonButton
        className="mn-sheet-btn"
        label={item.label}
        reason={item.disabledReason}
        aria-description={item.description}
        disabled={busy}
        aria-busy={busy}
        onClick={() => {
          item.onSelect?.();
          if (!stayOpen) onDone();
        }}
      >
        {item.label}
      </MobileActionReasonButton>
    </div>
  );
}

/* ────────────────────────────────────────────────────────────────────────────
 * 分组段（§3.1 第 6 条 segmented-tabs，touch-adapted）：横向滚动 + **选中项滚进视野** +
 * 每项最小 48 高；计数角标、下划线、字型全不变。前两项就是这条组件被列为 touch-adapted 的
 * 那两项改动，缺一条都不叫做完。
 * ──────────────────────────────────────────────────────────────────────────── */
function GroupSegments({
  groups,
  activeTab,
  onSelectTab,
  t,
}: {
  groups: readonly GroupTabVM[];
  activeTab: string;
  onSelectTab: (id: string) => void;
  t: NodesScreenViewProps['t'];
}): ReactElement {
  const strip = useRef<HTMLDivElement>(null);
  const track = useRef<HTMLElement>(null);
  const [edges, setEdges] = useState({ overflow: false, previous: false, next: false });
  const updateEdges = useCallback(() => {
    const nav = track.current;
    const outer = strip.current;
    if (!nav || !outer || !nav.firstElementChild || !nav.lastElementChild) return;
    const first = nav.firstElementChild.getBoundingClientRect();
    const last = nav.lastElementChild.getBoundingClientRect();
    const bounds = nav.getBoundingClientRect();
    const rtl = getComputedStyle(nav).direction === 'rtl';
    const overflow = Math.max(first.right, last.right) - Math.min(first.left, last.left) > outer.clientWidth + 1;
    const previous = rtl ? first.right > bounds.right + 1 : first.left < bounds.left - 1;
    const next = rtl ? last.left < bounds.left - 1 : last.right > bounds.right + 1;
    setEdges(current => current.overflow === overflow && current.previous === previous && current.next === next
      ? current : { overflow, previous, next });
  }, []);

  useLayoutEffect(() => {
    if (!track.current || !strip.current) return;
    const observer = new ResizeObserver(updateEdges);
    observer.observe(strip.current);
    observer.observe(track.current);
    for (const item of track.current.children) observer.observe(item);
    updateEdges();
    return () => observer.disconnect();
  }, [groups, updateEdges]);

  useLayoutEffect(() => {
    // Reveal the selected tab by moving only this track, never the sticky page.
    const nav = track.current;
    const item = nav?.querySelector('[aria-current="true"]')?.getBoundingClientRect();
    if (!nav || !item) return;
    const bounds = nav.getBoundingClientRect();
    const delta = item.width > bounds.width
      ? (getComputedStyle(nav).direction === 'rtl' ? item.right - bounds.right : item.left - bounds.left)
      : item.left < bounds.left ? item.left - bounds.left : Math.max(0, item.right - bounds.right);
    if (delta !== 0) nav.scrollBy({ left: delta, behavior: 'instant' });
    updateEdges();
  }, [activeTab, edges.overflow, updateEdges]);

  function move(direction: -1 | 1): void {
    const nav = track.current;
    if (!nav) return;
    const sign = getComputedStyle(nav).direction === 'rtl' ? -direction : direction;
    nav.scrollBy({ left: sign * Math.max(44, nav.clientWidth - 16), behavior: 'instant' });
    updateEdges();
  }

  return (
    <div ref={strip} className="mn-group-strip">
      {edges.overflow && (
        <button className="mn-group-step" type="button" aria-label={t('nodes.mobileGroupsPrevious')}
          disabled={!edges.previous} onClick={() => move(-1)}><BackIcon /></button>
      )}
      <nav ref={track} className="mn-segs" aria-label={t('nodes.mobileGroupsLabel')} onScroll={updateEdges}>
        {groups.map((g) => (
          <button
            key={g.id}
            type="button"
            className="mn-seg"
            aria-current={g.id === activeTab ? 'true' : undefined}
            onClick={() => onSelectTab(g.id)}
          >
            <span className="mn-seg-label">{g.label}</span>
            {g.count > 0 && <span className="mn-seg-count">{g.count}</span>}
            {/* 失败标记带**文案**，与桌面同键（`NodesTabs.tsx:71`）。此前这里是一个裸「!」：
                不切过去就不知道它是什么意思，读屏软件读出来的也只是「感叹号」——§4.12 那句
                「含义够不着的角标比没有角标更坏，它会被读成装饰」说的就是这一颗。
                `.mn-segs` 是 overflow-x:auto、`.mn-seg` 是 nowrap，容得下，不必改样式。 */}
            {g.failureDetail !== undefined && (
              <span className="mn-pill err">{t('nodes.subUpdateFailed')}</span>
            )}
          </button>
        ))}
      </nav>
      {edges.overflow && (
        <button className="mn-group-step mn-group-next" type="button" aria-label={t('nodes.mobileGroupsNext')}
          disabled={!edges.next} onClick={() => move(1)}><BackIcon /></button>
      )}
    </div>
  );
}

/** 一行节点。桌面 `.nd-card` 的视觉词汇原样过来；变的只是**动作从铺开改为可达**（§3.1 第 18 条）。 */
/** The card retains its status pills; all applicable background explanations share one details entry. */
export function nodeExplanationSections(row: NodeRowVM, t: NodesScreenViewProps['t']): readonly { title: string; text: string }[] {
  const sections: { title: string; text: string }[] = [];
  if (!row.speedTestable && row.speedTestBlockedHint !== undefined && !row.stagedOnly) {
    sections.push({ title: t('mobileHelp.speedTest'), text: row.speedTestBlockedHint });
  }
  if (row.speedTestable && row.latencyMs === null) {
    sections.push({ title: t('nodes.timeout'), text: t('nodes.timeoutHint') });
  }
  if (row.lanOnly) sections.push({ title: t('nodes.lanOnly'), text: t('nodes.lanOnlyHint') });
  if (row.stagedOnly) sections.push({ title: t('home.stagedOnlyBadge'), text: t('mobileHelp.stagedNodeDetails') });
  return sections;
}

function NodeRow({
  row,
  t,
  batchMode,
  selected,
  onUseAsExit,
  onToggleSelect,
  onOpenActions,
}: {
  row: NodeRowVM;
  t: NodesScreenViewProps['t'];
  batchMode: boolean;
  selected: boolean;
  onUseAsExit: (row: NodeRowVM) => void;
  onToggleSelect: (row: NodeRowVM) => void;
  onOpenActions: (row: NodeRowVM) => void;
}): ReactElement {
  /*
   * 延迟位：陈旧必须读作陈旧、不可测必须读作不可测 —— 都不许渲染成一个数（IA §2.1 States）。
   *
   * 文案与**分档色**走同一条分支链，一次算出来。两处各判各的会造出「写着『超时』却染成中性色」
   * 这种自相矛盾的格子 —— 那正是把一条判据复制成两条的标准后果。
   */
  const lat: { readonly text: string; readonly level: LatLevel } = !row.speedTestable
    ? { text: t(row.stagedOnly ? 'mobileHelp.stagedSpeedTest' : 'nodes.speedTestNotApplicable'), level: 'none' }
    : row.latencyMs === null
      ? { text: t('nodes.timeout'), level: 'dead' }
      : row.latencyMs === undefined
        ? { text: '', level: 'none' }
        : row.latencyStale
          ? /* IA §2.1 States：陈旧**渲染成陈旧，绝不渲染成一个数**。桌面用半透明保留数值，
               那条信号在手机上太容易被读成「就是这个值」——而 30 分钟前的 42ms 与刚测的 42ms
               对用户的下一步含义完全不同。色也跟着退到 `none`：给一个过期的数染上绿，
               等于用颜色把刚才那句话收回去。 */
            { text: t('nodes.mobileLatencyStale'), level: 'none' }
          : { text: `${row.latencyMs} ms`, level: latLevel(row.latencyMs) };
  const numericLatency = row.speedTestable && typeof row.latencyMs === 'number' && !row.latencyStale;
  const explanations = nodeExplanationSections(row, t);
  const hasMeshRoute = row.meshRouteReport !== undefined;
  const hasDetails = explanations.length > 0 || hasMeshRoute || row.observedTailnet !== undefined;

  return (
    <div role="listitem" className={`mn-row${row.isCurrent ? ' cur' : ''}${selected ? ' sel' : ''}`}>
      {/*
        整行 = 主动作。批选态下是勾选，否则是**设为出口** —— 后者是本屏唯一能写 exit_node 的控件，
        故带 `data-exit-write`。改这一行前先读文件头注里门的两条腿。
      */}
      <button
        type="button"
        className="mn-row-main"
        data-exit-write={batchMode ? undefined : 'node-use'}
        aria-pressed={batchMode ? selected : undefined}
        aria-current={!batchMode && row.isCurrent ? 'true' : undefined}
        onClick={() => (batchMode ? onToggleSelect(row) : onUseAsExit(row))}
      >
        <span className="mn-row-copy">
          <span className="mn-row-head">
            <span className={`mn-name${row.invalidReason !== undefined ? ' invalid' : ''}`}>
              {row.server.name}
            </span>
          </span>
          <span className="mn-pills">
            <span className="mn-pill proto">{row.protocolLabel}</span>
            {row.transport !== '' && <span className="mn-xfer">{row.transport}</span>}
            {row.isCurrent && <span className="mn-pill cur">{t('nodes.selectedChoice')}</span>}
            {row.isExit && !row.isCurrent && (
              <span className="mn-pill exit">{t('nodes.exitCapableBadge')}</span>
            )}
            {row.lanOnly && <span className="mn-pill warn">{t('nodes.lanOnly')}</span>}
            {row.stagedOnly && <span className="mn-pill warn">{t('mobileHelp.stagedNode')}</span>}
          </span>
          {hasMeshRoute && <span className="mn-route-summary">{t(row.meshRouteRunningVerified
            ? 'mobileMeshRouteEvidence.summary.runningVerified' : meshRouteSummaryKey(
            row.meshRouteReport ?? null, row.server.id, row.meshRoutePrevious, row.meshRouteLegacy,
            row.meshRouteContextMismatch,
          ))}</span>}
          {/* Invalid configuration remains directly visible and actionable, rather than hidden in help. */}
          {row.invalidReason !== undefined && <span className="mn-note">{row.invalidReason}</span>}
        </span>
        <span className={`mn-lat ${lat.level}`} data-numeric={numericLatency ? '' : undefined}>{row.speedTestable ? <MeasurementLabel serverId={row.server.id} displayedServer={row.server} translate={t} mobileGrade /> : lat.text}</span>
        {row.sourceLabel && <span data-node-source="">{row.sourceLabel}</span>}
      </button>
      {/* Both secondary controls are outside the exit-selection button. Opening help never selects a node. */}
      {(hasDetails || !batchMode) && <span className="mn-row-actions">
      {hasDetails && <MobileInfo
        title={t('mobileHelp.nodeDetails', { name: row.server.name })}
        triggerLabel={t('common.viewDetails', { title: row.server.name })}
        details={<>
          {hasMeshRoute && <MobileMeshRouteEvidence report={row.meshRouteReport ?? null}
            serverId={row.server.id} previous={row.meshRoutePrevious} legacy={row.meshRouteLegacy}
            contextMismatch={row.meshRouteContextMismatch}
            nameOf={(id) => row.meshRouteNames?.get(id) ?? id} />}
          {row.observedTailnet && <MobileObservedTailnetDetails server={row.server} status={row.observedTailnet} />}
          {explanations.map((section, index) => <section key={index}><h3>{section.title}</h3><p>{section.text}</p></section>)}
        </>}
      />}
      {!batchMode && (
        <button
          type="button"
          className="mn-row-more"
          aria-label={`${row.server.name} · ${t('nodes.mobileRowMore')}`}
          onClick={() => onOpenActions(row)}
        >
          {/* `navigation.chevron`（已登记）：这颗打开的是本行的动作面，语义就是「展开到别处」。 */}
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden>
            <path d="M9 6l6 6-6 6" />
          </svg>
        </button>
      )}
      </span>}
    </div>
  );
}

const EMPTY_KEY: Record<EmptyKind, string> = {
  filtered: 'nodes.emptyFiltered',
  sub: 'nodes.emptySub',
  mesh: 'nodes.meshEmpty',
  all: 'nodes.empty',
};

/** 组网隧道健康的文案表（照抄桌面 `MeshTunnelHealth.tsx` 的 `TEXT_KEY`，一档不多一档不少）。 */
const MESH_HEALTH_KEY: Record<string, string> = {
  'ts-expired': 'home.meshTunnelTsExpired',
  'ts-not-running': 'home.meshTunnelTsNotReady',
  'ts-peers-offline': 'home.meshTunnelTsPeersOffline',
  'vpn-error': 'home.meshTunnelVpnError',
  'vpn-disconnected': 'home.meshTunnelVpnDisconnected',
};

/** TsExitWarning 的文案与动作（照抄桌面同名组件的分支，一档不多一档不少）。 */
const TS_EXIT_KEY: Record<string, string> = {
  'needs-auth': 'home.tsExitNeedsAuthWarn',
  'no-exit-device': 'home.tsExitNoDeviceWarn',
  'exit-device-not-advertised': 'home.tsExitNotAdvertisedWarn',
  'exit-device-offline': 'home.tsExitDeviceOfflineWarn',
};

const NODE_CARD_MIN_EM = 15;

export function NodesScreenView(props: NodesScreenViewProps): ReactElement {
  const { t, preferredView } = props;
  const search = useMobileToolbarSearch(props.search, props.onSearch);
  const sectionRef = useRef<HTMLElement>(null);
  const topRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [locating, setLocating] = useState(false);
  useLayoutEffect(() => {
    if (!locating) return;
    const target = listRef.current?.querySelector<HTMLButtonElement>('.mn-row.cur .mn-row-main');
    target?.scrollIntoView({ block: 'center', behavior: 'instant' });
    target?.focus({ preventScroll: true });
    setLocating(false);
  }, [locating, props.rows]);
  const [cardColumns, setCardColumns] = useState(1);
  const cardColumnsRef = useRef(1);
  const cardsFit = cardColumns > 1;
  const view = cardsFit ? preferredView : 'cards';
  const scrollAnchor = useRef<{ row: Element; scroller: HTMLElement; offset: number } | null>(null);

  const rememberScrollAnchor = useCallback(() => {
    const list = listRef.current;
    const top = topRef.current;
    const scroller = list?.closest<HTMLElement>('.m-scroll');
    if (!list || !top || !scroller?.scrollTop) return;
    const topEdge = top.getBoundingClientRect().bottom;
    if (list.getBoundingClientRect().top >= topEdge) return;
    const bottomEdge = scroller.getBoundingClientRect().bottom;
    let anchor: typeof scrollAnchor.current = null;
    for (const row of list.children) {
      if (!row.classList.contains('mn-row')) continue;
      const bounds = row.getBoundingClientRect();
      if (bounds.bottom <= topEdge) continue;
      if (bounds.top >= bottomEdge) break;
      if (!anchor || bounds.top >= topEdge) anchor = { row, scroller, offset: bounds.top - topEdge };
      if (bounds.top >= topEdge) break;
    }
    scrollAnchor.current = anchor;
  }, []);

  useLayoutEffect(() => {
    const section = sectionRef.current;
    if (!section) return;
    const measure = (width: number) => {
      const style = getComputedStyle(section);
      const gap = parseFloat(style.getPropertyValue('--sp-3'));
      const cardMin = NODE_CARD_MIN_EM * parseFloat(style.fontSize);
      const columns = width >= 3 * cardMin + 2 * gap ? 3 : width >= 2 * cardMin + gap ? 2 : 1;
      if (columns === cardColumnsRef.current) return;
      rememberScrollAnchor();
      cardColumnsRef.current = columns;
      setCardColumns(columns);
    };
    measure(section.getBoundingClientRect().width);
    const observer = new ResizeObserver(([entry]) => measure(entry.contentRect.width));
    observer.observe(section);
    return () => observer.disconnect();
  }, [rememberScrollAnchor]);

  useLayoutEffect(() => {
    const anchor = scrollAnchor.current;
    scrollAnchor.current = null;
    const top = topRef.current;
    if (!anchor?.row.isConnected || !top) return;
    // Keep the existing row below the sticky header as the grid changes height.
    const delta = anchor.row.getBoundingClientRect().top - top.getBoundingClientRect().bottom - anchor.offset;
    anchor.scroller.scrollBy({ top: delta, behavior: 'instant' });
  }, [view, cardColumns]);

  const changeView = (next: NodeViewMode): void => {
    if (next === view) return;
    rememberScrollAnchor();
    props.onChangeView(next);
  };

  const [sheet, setSheet] = useState<
    | { kind: 'add' }
    | { kind: 'row'; row: NodeRowVM }
    | { kind: 'sub' }
    | null
  >(null);
  const closeSheet = (): void => setSheet(null);
  const actionDock = useContext(FloatingActionDock);

  // §4.10: keep the existing action visible and show the block reason only on activation.
  const coreBlocked = speedTestBlockedReason(t, props.coreRunning);
  /* 两个射程分开：「全部测速」问的是全量，「测可见 / 批量」问的是当前可见集。
     混用会在「当前分组恰好没有可测节点」时把「全部测速」也锁死。 */
  const speedTestBlocked =
    coreBlocked ?? (props.testableTotal === 0 ? t('nodes.noTestableNodes') : undefined);
  const visibleTestBlocked =
    coreBlocked ??
    (props.rows.some((r) => r.speedTestable) ? undefined : t('nodes.noTestableNodes'));

  const selectedCount = props.selectedIds.size;
  const selectedTestBlocked = coreBlocked ??
    (props.rows.some((row) => props.selectedIds.has(row.server.id) && row.speedTestable)
      ? undefined : t('nodes.noTestableNodes'));
  const deletableCount = selectedDeletableIds(props.rows.filter(row=>row.deletable).map(row=>row.server),props.selectedIds).length;

  const scopedTestBlocked = props.batchMode ? selectedTestBlocked
    : coreBlocked ?? (props.testableGroup === 0 ? t('nodes.noTestableNodes') : undefined);
  const allSpeedAction = (
    <MobileActionReasonButton className="mn-act mn-test-all" label={t('nodes.testAll')}
      reason={speedTestBlocked} disabled={props.testing} onClick={props.onTestAll}>
      <NodeSpeedIcon /><span>{t('common.all')}</span>
    </MobileActionReasonButton>
  );
  const addAction = (floating: boolean) => (
    <button type="button" className={floating ? 'mn-act' : 'mn-act primary'}
      aria-label={t('nodes.add')} aria-haspopup="dialog"
      aria-expanded={sheet?.kind === 'add'} onClick={() => setSheet({ kind: 'add' })}>
      <AddIcon />{floating && <span>{t('nodes.add')}</span>}
    </button>
  );
  const headerActions = <div className="mn-head-acts">{allSpeedAction}{addAction(false)}</div>;
  const dockPrimaryActions = (
    <div className="mn-dock-primary">
      {addAction(true)}
      <div className="mn-dock-speed" role="group" aria-label={t('nodes.speedScope.label')}>
        <MobileActionReasonButton className="mn-act" label={t(props.batchMode ? 'nodes.speedScope.selectionAction' : 'nodes.speedScope.groupAction')}
          reason={scopedTestBlocked} disabled={props.testing}
          onClick={props.batchMode ? props.onBatchSpeedTest : props.onTestGroup}>
          <NodeSpeedIcon /><span>{t(props.batchMode ? 'nodes.speedScope.selection' : 'nodes.speedScope.group')}</span>
        </MobileActionReasonButton>
        {allSpeedAction}
      </div>
    </div>
  );
  const toolbarActions = (floating: boolean) => (
    <div className="mn-toolbar m-toolbar-search-row">
    <div className="mn-toolbar-actions" data-search-open={search.open || undefined}>
      <MobileToolbarSearchToggle search={search} label={t('common.search')} />
      <MobileToolbarSearchField search={search} label={t('common.search')} />
      {cardsFit && (
        <ViewSwitch view={view} onChange={changeView} label={t('nodes.view.aria')}
          cardsLabel={t('nodes.view.cards')} listLabel={t('nodes.view.list')} />
      )}
      <MobileSelect className="mn-select mn-toolbar-select"
        leadingIcon={<NodeToolIcon kind="filter" />} value={props.protoFilter}
        data-adjusted={props.protoFilter !== '' || undefined}
        aria-label={t('nodes.mobileProtocolFilter')} onChange={(e) => props.onProtoFilter(e.target.value)}>
        <option value="">{t('nodes.filter.allProto')}</option>
        {props.protoOptions.map((p) => <option key={p} value={p}>{p}</option>)}
      </MobileSelect>
      <MobileSelect className="mn-select mn-toolbar-select"
        leadingIcon={<NodeToolIcon kind="sort" />} value={props.sortKey}
        data-adjusted={props.sortKey !== 'default' || undefined}
        aria-label={t('nodes.sortBy')}
        onChange={(e) => props.onSortKey(e.target.value as NodesScreenViewProps['sortKey'])}>
        <option value="default">{t('common.default')}</option>
        <option value="name">{t('nodes.mobileSortName')}</option>
        <option value="lat">{t('nodes.mobileSortLatency')}</option>
        <option value="proto">{t('nodes.mobileSortProtocol')}</option>
      </MobileSelect>
      {!floating && <MobileActionReasonButton className="mn-tool-icon" label={t('nodes.testVisible')}
        reason={visibleTestBlocked} aria-description={t('nodes.testVisibleHint')}
        onClick={props.onTestVisible} disabled={props.testing}><NodeSpeedIcon /></MobileActionReasonButton>}
      <div className={floating ? 'mn-dock-node-mode' : 'mn-toolbar-mode'}>
        {floating && <button type="button" className="mn-act" aria-label={t('nodes.locateCurrentHint')}
          disabled={!props.locateCurrent} onClick={() => {
            search.close();
            props.locateCurrent?.();
            setLocating(true);
          }}>
          <NodeLocateIcon /><span>{t('nodes.locate')}</span>
        </button>}
        <button type="button" className={floating ? 'mn-act' : 'mn-tool-icon'} aria-label={t('nodes.batch')}
          aria-pressed={props.batchMode} onClick={props.onToggleBatchMode}>
          <NodeToolIcon kind="batch" />{floating && <span>{t('nodes.batch')}</span>}
        </button>
      </div>
    </div>
        </div>
  );

  return (
    <section ref={sectionRef} className="mn" aria-label={t('mobileNav.nodes')} data-exit-scope="mobile-nodes">
      {/* ── ①② 页头 + 分组段：一块 sticky ─────────────────────────────────── */}
      <div ref={topRef} className="mn-top">
        <h1 className="mn-title m-sr-only">{t('mobileNav.nodes')}</h1>
        {!actionDock && <header className="mn-head mn-inline-actions">{headerActions}</header>}
        <GroupSegments groups={props.groups} activeTab={props.activeTab} onSelectTab={props.onSelectTab} t={t} />
        {actionDock ? <FloatingActions onCollapse={search.close}>
          <div className="mn-page-actions">
            {toolbarActions(true)}
            {dockPrimaryActions}
          </div>
        </FloatingActions> : <IosPageActions page="nodes" fallback={toolbarActions(false)} onCollapse={search.close}>
          <div className="mn-page-actions">{toolbarActions(true)}{dockPrimaryActions}</div>
        </IosPageActions>}
      </div>


      {/* ── ③ 订阅摘要 ────────────────────────────────────────────────────── */}
      {props.sub !== undefined && (
        <div className="mn-sub" role="group" aria-label={props.sub.name}>
          <div className="mn-sub-head">
            <div className="mn-sub-status">
              <span className={`mn-pill${props.sub.updatingLabel !== undefined || props.refreshBusy ? ' warn' : props.sub.autoActive ? ' ok' : ''}`}>
                {props.sub.updatingLabel ?? (props.refreshBusy ? t('nodes.subUpdating') : props.sub.autoLabel)}
              </span>
              {props.sub.autoHint !== undefined && <MobileInfo title={props.sub.autoLabel} details={<p>{props.sub.autoHint}</p>} />}
              {props.sub.lastUpdated !== undefined && <span className="mn-sub-last">{props.sub.lastUpdated}</span>}
            </div>
            <div className="mn-sub-actions">
              <button
                type="button"
                className="mn-act"
                /* 后端没有单飞闸，连点会真的并发拉两次同一订阅（两次对账互相覆盖）。 */
                disabled={props.sub.updatingLabel !== undefined || props.refreshBusy}
                onClick={props.onRefreshSub}
              >
                {t('nodes.subRefresh')}
              </button>
              <button type="button" className="mn-act" onClick={() => setSheet({ kind: 'sub' })}>
                {t('nodes.subMenu')}
              </button>
            </div>
          </div>
          {props.sub.failureDetail !== undefined && (
            <p className="mn-note err">
              {t('nodes.subUpdateFailed')}
              {t('common.colon')}
              {props.sub.failureDetail}
            </p>
          )}
          {/*
            IA §2.1「Data positions with no registered source」的三处（用量 / 到期 / 上次更新）——
            2026-09-06（W-06）来源已登记进 `mobile-kit/data-contract.json#sources.subscription-summary`
            ⇒ 从「标 pending」变成真的画。判据与桌面 `SubInfoBar.tsx:191-194` 同一批，值由接线层算好。

            🔴 **每一处都是「有才画」**：`undefined` 表示订阅面板没下发那个字段，此时**整格不出现**，
            不画 `0 B / 0 B` 也不画「—」——「面板没给」与「用了 0」是两件事，后者是可以据以决策的
            事实，前者不是。
          */}
          {props.sub.usage !== undefined && (
            <div className={`mn-sub-usage${props.sub.usage.warn ? ' warn' : ''}`}>
              <span className="mn-sub-usage-tx">{props.sub.usage.text}</span>
              <span className="mn-sub-bar" role="presentation">
                <i style={{ width: `${props.sub.usage.pct}%` }} />
              </span>
            </div>
          )}
          {props.sub.expiry !== undefined && <p className="mn-note">{props.sub.expiry}</p>}
        </div>
      )}

      {/* ── ⑤ 安全注脚：紧贴下面那批能写 exit_node 的控件 ───────────────────── */}
      {props.tsExitWarning !== 'none' && (
        <div className="mn-notice warn" role="status" data-ts-exit-warning={props.tsExitWarning}>
          <span className="mn-notice-icon">
            <WarningGlyph />
          </span>
          <p className="mn-notice-text">
            <MobileInfo title={t('mobileHelp.tsExitTitle')} tone="warn"
              summary={<>{t(TS_EXIT_SUMMARY_KEY[props.tsExitWarning])}
                <button type="button" className="mn-notice-act" onClick={props.onTsExitAction}>
                  {props.tsExitWarning === 'needs-auth' ? t('home.tsExitGoAuth') : t('home.tsExitPickDevice')}
                </button>
              </>}
              details={<p>{t(TS_EXIT_KEY[props.tsExitWarning] ?? 'home.tsExitNoDeviceWarn')}</p>} />
          </p>
        </div>
      )}
      {/* 组网隧道健康（IA 裁定 #3 后半）：状态展示，不是 safety 类，故落组网分组、不跟控件。
          `'unprobeable'` 与 `'none'` 都不渲染 —— 前者是核跑着就恒亮的静态事实，常驻横幅是纯噪声。 */}
      {MESH_HEALTH_KEY[props.meshTunnelHealth] !== undefined && (
        <div className="mn-notice" role="status" data-mesh-tunnel-health={props.meshTunnelHealth}>
          <span className="mn-notice-icon">
            <InfoGlyph />
          </span>
          <p className="mn-notice-text">{t(MESH_HEALTH_KEY[props.meshTunnelHealth])}</p>
        </div>
      )}
      {/* 写失败与持续状态留在屏内；真实完成由移动端 Toast 宿主短暂回执。
          行内错误保留动作上下文，避免用户只看到状态回滚。 */}
      {props.notice !== undefined && (
        <div className={`mn-notice ${props.notice.tone}`} role="status">
          <p className="mn-notice-text">{props.notice.text}</p>
        </div>
      )}

      <MobileSpeedTestProgress />

      {/* ── ⑥ 列表 ─────────────────────────────────────────────────────────── */}
      {props.rows.length === 0 && props.autoSelectStatus && <div className="mn-list">{props.autoSelectStatus}</div>}
      {props.rows.length === 0 ? (
        <div className="mn-empty">
          <p>{t(EMPTY_KEY[props.emptyKind])}</p>
        </div>
      ) : (
        <div ref={listRef} className={view === 'cards' ? 'mn-list mn-card-grid' : 'mn-list'}
          data-node-card-columns={view === 'cards' ? cardColumns : undefined} role="list">
          {props.autoSelectStatus && <div className="mn-list-status" role="listitem">{props.autoSelectStatus}</div>}
          {props.rows.map((row) => (
            <NodeRow
              key={row.server.id}
              row={row}
              t={t}
              batchMode={props.batchMode}
              selected={props.selectedIds.has(row.server.id)}
              onUseAsExit={props.onUseAsExit}
              onToggleSelect={props.onToggleSelect}
              onOpenActions={(r) => {
                props.onRowActionsOpen(r);
                setSheet({ kind: 'row', row: r });
              }}
            />
          ))}
        </div>
      )}

      {/* ── ⑦ 批量条：sticky bottom ⇒ 停在滚动区底沿，也就是底部导航正上方。
             不用 `position: fixed` + 「导航高 + 安全区」的魔法数：那个数会随外壳变，且待应用条
             一进槽位就会与它重叠。sticky 让排版自己说出这个位置。 ────────────── */}
      {props.batchMode && (
        <div className="mn-batch" role="group" aria-label={t('nodes.batch')}>
          <span className="mn-batch-count">
            {t('nodes.selectedPrefix')}
            {selectedCount}
            {t('nodes.selectedSuffix')}
          </span>
          <button type="button" className="mn-act" onClick={props.onSelectAll}>
            {t('nodes.selectAll')}
          </button>
          <MobileActionReasonButton
            className="mn-act"
            label={t('nodes.testGroup')}
            reason={selectedTestBlocked}
            disabled={selectedCount === 0 || props.testing}
            onClick={props.onBatchSpeedTest}
          >
            {t('nodes.testGroup')}
          </MobileActionReasonButton>
          <button
            type="button"
            className="mn-act"
            disabled={selectedCount === 0 || props.copyBusy}
            aria-busy={props.copyBusy}
            onClick={props.onBatchCopyLinks}
          >
            {t('nodes.batchCopyLinks')}
          </button>
          {/* 删除（2026-09-06 / W-03 接上）。二次确认**不在这颗按钮上翻红**：触屏没有 hover，
              翻红那一下在拇指底下被自己的手指挡住，而「再点一次」的第二击极易被读成误触重复 ⇒
              点它叠一层确认面板（`forms/ConfirmPanel.tsx`），理由见 `node-deletion.ts` 头注。 */}
          <button
            type="button"
            className="mn-act danger"
            disabled={deletableCount === 0}
            onClick={props.onBatchDelete}
          >
            {t('common.delete')}
          </button>
          {/* 桌面 `.batch-bar` 六颗，这里画五颗；缺的那颗（「移动到分组」§4.14 —— 归因是数据模型，
              桌面同一颗也永久灰着）**登记**在 `absence-register.ts#BATCH_ACTIONS`，理由写在那里。
              桌面留着灰按钮是为了让功能看起来不缺；移动端停靠条一共放得下四五个目标，
              一颗永远死的会挤掉一颗活的。
              门拿桌面按钮数 ↔ 登记表条目数 ↔ 这里真渲染出的按钮数三方对差（`nodes-screen.test.tsx` ⑤），
              下次桌面加一颗、或这里少画一颗，都不会再像「删除」那样悄无声息地没了。 */}
          <button type="button" className="mn-act" onClick={props.onToggleBatchMode}>
            {t('nodes.batchExit')}
          </button>
        </div>
      )}

      {/* ── sheets ─────────────────────────────────────────────────────────── */}
      {sheet?.kind === 'add' && (
        <Sheet title={t('nodes.add')} closeLabel={t('common.close')} onClose={closeSheet} nativeClose>
          {props.addItems.map((item) => (
            <SheetRow key={item.id} item={item} onDone={closeSheet} />
          ))}
        </Sheet>
      )}
      {sheet?.kind === 'row' && (
        <Sheet title={sheet.row.server.name} closeLabel={t('common.close')} onClose={closeSheet} nativeClose>
          {props.rowItems(sheet.row).map((item) => (
            <SheetRow key={item.id} item={item} onDone={closeSheet}
              stayOpen={item.id === 'copy-link'} busy={item.id === 'copy-link' && props.copyBusy} />
          ))}
        </Sheet>
      )}
      {sheet?.kind === 'sub' && (
        <Sheet
          title={t('nodes.subMenuHeader')}
          closeLabel={t('common.close')}
          onClose={closeSheet}
          nativeClose
        >
          {props.subItems.map((item) => (
            <SheetRow key={item.id} item={item} onDone={closeSheet}
              stayOpen={item.id === 'copy-url'} busy={item.id === 'copy-url' && props.copyBusy} />
          ))}
        </Sheet>
      )}
    </section>
  );
}

export default NodesScreenView;
