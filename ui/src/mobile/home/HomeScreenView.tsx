import { PlusIcon } from '@/components/Icons';
import { FloatingActions, FloatingActionDock } from '@/shared/FloatingActions';
import { MobilePowerGlyph } from '../mobile-power';
import { MeasurementLabel, mobileLatencyLevel } from '../MeasurementLabel';
import { MobileSpeedTestProgress } from '../MobileSpeedTestProgress';
import { HomeNodePickerList } from './HomeNodePickerList';
import { UNLOCK_SERVICES } from './unlock-services';
import { RuleHitButton } from './RuleHitButton';
/** Pure mobile home presentation. State, network operations and write semantics stay in MobileHomeScreen. */
import { Fragment, useContext, useLayoutEffect, useEffect, useId, useMemo, useRef, useState, type CSSProperties, type ReactElement, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { useDismissableLayer } from '../back-stack';
import { layoutHomeBook } from '../ios-layout';
import { MobileInfo } from '../MobileInfo';
import { MobileActionReasonButton } from '../MobileActionReasonButton';
import { MobileToolbarSearchField, MobileToolbarSearchToggle, useMobileToolbarSearch } from '../MobileToolbarSearch';
import { SheetHeading } from '../SheetHeading';
import { reserveSheetFocusReturn } from '../sheet-trigger';
import { useSheetFocus } from '../use-sheet-focus';
import { TS_EXIT_SUMMARY_KEY } from '../ts-exit-help';
import { ruleSubjectForValue, ruleTypeNameKey } from '@/domain/rules';
import type {
  AppendTargetVM,
  HomeScreenViewProps,
  WriteControlId,
} from './view-model';
import { HOME_CARD_ORDER } from './view-model';
import { HOME_LANE_CARDS, balanceHomeLanes, type HomeLaneCard, type HomeLaneHeights, type HomeLanePlan } from './home-lanes';
import { fmtBytes, fmtRate } from '@/components/screens/shared/format';
import { useNodeSortStore } from '@/store/use-node-sort-store';
import { timedTrafficPath, scaleMax, trafficObservationLabel, TRAFFIC_INTERVAL_MS, TRAFFIC_MAX_SAMPLE_INTERVAL_MS, TRAFFIC_WINDOW } from './traffic-buffer';

/* ═══════════ 小原语（全部 code-rendered；本屏不引任何位图）═══════════ */

const AI_UNLOCK_IDS = new Set(UNLOCK_SERVICES.filter(({ group }) => group === 'ai').map(({ id }) => id));

function WarningGlyph(): ReactElement {
  return (
    <svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true">
      <path
        d="M12 3.6 22 20.4H2L12 3.6Zm0 5.4v5m0 2.6v.1"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.7"
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/* 连接与切换节点按钮沿用同一套描边。 */
function ActionGlyph(): ReactElement {
  return (
    <svg
      className="h-acticon"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      aria-hidden="true"
    >
      <rect x="3" y="4" width="18" height="7" rx="1.5" />
      <rect x="3" y="13" width="18" height="7" rx="1.5" />
      <path d="M7 7.5h.01M7 16.5h.01" />
    </svg>
  );
}


/**
 * 忙态：**顶替字形**，标签原样保留（`quick-actions.md`「States」）。
 * 画成一个 div 而不是 svg —— 转的是边框，`prefers-reduced-motion` 下降级成一个静止的缺口环
 * （见 home.css `.h-actspin`），而不是整个消失。
 */
function ActionBusy(): ReactElement {
  return <span className="h-actspin" aria-hidden="true" />;
}

/** 行内写失败。**贴着那颗控件**，与它同处一张卡（门对拍这件事）。 */
function WriteError({
  id,
  errors,
}: {
  id: WriteControlId;
  errors: HomeScreenViewProps['writeErrors'];
}): ReactElement | null {
  const text = errors[id];
  if (text === undefined) return null;
  return (
    <p className="h-werr" role="status" data-write-error={id}>
      {text}
    </p>
  );
}

/** 卡壳。`data-home-card` 是内容序判据的取材点，八张卡各一次，不多不少。 */
/**
 * 弹层背幕。
 *
 * 不是装饰：弹层是 `position: fixed` 的浮层，没有背幕时「点空白处关掉」这个动作会**穿透**到
 * 底下那张卡的控件上 —— 首页底下恰好排着连接开关，误触的代价是真起核/真断开。
 * 背幕同时兑现「点外面关掉」这个移动端默认预期。
 */
/* **导出**是为了让返回键那道门能把这一层单独渲染开：本屏三处弹层的开合是容器的 props，
   在门里凑齐整份 `HomeScreenViewProps` 只为验一条登记，代价远大于多一个导出。 */
export function Scrim({ onClose, label, renderPanel, active = true }: {
  onClose: () => void;
  label: string;
  renderPanel?: (pageLayer: string) => ReactElement;
  active?: boolean;
}): ReactElement {
  // Ranking keeps its scroll position while the host's rule panel owns Back.
  const pageLayer = useDismissableLayer(active, onClose);
  return <>
    {active && <button type="button" className="h-scrim" aria-label={renderPanel ? undefined : label}
      aria-hidden={renderPanel ? true : undefined} tabIndex={renderPanel ? -1 : undefined} onClick={onClose} />}
    {renderPanel?.(pageLayer)}
  </>;
}

function HomePickerSheet({ title, closeLabel, onClose, children }: {
  title: string; closeLabel: string; onClose: () => void; children: ReactNode;
}): ReactElement {
  const panel = useRef<HTMLDivElement>(null);
  useSheetFocus(panel, true, onClose, { initialFocus: '.h-pickrow.cur:not(:disabled)' });
  return <Scrim onClose={onClose} label={closeLabel} renderPanel={pageLayer =>
    <div ref={panel} className="h-sheet h-picker-sheet" role="dialog" aria-modal="true" aria-label={title} tabIndex={-1}>
      <SheetHeading title={title} onClose={onClose} closeLabel={closeLabel}
        className="h-sheethead" titleClassName="h-sheettitle" pageLayer={pageLayer} />
      {children}
    </div>} />;
}

function BreakdownSheet({ kind, title, t, onClose, pageLayer, children }: {
  kind: 'rulehits' | 'outbounds';
  title: string;
  t: HomeScreenViewProps['t'];
  onClose: () => void;
  pageLayer?: string;
  children: ReactNode;
}): ReactElement {
  const panel = useRef<HTMLDivElement>(null);
  const readOnly = kind === 'outbounds';
  useSheetFocus(panel, true, onClose, { initialFocus: readOnly ? '.h-outbounds-body' : undefined });
  return <div ref={panel} className={'h-sheet h-breakdown-sheet h-' + kind + '-sheet'}
    role="dialog" aria-modal="true" aria-label={title} tabIndex={-1}>
    <SheetHeading title={title} onClose={onClose} closeLabel={t('common.close')}
      className="h-sheethead" titleClassName="h-sheettitle" pageLayer={pageLayer} />
    <div className={'h-breakdown-body h-' + kind + '-body'} role={readOnly ? 'region' : undefined}
      aria-label={readOnly ? title : undefined} tabIndex={readOnly ? 0 : undefined}>
      {children}
    </div>
  </div>;
}

function UnlockDetailSheet({ title, closeLabel, onClose, children }: {
  title: string; closeLabel: string; onClose: () => void; children: ReactNode;
}): ReactElement {
  const panel = useRef<HTMLDivElement>(null);
  useSheetFocus(panel, true, onClose, { initialFocus: '.h-detailrow' });
  return <Scrim label={closeLabel} onClose={onClose} renderPanel={pageLayer =>
    <div ref={panel} className="h-sheet" role="dialog" aria-modal="true" aria-label={title} tabIndex={-1}>
      <SheetHeading title={title} onClose={onClose} closeLabel={closeLabel}
        className="h-sheethead" titleClassName="h-sheettitle" pageLayer={pageLayer} />
      {children}
    </div>} />;
}

type RuleHitsProps = Pick<HomeScreenViewProps, 'ruleHits' | 'windowConnections' | 't' | 'onOpenRuleHit'>;

export function RuleHitsSheet({ ruleHits, windowConnections, t, onClose, onOpenRuleHit, pageLayer }: RuleHitsProps
  & { readonly onClose: () => void; readonly pageLayer?: string }): ReactElement {
  return <BreakdownSheet kind="rulehits" title={t('mobileHome.ruleHits')} t={t} onClose={onClose} pageLayer={pageLayer}>
    {ruleHits.length === 0 ? <p className="h-empty" role="status">{t('connections.noActive')}</p>
      : <div className="h-rulehits-grid">{ruleHits.map(hit => <RuleHitButton key={hit.key} hit={hit}
        connections={windowConnections} t={t} onOpen={onOpenRuleHit} />)}</div>}
  </BreakdownSheet>;
}

function Card({
  id,
  title,
  meta,
  titleAccessory,
  headerSearch,
  children,
  scope,
}: {
  id: (typeof HOME_CARD_ORDER)[number];
  title?: string;
  /* `ReactNode` 而不是 `string`：`unlock-detection.md:21` 要求「上次检测」时间戳与标题**同一行**，
     而它在本屏是一颗可点的重测按钮，不是一段文字。 */
  meta?: ReactNode;
  titleAccessory?: ReactElement;
  headerSearch?: ReactElement;
  children: ReactNode;
  scope?: string;
}): ReactElement {
  return (
    <section className="h-card" data-home-card={id} data-exit-scope={scope}>
      {title !== undefined && (
        <div className={headerSearch ? 'h-cardhead m-toolbar-search-row' : 'h-cardhead'}>
          {titleAccessory
            ? <div className="h-cardtitle-group"><h2 className="h-cardtitle">{title}</h2>{titleAccessory}</div>
            : <h2 className="h-cardtitle">{title}</h2>}
          {meta !== undefined && meta !== null && <span className="h-cardmeta">{meta}</span>}
          {headerSearch}
        </div>
      )}
      {children}
    </section>
  );
}

/**
 * 「给这个主机加一条规则」面板。
 *
 * # 它替代的是桌面的什么
 *
 * 桌面把这条入口挂在首页那张 Sankey 拓扑图的图元命中区上：右键出一张 `.ctx-menu`，里面四颗 ——
 * `RuleSubjectMenuItems` 的「新建规则」/「加入已有规则」，加上 `ConnectionTopology` 自己的
 * 「代理」/「直连」两颗快速规则。移动端首页**没有那张图**（三列 Sankey 在 360px 上不可读，
 * 且首页八张卡是 IA 定死的），但图上承载的这条能力挂在了承载同一批数据的主机 Top 行上。
 * 换的是呈现形态，不是能力 —— 四颗动作一颗不少。
 *
 * # 为什么是「换视图」而不是「再叠一层弹层」
 *
 * 合并在当前弹层内切视图；新建先关闭命令层，再使用共用规则表单，
 * 以免重复维护位置选择与保存流程。
 *
 * # 判据一条都不在这里
 *
 * 对象推导（`ruleSubjectForValue`）、覆盖分析（`analyzeRuleCoverage`）、追加目标的展开 / 排序 /
 * 过滤 / 变换（`ruleAppendTargets` / `sortAppendTargets` / `matchAppendTargets` /
 * `appendSubjectToRule`）全部是桌面已有的纯函数，接线层调、本组件只画。两端各写一份同义实现
 * 会各自漂移，且漂了不会红。
 */
function RuleSubjectPanel(props: HomeScreenViewProps & { fromRanking: boolean }): ReactElement | null {
  const { t, ruleSubject: vm } = props;
  const panel = useRef<HTMLDivElement>(null);
  useSheetFocus(panel, vm !== null, props.onCloseRuleSubject);
  if (vm === null) return null;
  const value = vm.subject.value;
  /* 二级视图的头键是「返回上一层」而不是「关掉」。文案借规则屏那条通用词
     （`mobileRules.back` = 「返回」）—— 本仓已有两份同义的 `*.back`，不再造第三份。 */
  const secondary = props.ruleSubjectView !== 'menu';
  const action = secondary || props.fromRanking ? 'back' : 'close';
  const actionLabel = t(action === 'back' ? 'mobileRules.back' : 'common.close');

  return (
    <Scrim onClose={props.onCloseRuleSubject} label={t('common.close')} renderPanel={pageLayer =>
      <div ref={panel} className="h-sheet" role="dialog" aria-modal="true" aria-label={value} tabIndex={-1}>
        <div className="h-sheethead">
          <span className="h-sheettitle">
            {props.ruleSubjectView === 'pick' ? t('rules.pickTitle') : value}
          </span>
          <button
            type="button"
            className="h-sheetclose"
            data-mobile-close={action === 'close' ? '' : undefined}
            aria-label={actionLabel}
            data-ios-page-layer={pageLayer}
            data-ios-page-action={action}
            data-ios-page-id={props.ruleSubjectView}
            onClick={
              secondary ? () => props.onRuleSubjectView('menu') : props.onCloseRuleSubject
            }
          >
            {actionLabel}
          </button>
        </div>

        {/* 已被一条**启用中**的规则覆盖：如实说出来，但**不禁用任何一颗动作** ——
            这份判断是客户端启发式，权威匹配在内核（`rule-append.ts` 逐字写着这一条）。 */}
        {vm.coveringName !== null && props.ruleSubjectView !== 'pick' && (
          <p className="h-sheetnote">
            {t('rules.subjectAlreadyInRule', { value })}
            <span className="h-pill">{vm.coveringName}</span>
          </p>
        )}

        {props.ruleSubjectView === 'menu' && (
          <ul className="h-optlist">
            {/* 快速两颗：零输入直接落一条只含该对象的规则，备注由接线层按同一张
                `RULE_ACTION_KEY` 拼（与桌面 `home.ruleRemarks` 逐字同形）。 */}
            <li>
              <button
                type="button"
                className="h-opt"
                data-write-control="rule-add"
                onClick={() => props.onQuickRule('proxy')}
              >
                {t('home.ruleProxy')}
              </button>
            </li>
            <li>
              <button
                type="button"
                className="h-opt"
                data-write-control="rule-add"
                onClick={() => props.onQuickRule('direct')}
              >
                {t('home.ruleDirect')}
              </button>
            </li>
            <li>
              <button
                type="button"
                className="h-opt"
                onClick={props.onOpenNewRule}
              >
                {t('rules.addNew')}
              </button>
            </li>
            <li>
              <button
                type="button"
                className="h-opt"
                onClick={() => props.onRuleSubjectView('pick')}
              >
                {t('rules.addExisting')}
              </button>
            </li>
          </ul>
        )}

        {props.ruleSubjectView === 'pick' && (
          <>
            <div className="h-searchrow">
              <input
                className="h-search"
                type="search"
                value={props.appendQuery}
                placeholder={t('rules.pickSearchPh')}
                aria-label={t('rules.pickSearchPh')}
                onChange={(e) => props.onAppendQuery(e.currentTarget.value)}
              />
            </div>
            {props.appendTargets.length === 0 ? (
              <p className="h-empty">
                {props.appendQuery === '' ? t('rules.pickEmpty') : t('rules.pickNoMatch')}
              </p>
            ) : (
              <ul className="h-optlist">
                {props.appendTargets.map((row) => (
                  <AppendRow
                    key={row.stableId ?? `${row.target.ruleId}#${row.target.condIndex}`}
                    row={row}
                    busy={props.appendBusy === true}
                    t={t}
                    onPick={props.onAppendToRule}
                  />
                ))}
              </ul>
            )}
            <WriteError id="rule-add" errors={props.writeErrors} />
            {props.appendReceipt && <span className="m-sr-only" role="status">{props.appendReceipt}</span>}
          </>
        )}
      </div>} />
  );
}

/** An existing rule is quiet/read-only until its explicit Add control is activated. */
function AppendRow({
  row, busy, t, onPick,
}: {
  row: AppendTargetVM;
  busy: boolean;
  t: HomeScreenViewProps['t'];
  onPick: HomeScreenViewProps['onAppendToRule'];
}): ReactElement {
  const { target, containsStatus } = row;
  const id = useId();
  const identity = target.remarks || t(ruleTypeNameKey(target.ruleType));
  const why = target.block === 'andMode' ? t('rules.pickWhyAnd')
    : target.block === 'valueUnfit' ? t('mobileConnections.rules.cannotAppend')
    : null;
  return (
    <li className="h-opt h-append-row" data-rule-result={containsStatus} tabIndex={-1}>
      <div className="h-append-name">
        <span className="h-optname">
          <span id={id + '-name'}>{identity}</span>
          {!target.enabled && <span className="h-pill">{t('rules.pickDisabledTag')}</span>}
          {row.shadowed && <span className="h-pill warn">{t('rules.pickShadowTag')}</span>}
        </span>
        {why && <span className="h-optwhy">{why}</span>}
      </div>
      {containsStatus && <span className={containsStatus === 'staged' ? 'h-pill warn' : 'h-pill h-append-added'}>
        {t(containsStatus === 'staged' ? 'home.stagedOnlyBadge' : 'rules.appendedBadge')}
      </span>}
      {target.block === null && !containsStatus && <button type="button" className="h-append-action" disabled={busy}
        data-write-control="rule-add" aria-labelledby={`${id}-action ${id}-name`} onClick={(event) => {
          event.currentTarget.closest<HTMLElement>('.h-append-row')?.focus({ preventScroll: true });
          onPick(target);
        }}><PlusIcon aria-hidden="true" /><span id={id + '-action'}>{t('common.add')}</span></button>}
    </li>
  );
}

/* ═══════════ 文案表（键 → 值都是既有 locale 键，不新造同义键）═══════════ */

/** Default remark for the two one-tap presets. */
export const RULE_ACTION_KEY = {
  proxy: 'home.ruleProxy',
  direct: 'home.ruleDirect',
} as const;

export const ROUTING_KEY = {
  smart: 'home.routingSmart',
  global: 'home.routingGlobal',
  direct: 'home.routingDirect',
} as const;

const CORE_KEY = {
  checking: 'common.loading',
  stopped: 'home.statusDisconnected',
  starting: 'home.statusStarting',
  running: 'home.statusConnected',
  stopping: 'home.statusStopping',
  error: 'home.statusProxyUnavailable',
} as const;

const SYSTEM_VPN_CORE = { starting: 'starting', ready: 'running', closing: 'stopping', unavailable: 'error' } as const;

const TS_EXIT_KEY: Record<string, string> = {
  'needs-auth': 'home.tsExitNeedsAuthWarn',
  'no-exit-device': 'home.tsExitNoDeviceWarn',
  'exit-device-offline': 'home.tsExitDeviceOfflineWarn',
  'exit-device-not-advertised': 'home.tsExitNotAdvertisedWarn',
};

/**
 * 有序类别色序（`traffic-composition.md`「Colors/tokens」）：
 * `interactive.primary` → `status.connected` → `text.tertiary` → `status.warning`，之后降亮度重复。
 * `host-traffic-top` 复用同一序列，故一个 host 与它的 outbound 不会为语义打架。
 * **同一 key 的取色必须跨刷新稳定**：这里按排名取，而排名由字节数+key 字典序决定（`aggregate.ts`），
 * 故不会在两次刷新之间跳色。
 */
const CAT_SLOTS = 4;
const catClass = (i: number): string => `c${i % CAT_SLOTS} ${i >= CAT_SLOTS ? 'dim' : ''}`.trim();

type OutboundProps = Pick<HomeScreenViewProps, 'composition' | 'windowBytes' | 't'>;

function BreakdownMeta({ title, count, toggleClass, open, onOpen, t }: {
  title: string;
  count: number;
  toggleClass: string;
  open: boolean;
  onOpen: () => void;
  t: HomeScreenViewProps['t'];
}): ReactElement {
  const label = t('mobileHome.ruleHitsViewAll', { count });
  return <span className="h-breakdown-meta">
    {count > 0 && <button type="button" className={'h-breakdown-all ' + toggleClass}
      aria-label={title + ' · ' + label} aria-haspopup="dialog" aria-expanded={open}
      onClick={event => { event.currentTarget.focus({ preventScroll: true }); onOpen(); }}>
      {label}
    </button>}
  </span>;
}

function OutboundLegend({ composition, windowBytes, percentFormat }: Omit<OutboundProps, 't'> & {
  percentFormat: Intl.NumberFormat;
}): ReactElement {
  return <ul className="h-legend">
    {composition.map(({ key, bytes }, index) => <li key={key}>
      <span className={'h-swatch ' + catClass(index)} aria-hidden="true" />
      <span className="h-legendname">{key}</span>
      <span className="h-legendval h-legendshare">
        {percentFormat.format(windowBytes > 0 ? bytes / windowBytes : 0)}
      </span>
    </li>)}
  </ul>;
}

export function OutboundDistributionCard({ composition, windowBytes, t }: OutboundProps): ReactElement {
  const { i18n } = useTranslation();
  const language = i18n.resolvedLanguage ?? i18n.language;
  const percentFormat = useMemo(
    () => new Intl.NumberFormat(language, { style: 'percent', maximumFractionDigits: 1 }),
    [language],
  );
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  const title = t('connections.topOutboundsTitle');
  let offset = 0;
  return <>
    <Card id="traffic-composition" title={title} meta={<BreakdownMeta title={title}
      count={composition.length}
      toggleClass="h-outbounds-all" open={open} onOpen={() => setOpen(true)} t={t} />}>
      {composition.length === 0 ? <p className="h-empty">{t('connections.noActive')}</p> : (
        <div className="h-outbound-overview">
          <svg className="h-outbound-ring" viewBox="0 0 56 56" aria-hidden="true">
            <circle className="h-outbound-track" cx="28" cy="28" r="22" />
            {windowBytes > 0 && composition.map(({ key, bytes }, index) => {
              if (bytes === 0) return null;
              const percent = bytes / windowBytes * 100;
              const start = offset;
              offset += percent;
              return <circle key={key} className={'h-outbound-segment ' + catClass(index)}
                cx="28" cy="28" r="22" pathLength="100" strokeDasharray={percent + ' 100'} strokeDashoffset={-start} />;
            })}
          </svg>
          <OutboundLegend composition={composition.slice(0, 3)} windowBytes={windowBytes} percentFormat={percentFormat} />
        </div>
      )}
    </Card>
    {open && <Scrim onClose={close} label={t('common.close')} renderPanel={pageLayer =>
      <BreakdownSheet kind="outbounds" title={title} t={t} onClose={close} pageLayer={pageLayer}>
        {composition.length === 0 ? <p className="h-empty" role="status">{t('connections.noActive')}</p>
          : <OutboundLegend composition={composition} windowBytes={windowBytes} percentFormat={percentFormat} />}
      </BreakdownSheet>} />}
  </>;
}

export function RuleHitsCard({ ruleHits, windowConnections, t, onOpenRuleHit }: RuleHitsProps): ReactElement {
  const [open, setOpen] = useState(false);
  const close = () => setOpen(false);
  const title = t('mobileHome.ruleHits');
  const gridRef = useRef<HTMLDivElement>(null);
  const [fitCount, setFitCount] = useState(4);
  useLayoutEffect(() => {
    const grid = gridRef.current;
    if (!grid) return;
    const measure = () => {
      const style = getComputedStyle(grid);
      const number = (v: string) => parseFloat(v) || 0;
      const gap = number(style.columnGap);
      const padding = number(style.paddingLeft) + number(style.paddingRight);
      const min = 4 * number(getComputedStyle(document.documentElement).fontSize);
      setFitCount(Math.max(1, Math.min(4, Math.floor((grid.clientWidth - padding + gap) / (min + gap)))));
    };
    measure();
    const observed = new ResizeObserver(measure);
    observed.observe(grid);
    return () => observed.disconnect();
  }, [ruleHits.length > 0]);
  return <>
    <Card id="rule-hits" title={title} meta={<BreakdownMeta title={title}
      count={ruleHits.length} toggleClass="h-rulehits-all" open={open} onOpen={() => setOpen(true)} t={t} />}>
      {ruleHits.length === 0 ? <p className="h-empty">{t('connections.noActive')}</p> : (
        <div ref={gridRef} className="h-rings">
          {ruleHits.slice(0, fitCount).map(hit => <RuleHitButton key={hit.key} hit={hit}
            connections={windowConnections} t={t} onOpen={onOpenRuleHit} />)}
        </div>
      )}
    </Card>
    {open && <Scrim onClose={close} label={t('common.close')} renderPanel={pageLayer =>
      <RuleHitsSheet ruleHits={ruleHits} windowConnections={windowConnections} t={t} onClose={close} pageLayer={pageLayer}
        onOpenRuleHit={onOpenRuleHit && (hit => { close(); onOpenRuleHit(hit); })} />} />}
  </>;
}

/* ═══════════ 屏 ═══════════ */

export function HomeScreenView(props: HomeScreenViewProps): ReactElement {
  const { t, writeErrors: err, latencyCheck, onCheckIosVpn } = props;
  const actionDock = useContext(FloatingActionDock);
  const [nativeRouting, setNativeRouting] = useState(false);
  const homeFlow = useRef<HTMLDivElement>(null);
  const [splitHome, setSplitHome] = useState(false);
  const [lanePlan, setLanePlan] = useState<HomeLanePlan>();
  const connected = props.connState === 'connected';
  useLayoutEffect(() => {
    const flow = homeFlow.current;
    if (!flow) return;
    const root = document.documentElement;
    // Native geometry can precede the first Home render. Seed it in this
    // commit instead of briefly laying an equal-width grid over the hinge.
    if (root.dataset.foldPosture === 'book') layoutHomeBook(flow, root);
    const measure = () => {
      const book = flow.dataset.homeBook;
      const width = flow.getBoundingClientRect().width;
      const font = parseFloat(getComputedStyle(document.documentElement).fontSize);
      const gap = parseFloat(getComputedStyle(flow).columnGap) || 0;
      // P140 fits two 260px cards plus the real grid gap at the default text
      // size. Keep the minimum proportional to text size for enlarged text.
      const minLaneWidth = 16.25 * font;
      const room = width >= 2 * minLaneWidth + gap;
      if (!book && room) {
        // P140 keeps both lane starts on whole CSS pixels. The second lane
        // consumes the remainder, so the content edge stays fixed on resize.
        const firstLane = `${Math.round((width - gap) / 2)}px`;
        if (flow.style.getPropertyValue('--home-first-lane') !== firstLane) {
          flow.style.setProperty('--home-first-lane', firstLane);
        }
      } else {
        flow.style.removeProperty('--home-first-lane');
      }
      setSplitHome(book ? book === 'split' : room);
    };
    measure();
    const resize = new ResizeObserver(measure);
    const layout = new MutationObserver(measure);
    resize.observe(flow);
    layout.observe(flow, { attributes: true, attributeFilter: ['data-home-book'] });
    return () => { resize.disconnect(); layout.disconnect(); };
  }, []);
  // Measure existing cards at each available width before choosing a lane.
  // Don't reparent a card while its dialog or a focused control is active.
  useLayoutEffect(() => {
    const flow = homeFlow.current;
    if (!flow || !splitHome) return;
    const lanes = [...flow.querySelectorAll<HTMLElement>(':scope > .h-home-lane')];
    if (lanes.length !== 2) return;
    const cards = HOME_LANE_CARDS.map(key => flow.querySelector<HTMLElement>(
      key === 'current' ? '.h-control-panel' : `[data-home-card="${key}"]`,
    ));
    if (cards.some(card => !card)) return;
    const concrete = cards as HTMLElement[];
    const measure = () => {
      if (flow.contains(document.activeElement) || flow.querySelector('[aria-modal="true"]:not([hidden])')) return;
      const widths = lanes.map(lane => lane.getBoundingClientRect().width);
      if (widths.some(width => width <= 0)) return;
      const gap = parseFloat(getComputedStyle(lanes[0]).rowGap) || 0;
      const heights = Object.fromEntries(concrete.map((card, index) => {
        const previous = card.style.inlineSize;
        const byLane = widths.map(width => {
          card.style.inlineSize = `${width}px`;
          return card.getBoundingClientRect().height;
        });
        card.style.inlineSize = previous;
        return [HOME_LANE_CARDS[index], byLane];
      })) as unknown as HomeLaneHeights;
      const next = balanceHomeLanes(heights, connected, gap);
      setLanePlan(existing => existing && HOME_LANE_CARDS.every(key => existing[key] === next[key]) ? existing : next);
    };
    let frame = 0;
    const queue = () => { if (!frame) frame = requestAnimationFrame(() => { frame = 0; measure(); }); };
    const observer = new ResizeObserver(queue);
    for (const target of [...lanes, ...concrete]) observer.observe(target);
    flow.addEventListener('focusout', queue);
    measure();
    return () => { cancelAnimationFrame(frame); observer.disconnect(); flow.removeEventListener('focusout', queue); };
  }, [splitHome, connected, lanePlan]);
  const [checkingIosVpn, setCheckingIosVpn] = useState(false);
  const sortByLatency = useNodeSortStore(state => state.sortByLatency);
  const toggleSortByLatency = useNodeSortStore(state => state.toggleSortByLatency);
  const showSystemVpn = props.core === 'stopped' || props.core === 'error';
  const iosSystemVpn = showSystemVpn ? props.iosSystemVpn : undefined;
  const systemVpn = showSystemVpn ? iosSystemVpn ?? props.systemVpn : undefined;
  const visibleCore = systemVpn === undefined ? props.core : SYSTEM_VPN_CORE[systemVpn];
  const coreBusy = visibleCore === 'checking' || visibleCore === 'starting' || visibleCore === 'stopping';
  const willDisconnect = props.iosSystemVpn === 'ready' || connected || props.core === 'running';
  const statusLabel = t(systemVpn === 'ready' && iosSystemVpn === undefined ? 'mobileHome.systemVpnReady' : CORE_KEY[visibleCore]);
  const powerLabel = t(systemVpn === 'ready' && iosSystemVpn === undefined ? 'mobileHome.reconnectInApp'
    : willDisconnect ? 'mobileHome.disconnect'
    : props.iosProfileRecovery?.canRecover ? 'mobileHome.iosVpnProfileRecover' : 'mobileHome.connect');
  const hasSystemVpn = props.iosSystemVpn !== undefined || props.systemVpn !== undefined;
  const nodeLabel = props.node.kind === 'node' ? props.node : props.iosClosingNodeLabel;
  const currentLatencyLevel = props.node.kind !== 'node' || props.node.latencyStale ||
    props.latencyCheck?.busyKind === 'current'
    ? 'none' : mobileLatencyLevel(props.node.latencyMs);
  const allSpeedTest = latencyCheck && (
    <MobileActionReasonButton className="h-latency-action" label={t('mobileHome.allSpeedTest')}
      reason={latencyCheck.allUnavailable} onClick={latencyCheck.onRunAll}
      disabled={latencyCheck.busy || latencyCheck.busyKind !== null} aria-busy={latencyCheck.busyKind === 'all'}>
      {t(latencyCheck.busyKind === 'all' ? 'mobileHome.allSpeedTestBusy' : 'mobileHome.allSpeedTest')}
    </MobileActionReasonButton>
  );
  /* 详情弹层看的是**当下**那条结果，不是打开那一刻的快照：检测在飞时结果整体被替换，
     存快照会让弹层停在旧结论上。找不到（服务已下线）就当没开，不画一个空壳。 */
  const detail = props.unlock.find((s) => s.id === props.unlockDetailId) ?? null;
  const aiUnlock = props.unlock.filter(({ id }) => AI_UNLOCK_IDS.has(id));
  const renderUnlockBadge = (s: HomeScreenViewProps['unlock'][number]) => (
    /*
      条目是**按钮**（`unlock-detection.md`「Interaction」：点服务开详情）。
      这一层不是装饰：`blocked`（换国家）与 `restricted`（换同国干净出口）带的是两个
      不同的用户动作，而卡面上它们的差别只有一颗 8px 的点的颜色 —— 一条纯颜色通道。
    */
    <button
      type="button"
      className="h-unlock"
      key={s.id}
      aria-label={`${s.name}: ${t(`home.unlockStatus.${s.result.status}`)}`}
      aria-busy={s.result.status === 'checking'}
      onClick={(event) => {
        event.currentTarget.focus();
        props.onOpenUnlockDetail(s.id);
      }}
    >
      <span className={`h-badge st-${s.result.status}`}>
        {s.badgeSrc !== null && <img src={s.badgeSrc} alt="" aria-hidden="true" />}
        {/* 状态点：七态各一档。`blocked`（换国家）与 `restricted`（换同国干净出口）
            **必须视觉可分** —— 那是检测引擎产出的唯一可行动差异。 */}
        <i className={`h-stdot st-${s.result.status}`} aria-hidden="true" />
      </span>
    </button>
  );

  const routingChoices = (
    <div className={actionDock ? "h-routing floating-action-tiles" : "h-routing"} role="group" aria-label={t('home.routingStrategy')}>
      {(['smart', 'global', 'direct'] as const).map((v) => (
        <button
          type="button"
          key={v}
          className="h-route-option"
          data-write-control="routing"
          aria-pressed={props.routing === v}
          onClick={() => { props.onSetRouting(v); setNativeRouting(false); }}
        >
          {t(ROUTING_KEY[v])}
        </button>
      ))}
    </div>
  );

  const trafficCard = (
    <Card id="traffic-chart" title={t('mobileHome.trafficChart')} meta={t('mobileHome.trafficWindow')}>
      <TrafficChart samples={props.samples} trafficWindow={props.trafficWindow} t={t} />
      <div className="h-traffic-totals" role="group" aria-label={t('mobileHome.trafficSessionTotal')}>
        <span>{t('mobileHome.trafficSessionTotal')}</span>
        <span className="h-traffic-total-item dn">
          <span>{t('mobileHome.trafficDownload')}</span>
          <strong>{fmtBytes(props.trafficTotals?.download, 'compact-total')}</strong>
        </span>
        <span className="h-traffic-total-item up">
          <span>{t('mobileHome.trafficUpload')}</span>
          <strong>{fmtBytes(props.trafficTotals?.upload, 'compact-total')}</strong>
        </span>
      </div>
    </Card>
  );
  const detailCards = {
    'traffic-chart': trafficCard,
    'traffic-composition': <OutboundDistributionCard {...props} />,
    'rule-hits': <RuleHitsCard {...props} />,
    'host-traffic-top': <HostTrafficCard {...props} />,
  };
  const detailKeys = HOME_LANE_CARDS.slice(2) as readonly (keyof typeof detailCards)[];
  const defaultLane = (key: HomeLaneCard) =>
    key === 'traffic-chart' || key === 'host-traffic-top' || !connected ? 1 : 0;
  const laneContents = (lane: 0 | 1) => detailKeys
    .filter(key => !splitHome || (lanePlan?.[key] ?? defaultLane(key)) === lane)
    .map(key => <Fragment key={key}>{detailCards[key]}</Fragment>);

  return (
    <div className="h-screen" data-native-routing-sheet={nativeRouting || undefined}>
      {actionDock && (
        <FloatingActions triggerLabel={t('home.routingStrategy')} triggerIcon={
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}
            strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M4 12h4c4 0 4-6 8-6h4m-3-3 3 3-3 3M8 12c4 0 4 6 8 6h4m-3-3 3 3-3 3" />
          </svg>
        }>
          {routingChoices}
        </FloatingActions>
      )}
      {!actionDock && <div className="h-native-routing-bridge" data-ios-page-actions="" data-ios-page-id="home-routing">
        <button type="button" data-ios-page-action="routing" aria-label={t('home.routingStrategy')}
          onClick={() => setNativeRouting(true)} />
      </div>}
      {nativeRouting && (
        <HomePickerSheet title={t('home.routingStrategy')} closeLabel={t('common.close')} onClose={() => setNativeRouting(false)}>
          {routingChoices}
        </HomePickerSheet>
      )}
      <div className="h-flow" ref={homeFlow} data-home-split={splitHome || undefined}>
        <div className="h-home-lane">
        {/* ① 节点状态卡（动作行已并入本卡）。整卡 = 出口 scope。 */}
        <div className="h-control-panel">
          <Card id="node-status-card" scope="mobile-home" title={t('mobileHome.currentConnection')} meta={
            <span className="h-acts">
              <button
                type="button"
                className="h-act"
                data-write-control="switch-node"
                onClick={(event) => { event.currentTarget.focus({ preventScroll: true }); props.onOpenPicker(); }}
              >
                <ActionGlyph />
                <span className="h-actlabel">{t('home.switchNodeTip')}</span>
              </button>
            </span>
          }>
          <div className="h-nodetop">
            {/* 前导区（旗 → 名 → 协议/延迟）本身就是节点选择入口（spec「Anatomy」第 8 条）。 */}
            <button
              type="button"
              className="h-nodelead"
              data-write-control="switch-node"
              onClick={(event) => { event.currentTarget.focus({ preventScroll: true }); props.onOpenPicker(); }}
            >
              {props.node.kind === 'node' && props.node.flagSrc !== null && (
                <img className="h-flag" src={props.node.flagSrc} alt="" aria-hidden="true" />
              )}
              <span className="h-nodecopy">
                {/* 「阻断」是**动作标签轴**（`style-invariants` ⑧ 的花名册），恒 `--err` 且常驻 ——
                    与桌面 `#cur-node` 的 `.act-block-txt` 同一档。它说的是「当前出口把流量丢了」，
                    不是一段流量的构成；后者是流量表达轴（`--warn`），在本屏由规则环承担。 */}
                {/* `copy` = 这一格装的是静态 i18n 整句而不是节点名，几何规矩因此不同
                    （见 home.css `.h-nodename.copy`：整句换行，节点名才省略号）。 */}
                <span
                  className={`h-nodename${nodeLabel ? '' : ' copy'}${
                    props.node.kind === 'block' ? ' blk' : ''
                  }`}
                >
                  {nodeLabel
                    ? nodeLabel.name
                    : props.node.kind === 'direct'
                      ? t('home.routingDirect')
                      : props.node.kind === 'block'
                        ? t('home.routingBlock')
                        : t(hasSystemVpn ? 'mobileHome.systemVpnExitUnknown' : props.node.kind === 'none' && props.node.pending ? 'autoSelect.pendingNode' : 'home.plsConfigServer')}
                </span>
                <span className="h-nodemeta">
                  {nodeLabel ? (
                    <>
                      <span className="h-pill">{nodeLabel.protocolLabel}</span>
                    </>
                  ) : !hasSystemVpn && (
                    /* 直连 / 阻断 / 未选：**不渲染协议与旗**，换成如实的路由语义
                       （哨兵选择没有 ServerConfig，硬渲染只会得到一个空名字）。 */
                    <span className="h-pill muted">
                      {props.node.kind === 'direct'
                        ? t('home.directExitAddr')
                        : props.node.kind === 'block'
                          ? t('home.blockExitAddr')
                          : t('mobileHome.noNodeSelected')}
                    </span>
                  )}
                  <span className={`h-runchip s-${visibleCore}`} aria-hidden="true">{statusLabel}</span>
                </span>
              </span>
            </button>
            {onCheckIosVpn ? (
              <button type="button" className="h-connect-action is-refresh" disabled={checkingIosVpn}
                aria-busy={checkingIosVpn} data-write-control="connect" onClick={() => {
                  setCheckingIosVpn(true);
                  void onCheckIosVpn().finally(() => setCheckingIosVpn(false));
                }}>
                {checkingIosVpn && <ActionBusy />}
                {t('common.refresh')}
              </button>
            ) : (
              <MobileActionReasonButton className={`h-connect-action ${willDisconnect ? 'is-disconnect' : 'is-connect'}`}
                data-write-control="connect" data-power-state={visibleCore} onClick={props.onToggleConnect}
                disabled={coreBusy || systemVpn === 'unavailable' || props.iosProfileRecovery?.pending}
                aria-busy={coreBusy} label={powerLabel} reason={!coreBusy ? props.connectBlocked : undefined}>
                {coreBusy ? <ActionBusy /> : <MobilePowerGlyph stop={willDisconnect} />}
              </MobileActionReasonButton>
            )}
          </div>

          <span className="h-sr" role="status">{statusLabel}</span>
          {!props.iosProfileRecovery && <WriteError id="connect" errors={err} />}
          {props.iosProfileRecovery && (
            <div className="h-vpn-profile-recovery">
              <WriteError id="connect" errors={err} />
              <button
                type="button"
                className="m-form-btn h-vpn-profile-action"
                data-write-control="remove-ios-vpn-profile"
                onClick={props.iosProfileRecovery.onRemove}
                disabled={props.iosProfileRecovery.pending}
                aria-busy={props.iosProfileRecovery.pending}
              >
                {props.iosProfileRecovery.pending && <ActionBusy />}
                {t('mobileHome.iosVpnProfileRemove')}
              </button>
              <WriteError id="remove-ios-vpn-profile" errors={err} />
            </div>
          )}

          {props.observedTailnetDetails && <MobileInfo title={t('nodes.meshInfoAria')}
            details={props.observedTailnetDetails} />}

          {props.latencyCheck && (
            <div className="h-latency-row" aria-live="polite">
              <span className="h-latency-summary">
                <span className="h-latency-value">
                  {t('mobileHome.latencyLabel')} · <span className={`h-latency-grade ${currentLatencyLevel}`}>{props.latencyCheck.busyKind === 'current'
                    ? t('mobileHome.latencyChecking')
                    : props.node.kind !== 'node'
                      ? props.latencyCheck.blockedStatus
                      : props.node.serverId
                        ? <MeasurementLabel serverId={props.node.serverId} displayedServer={props.node.displayedServer} purpose="current" translate={t} mobileGrade />
                      : props.node.latencyMs === undefined
                        ? props.latencyCheck.blocked ? props.latencyCheck.blockedStatus : t('home.unlockStatus.idle')
                        : props.node.latencyMs === null
                          ? t('nodes.timeout')
                          : props.node.latencyStale
                            ? t('nodes.mobileLatencyStale')
                            : `${props.node.latencyMs} ms`}</span>
                </span>
                {props.latencyCheck.blocked && <MobileInfo title={t('mobileHome.latencyLabel')}
                  details={<p>{props.latencyCheck.blocked}</p>} />}
              </span>
              <span className="h-latency-actions">
                {(props.node.kind === 'node' || (props.iosSystemVpn === 'ready' && props.latencyCheck.blocked === null)) && (
                  <MobileActionReasonButton className="h-latency-action" label={t('mobileHome.currentSpeedTest')}
                    reason={props.latencyCheck.blocked} onClick={props.latencyCheck.onRunCurrent}
                    disabled={props.latencyCheck.busy || props.latencyCheck.busyKind !== null}
                    aria-busy={props.latencyCheck.busyKind === 'current'}>
                    {t('mobileHome.currentSpeedTest')}
                  </MobileActionReasonButton>
                )}
                {allSpeedTest}
              </span>
            </div>
          )}
          <MobileSpeedTestProgress />
          {props.latencyCheck?.error && <p className="h-latency-error" role="alert">{props.latencyCheck.error}</p>}
          {props.latencyCheck?.feedback && <p className={`h-latency-note ${props.latencyCheck.feedback.tone}`} role="status">{props.latencyCheck.feedback.text}</p>}

          <WriteError id="switch-node" errors={err} />

          {/* 出口安全警示（IA 裁定 #3）：紧贴上面那颗能写 exit_node 的控件。
              TS 当出口而未配 exit_node 时，公网会**静默走直连且没有任何提示** —— 这是 safety 类。 */}
          {props.tsExitWarning !== 'none' && (
            <div className="h-notice warn" role="status" data-ts-exit-warning={props.tsExitWarning}>
              <span className="h-noticeicon">
                <WarningGlyph />
              </span>
              <p className="h-noticetext">
                <MobileInfo title={t('mobileHelp.tsExitTitle')} tone="warn"
                  summary={<>{t(TS_EXIT_SUMMARY_KEY[props.tsExitWarning])}
                    <button type="button" className="h-noticeact" onClick={props.onTsExitAction}>
                      {props.tsExitWarning === 'needs-auth' ? t('home.tsExitGoAuth') : t('home.tsExitPickDevice')}
                    </button>
                  </>}
                  details={<p>{t(TS_EXIT_KEY[props.tsExitWarning] ?? 'home.tsExitNoDeviceWarn')}</p>} />
              </p>
            </div>
          )}

          {/* 节点选择器。**本屏唯一能写 exit_node 的地方**，故与警示同处一个 scope。 */}
          {props.pickerOpen && (
            <HomePickerSheet title={t('home.nodesMenu')} closeLabel={t('common.close')} onClose={props.onClosePicker}>
              <div className="h-picker-search">
                <input
                  className="h-search"
                  type="search"
                  value={props.pickerQuery}
                  placeholder={t('home.searchNodesPlaceholder')}
                  aria-label={t('home.searchNodesPlaceholder')}
                  onChange={(e) => props.onPickerQuery(e.currentTarget.value)}
                />
                <button type="button" className="h-picker-sort" role="switch" aria-checked={sortByLatency}
                  aria-label={t('home.sortByLatency')} onClick={toggleSortByLatency}>
                  <svg viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor"
                    strokeWidth="1.7" strokeLinecap="round" aria-hidden>
                    <path d="M3 5h14M3 10h10M3 15h6" />
                  </svg>
                  <span>{t('home.latencyShort')}</span>
                </button>
              </div>
              <div className="h-picker-scroll">
              {/*
                哨兵出口（直连 / 阻断）—— 桌面出口下拉顶上那两行（`NodeMenu.tsx` 的 `.mi`）。

                它们**不是节点**：没有 `ServerConfig`、没有协议、没有延迟，故不画 `h-pickmeta` 那一串。
                选中态与节点行共用 `.cur`（桌面那边是两枚同路径不同 class 的对勾 `MiCheck` / `NmCheck`，
                移动端两组都用整行的选中样式回答同一个问题）。

                **不参与搜索过滤**：桌面的搜索框只过滤节点，这两行恒在（搜不到节点时仍然要能退回直连）。
              */}
              <ul className="h-picklist">
                <li>
                  <button
                    type="button"
                    className={`h-pickrow${props.node.kind === 'direct' ? ' cur' : ''}`}
                    aria-current={props.node.kind === 'direct' ? 'true' : undefined}
                    data-exit-write="home-sentinel-direct"
                    onClick={() => props.onPickSentinel('direct')}
                  >
                    <span className="h-pickname">{t('home.routingDirect')}</span>
                  </button>
                </li>
                <li>
                  {/* Direct mode bypasses the proxy selector; activation explains rather than changing the route. */}
                  <MobileActionReasonButton
                    className={`h-pickrow${props.node.kind === 'block' ? ' cur' : ''}`}
                    label={t('home.routingBlock')}
                    aria-current={props.node.kind === 'block' ? 'true' : undefined}
                    data-exit-write="home-sentinel-block"
                    onClick={() => props.onPickSentinel('block')}
                    reason={props.blockDisabledReason}
                  >
                    <span className="h-pickname blk">{t('home.routingBlock')}</span>
                  </MobileActionReasonButton>
                </li>
              </ul>
              <hr className="auto-choice-divider" />
              <HomeNodePickerList autoSelectControls={props.autoSelectControls} rows={props.pickRows} subscriptions={props.pickerSubscriptions}
                query={props.pickerQuery} sortByLatency={sortByLatency} t={t} onUseAsExit={props.onUseAsExit} />
              </div>
            </HomePickerSheet>
          )}
        </Card>
          {(!actionDock || props.reverseRouting || err?.routing) && (
          <Card id="mode-chips" title={actionDock ? undefined : t('home.routingStrategy')}>
          {!actionDock && routingChoices}
          {props.reverseRouting && (
            <div className="h-revrow">
              <span className="h-pill warn">{t('home.reverseRoutingBadge')}</span>
              <MobileInfo title={t('mobileHelp.reverseRoutingTitle')} tone="warn"
                details={<p>{t('home.reverseRoutingTip')}</p>} />
            </div>
          )}
          <WriteError id="routing" errors={err} />
        </Card>
          )}
        </div>
        <Card
          id="unlock-detection"
          title={t('mobileHome.networkCheck')}
          titleAccessory={<MobileInfo title={t('mobileHome.networkCheck')} details={props.networkCheckTip} />}
          meta={
            <span className="h-check-meta">
              {props.unlockCheckedLabel !== null && <span className="h-check-time">{props.unlockCheckedLabel}</span>}
              <button
                type="button"
                className="h-check-btn"
                data-write-control="network-check"
                onClick={props.onNetworkCheck}
                disabled={props.networkCheckBusy || props.networkCheckCooling}
                aria-busy={props.networkCheckBusy}
              >
                {/* 陈旧结果保留圆点，但时间戳必须**如实变老**，不许悄悄重渲染成刚测过。 */}
                {props.networkCheckBusy
                  ? t('home.unlockStatus.checking')
                  : t('mobileHome.checkNow')}
              </button>
            </span>
          }
        >
          <div className="h-exit-info" aria-live="polite">
            <span className="h-exit-label">{t('mobileHome.exitIp')}</span>
            <span className="h-exit-address">
              {props.exitIp ?? t(props.exitProbing ? 'home.unlockStatus.checking' : 'home.unlockStatus.idle')}
            </span>
            {props.exitFlagSrc !== null && <img className="h-exit-flag" src={props.exitFlagSrc} alt="" aria-hidden="true" />}
            <span>{props.exitRegion.kind === 'flag' ? props.exitRegion.code.toUpperCase()
              : props.exitRegion.kind === 'text' ? props.exitRegion.region : ''}</span>
            {props.exitIsDirect && <span className="h-exit-direct">{t('home.routingDirect')}</span>}
          </div>
          <WriteError id="network-check" errors={err} />
          <div className="h-unlockgrid">
            {aiUnlock.length > 0 && (
              <div className="h-unlock-ai" role="group" aria-label="AI"
                style={{ '--ai-count': aiUnlock.length } as CSSProperties}>
                {aiUnlock.map(renderUnlockBadge)}
              </div>
            )}
            {props.unlock.filter(({ id }) => !AI_UNLOCK_IDS.has(id)).map(renderUnlockBadge)}
          </div>
        </Card>
          {/*
            服务详情。复用本屏既有的 `Scrim + h-sheet`，放在卡的断点容器之外，避免旧 WebView
            将 fixed 弹层锚在滚动卡内。外壳的不滚动屏边界承接定位。
            内容三项，全部取自既有键 —— 移动端不新造同义译文（与桌面 `UnlockBadge` 同一条拼法）：
             · 地区码：`UnlockResult.region`，缺省时**整段不拼**，不留「· undefined」尾巴；
               检测在飞时也不拼（那是上一轮的结论，配在「检测中」旁边会被读成本轮已测出）。
             · 上次探测时间：卡级 `unlockCheckedLabel` —— 七个服务是**同一次** `detect_all` 批量
               探测出来的（`crates/unlock`），故卡级时间就是每个服务的上次探测时间，不是近似。
             · 失败原因：契约 `UnlockResult` 只有 `status | region`，没有逐次的原因字段；
               三种未解锁结论（被拦截 / 地区不支持 / 未知）各配一句固定说明。
          */}
          {detail !== null && (
            <UnlockDetailSheet title={detail.name} closeLabel={t('common.close')} onClose={props.onCloseUnlockDetail}>
                {/* 这里**不重复那颗彩色点**：详情层存在的理由就是颜色通道说不清，
                    再画一遍颜色等于把同一条通道说第二遍。 */}
                <p className="h-detailrow" tabIndex={-1}>
                  {t(`home.unlockStatus.${detail.result.status}`)}
                  {props.unlockRunning || detail.result.region === undefined
                    ? ''
                    : ` · ${detail.result.region.toUpperCase()}`}
                </p>
                {!props.unlockRunning && ['blocked', 'restricted', 'timeout'].includes(detail.result.status) && (
                  <p className="h-detailmeta">{t(`home.unlockStatusReason.${detail.result.status}`)}</p>
                )}
                <p className="h-detailmeta">
                  {props.unlockRunning
                    ? t('home.unlockStatus.checking')
                    : (props.unlockCheckedLabel ?? t('home.unlockStatus.idle'))}
                </p>
            </UnlockDetailSheet>
          )}
        {laneContents(0)}
        </div>
        {splitHome && <div className="h-home-lane">{laneContents(1)}</div>}
      </div>
    </div>
  );
}

function HostTrafficCard(props: HomeScreenViewProps): ReactElement {
  const { t, hosts, hostCount, hostQuery } = props;
  const search = useMobileToolbarSearch(hostQuery, props.onHostQuery);
  const [rankingOpen, setRankingOpen] = useState(false);
  const [returnHost, setReturnHost] = useState<string | null>(null);
  const ruleOpener = useRef<HTMLButtonElement | null>(null);
  const more = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const rankingId = useId();
  const preview = hosts.slice(0, 5);
  const title = t('mobileHome.hostTrafficTitle');
  const noResults = hostQuery.trim() ? t('home.searchTopologyNoMatch') : t('connections.noActive');
  const rankVisible = rankingOpen && props.ruleSubject === null && props.newRuleEditorOpen !== true;
  const closeRanking = () => {
    setRankingOpen(false);
    setReturnHost(null);
    if (!more.current) requestAnimationFrame(() => search.triggerRef.current?.focus({ preventScroll: true }));
  };
  useSheetFocus(panel, rankVisible, closeRanking, {
    restoreFocusTo: more, initialFocus: '[data-host-return]',
  });

  const rows = (items: typeof hosts, inRanking = false) => (
    <ol className="h-hosts">
      {items.map((host, index) => {
        const ruleable = props.onOpenRuleSubject && !props.hostsMasked && ruleSubjectForValue(host.key) !== null;
        const width = hosts[0].bytes > 0 ? (host.bytes / hosts[0].bytes) * 100 : 0;
        const body = <>
          <span className="h-hostline">
            <span className="h-hostname">{props.hostsMasked ? t('connections.privacyHidden') : host.key}</span>
            <span className="h-hostval">{fmtBytes(host.bytes)}</span>
          </span>
          <span className="h-hostbar" aria-hidden="true">
            <i className={catClass(index)} style={{ width: `${width.toFixed(2)}%` }} />
          </span>
        </>;
        return <li key={host.key}>{ruleable ? (
          <button type="button" className="h-hostrow act" aria-label={`${host.key} · ${t('rules.addNew')}`}
            data-host-return={inRanking && returnHost === host.key ? true : undefined}
            onClick={(event) => {
              event.currentTarget.focus({ preventScroll: true });
              ruleOpener.current = event.currentTarget;
              if (inRanking) setReturnHost(host.key);
              props.onOpenRuleSubject?.(host.key);
            }}>
            {body}
          </button>
        ) : <span className="h-hostrow">{body}</span>}</li>;
      })}
    </ol>
  );
  return (
    <Card id="host-traffic-top" title={title}
      meta={<MobileToolbarSearchToggle search={search} label={t('home.searchTopology')} className="h-host-search" />}
      headerSearch={<MobileToolbarSearchField search={search} label={t('home.searchTopology')}
        inputProps={{ 'data-host-filter': 'query' }} />}>
      {hosts.length > 0 && <div className="h-host-meta">
        <span>{t('mobileHome.hostTrafficCount', { shown: preview.length, total: hostCount })} · {t('mobileHome.listedHostsTotal')} {fmtBytes(preview.reduce((sum, h) => sum + h.bytes, 0))}</span>
        {hosts.length > preview.length && <button ref={more} type="button" className="h-sheetclose"
          aria-haspopup="dialog" aria-expanded={rankVisible} aria-controls={rankingOpen ? rankingId : undefined} onClick={() => setRankingOpen(true)}>
          {hostCount > hosts.length ? t('mobileHome.hostTrafficViewTop', { count: hosts.length }) : t('mobileHome.ruleHitsViewAll', { count: hostCount })}
        </button>}
      </div>}
      {preview.length ? rows(preview) : <p className="h-empty" role="status">{noResults}</p>}
      {!rankingOpen && <WriteError id="rule-add" errors={props.writeErrors} />}
      {rankingOpen && <div hidden={!rankVisible}>
        <Scrim active={rankVisible} onClose={closeRanking} label={t('common.close')} renderPanel={pageLayer =>
          <div ref={panel} id={rankingId} className="h-sheet h-picker-sheet" role="dialog" aria-modal="true"
            aria-label={title} tabIndex={-1} hidden={!rankVisible}>
            <SheetHeading title={title} onClose={closeRanking} closeLabel={t('common.close')}
              className="h-sheethead" titleClassName="h-sheettitle" pageLayer={pageLayer} />
            <WriteError id="rule-add" errors={props.writeErrors} />
            <div className="h-picker-scroll" tabIndex={0} role="region" aria-label={title}>
              {hosts.length ? <><p className="h-host-meta">{t('mobileHome.hostTrafficCount', { shown: hosts.length, total: hostCount })}</p>{rows(hosts, true)}</>
                : <p className="h-empty" role="status">{noResults}</p>}
            </div>
          </div>} />
      </div>}
      <RuleSubjectPanel {...props} fromRanking={rankingOpen} onOpenNewRule={() => {
        const target = ruleOpener.current?.isConnected ? ruleOpener.current : more.current ?? search.triggerRef.current;
        if (target) reserveSheetFocusReturn(target);
        props.onOpenNewRule();
      }} />
    </Card>
  );
}

/* ═══════════ 流量图 ═══════════ */

/**
 * 由代码从数据绘制，**不存在任何静态图片**。
 *
 * viewBox 固定、纵横各自铺满：spec 禁的是「拉伸把描边一起拉粗」，那一格由
 * `vector-effect="non-scaling-stroke"` 兜住（描边在任何断点都是 1:1）。
 * 真正的几何 1:1 需要运行期量容器宽度（`ResizeObserver`），而那会在本屏引入一条 JS 侧的尺寸依赖 ——
 * 本屏刻意一条都不留（见文件头注②）。登记在设计文档。
 */
function TrafficChart({
  samples,
  trafficWindow,
  t,
}: {
  samples: HomeScreenViewProps['samples'];
  trafficWindow?: HomeScreenViewProps['trafficWindow'];
  t: HomeScreenViewProps['t'];
}): ReactElement {
  const observedEnd = trafficWindow?.endMonotonicMs;
  const windowMs = TRAFFIC_WINDOW * TRAFFIC_INTERVAL_MS;
  const last = samples[samples.length - 1];
  const lastAt = last?.at;
  const [silence, setSilence] = useState<{ observed: number; end: number }>();
  useEffect(() => {
    if (observedEnd === undefined || lastAt === undefined) return;
    const lastExpiry = lastAt + windowMs;
    if (observedEnd > lastExpiry) return;
    // Advance only the display clock if provider replies stop. New observations
    // supersede this deadline; rates always come from measured native deltas.
    const receivedAt = performance.now();
    const expire = () => {
      const end = observedEnd + performance.now() - receivedAt;
      setSilence({ observed: observedEnd, end });
      if (end <= lastExpiry) timer = window.setTimeout(expire, TRAFFIC_INTERVAL_MS);
    };
    const rateExpiresIn = lastAt + TRAFFIC_MAX_SAMPLE_INTERVAL_MS - observedEnd;
    let timer = window.setTimeout(expire, rateExpiresIn >= 0 ? rateExpiresIn + 1 : TRAFFIC_INTERVAL_MS);
    return () => window.clearTimeout(timer);
  }, [observedEnd, lastAt, windowMs]);
  const end = silence && silence.observed === observedEnd ? silence.end : observedEnd;
  const max = scaleMax(end === undefined ? samples : samples.filter(s => s.at !== undefined && s.at >= end - windowMs));
  const down = timedTrafficPath(samples, 'down', 300, 100, max, end);
  const up = timedTrafficPath(samples, 'up', 300, 100, max, end);
  const current = end !== undefined && (trafficWindow?.awaitingRate || last?.at === undefined ||
    end - last.at > TRAFFIC_MAX_SAMPLE_INTERVAL_MS) ? undefined : last;
  return (
    <>
      <div className="h-rates">
        <span className="h-rate dn">
          <i aria-hidden="true">↓</i> {t('mobileHome.trafficDownload')}{' '}
          {/* 没有样本时**不编一个 0**：那是「还没测到」，不是「测到了 0」。 */}
          {current === undefined ? '—' : fmtRate(current.down)}
        </span>
        <span className="h-rate up">
          <i aria-hidden="true">↑</i> {t('mobileHome.trafficUpload')}{' '}
          {current === undefined ? '—' : fmtRate(current.up)}
        </span>
      </div>
      <div className={`h-plotwrap${down === '' ? ' empty' : ''}`}>
        {down === '' ? (
          <p className="h-empty">{t('mobileHome.noSamples')}</p>
        ) : (
          <svg
            className="h-plot"
            viewBox="0 0 300 100"
            preserveAspectRatio="none"
            role="img"
            aria-label={t('mobileHome.trafficChart')}
          >
            {/* 四条网格线：0 / 33 / 66 / 100 %。 */}
            {[0, 33, 66, 100].map((p) => (
              <line
                key={p}
                className="h-grid"
                x1="0"
                x2="300"
                y1={p}
                y2={p}
                vectorEffect="non-scaling-stroke"
              />
            ))}
            <path className="h-series dn" d={down} vectorEffect="non-scaling-stroke" />
            <path className="h-series up" d={up} vectorEffect="non-scaling-stroke" />
          </svg>
        )}
        {/* Y 轴**只标两个数**：刻度上限与 0，中间那两条不标。 */}
        {down !== '' && <>
          <span className="h-ymax">{fmtRate(max)}</span>
          <span className="h-ymin">0</span>
        </>}
      </div>
      {/* X 轴五个刻度，60 秒窗口。 */}
      {down !== '' && <div className="h-xaxis">
        {['-60s', '-45s', '-30s', '-15s', current === undefined ? '—' : trafficObservationLabel(samples, at => new Date(at).toLocaleTimeString())].map((label) => (
          <span key={label}>{label}</span>
        ))}
      </div>}
    </>
  );
}
