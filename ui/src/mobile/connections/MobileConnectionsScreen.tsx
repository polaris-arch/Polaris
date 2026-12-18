import { NavLogsIcon, ResourceDownloadIcon } from '@/components/Icons';
import { LogActionIcon } from '@/icons/LogActionIcon';
import { LogActions, type LogSource } from './LogActions';
import { configWriteFeedback } from '@/store/config-write-feedback';
import { PowerOutlineIcon } from '@/components/Icons';
import type { ConnectionActionSubject, RuleActionStatus } from './ConnectionRowActions';
import type { FloatingActionDismissHandler } from '@/shared/FloatingActions';
import { prepareRuleAppend } from '@/lib/use-rule-append';
import { submitRuleRemoval } from '@/lib/use-rule-removal';
import { ruleRemovalTargets, type RuleRemovalTarget } from '@/domain/rule-removal';
/**
 * 移动端「连接」屏 —— 四合一入口（IA spec §1.1 第 7/8 行 + §2.3）。
 *
 * 它收拢桌面的两个屏：`connections`（拓扑 / 活动 / 已结束三视图）+ `logs`，
 * 落成四个分段：**概览 · 活动 · 已结束 · 日志**，默认概览（对齐 `ConnectionsScreen.tsx:249`）。
 *
 * # 为什么是这两个屏，而不是「都算诊断」
 *
 * 桌面把它们放进同一个 `诊断` 侧栏组（`Sidebar.tsx:53-56`），但真正的判据是**生命周期同构**：
 * 两者都是订阅驱动、进页订离页退，两者都在隐私模式下脱敏，而最强的一条是**导出菜单**——
 * 桌面日志屏那一个导出控件同时给出 `api.diagnostic.export` 与 `api.logs.export`
 * （`LogsScreen.tsx` 头注 :18）。「诊断」在桌面上已经是一件事了。
 *
 * # 容器 / 呈现分离
 *
 * 本文件**只做接线**：订阅、发 IPC、持有屏级状态、算派生量。呈现是纯组件 `ConnectionsView`，
 * 门可以拿夹具直接渲染它 —— 「测方法体」与「测接线」是两件事，分开才各自测得动。
 *
 * # 复用的是逻辑，不是组件
 *
 * 增量协议（`active-detail.ts`）、有界环（`closed-history.ts`）、排序三态（`sort-cycle.ts`）、
 * 规则对象（`connection-rule-subjects.ts`）、日志缓冲（`logs-buffer.ts`）、跟随判据
 * （`follow-scroll.ts`）、核内级别投影（`runtime-level.ts`）、格式化（`shared/format.ts`）
 * **全部原样复用桌面那几个纯 `.ts` 模块**。不能复用的只有桌面**组件**：它们的外观落在
 * `prototype.css` / `components.css` 上，那是契约 A1 禁止进入移动端的层叠链。
 *
 * # 写失败必有可见回显（IA 裁定 #14）
 *
 * 立项时移动外壳没挂任何 toast 宿主（唯一注入点是桌面 `AppShell.tsx`）⇒ `toast.error(...)`
 * 在这里就是 `console.error(...)`。**那半条根因 2026-09-06 已经不成立**（`mobile/MobileToaster.tsx`
 * 已由 `MobileApp` 挂在停靠区）。处置不变，理由换成今天仍成立的那半：本屏的写操作恰恰是
 * 「暂停 / 全部关闭 / 关闭筛选项 / 清空历史」这类**破坏性动作**，用户要知道的是**哪一个**失败了、
 * 那一行现在是什么状态，而全局 toast 是瞬态且不带行归属的。两者不互斥，本屏要的是前者。
 * 处置：**唯一写出口 `runWrite`** + 行内错误。判据在门 ⑧，且刻意不只钉「有 catch」——
 * 有 catch 而 catch 里什么都不做，正是要抓的那一种。
 */

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactElement,
} from 'react';
import { useTranslation } from 'react-i18next';
import { useDismissableLayer } from '../back-stack';
import { api } from '@/ipc';
import { toast } from '@/lib/error-handler';
import { pageWindow } from '@/components/ListPager';
import { effectiveCollection, useAppStore, useEffectiveConfig, useEffectiveRules } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { getStagingActive, useStagingActive } from '@/store/use-staging-active';
import { useLogRedactStore } from '@/store/use-log-redact-store';
import { editRoute } from '@/lib/staged-config';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { createTopicSubscription } from '@/lib/topic-subscription';
import { iosMeasurementSession, isObservedIosVpn, matchesIosMeasurementEpoch } from '@/domain/actual-exit';
import { fmtBytes } from '@/components/screens/shared/format';
import { redactSensitive, shouldRedactLogs } from '@/domain/privacy';
import { ruleConditions, ruleTypeNameKey, type RuleSubject } from '@/domain/rules';
import {
  ruleAppendTargets,
  type RuleAppendTarget,
} from '@/components/dialogs/rule-append';
import { closeMobileForm, openMobileForm, useMobileFormStore } from '../forms/form-store';
import { reserveSheetFocusReturn } from '../sheet-trigger';
import {
  TOPOLOGY_OTHERS_KEY,
  type ConnectionsAggregate,
  type ConnectionsClosedUpdate,
  type ConnectionsDetailUpdate,
  type LogLevel,
  type RuntimeLogLevel,
} from '@/contracts/types';
import { cycleSortState, type SortState } from '@/components/screens/connections/sort-cycle';
import { useConnectionPage } from '@/components/screens/connections/use-connection-page';
import { connectionRuleSubjects } from '@/components/screens/connections/connection-rule-subjects';
import { lastAggregate, rememberAggregate } from '@/components/screens/connections/aggregate-cache';
import {
  maxLogId, mergeHydration, mergeSearchSnapshot, retainAfterClear, type LogRow, type LogSearchSnapshot,
} from '@/components/screens/logs/logs-buffer';
import { runtimeLevelView } from '@/components/screens/logs/runtime-level';
import {
  isUpwardLogScrollKey,
  shouldPauseLogFollow,
} from '@/components/screens/logs/follow-scroll';
import {
  ConnectionsView,
  sortLabelKey,
  type BarVM,
  type ConnectionsViewProps,
  type SheetItem,
  type SheetVM,
} from './ConnectionsView';
import {
  ACTIVE_SORT_KEYS,
  CLOSED_SORT_KEYS,
  LOG_PAGE_SIZE,
  applyActiveFrame,
  applyClosedFrame,
  createActiveFeed,
  createClosedFeed,
  fmtLogTs,
  matchConnRow,
  resetActiveFeed,
  restoreFailedClosingRows,
  resetClosedFeed,
  sortConnRows,
  type ConnRowVM,
  type ConnSegment,
  type ConnSortKey,
  type LogRowVM,
} from './view-model';
import './connections.css';
import { filterByExactRule, useExactRuleFilter } from './exact-rule-filter';

/** 原地二次确认的键。语义与复位全在 `lib/confirm-twice.ts`，本文件不另起定时器。 */
const CLOSE_ALL_KEY = 'mconn-close-all';
const CLOSE_FILTERED_KEY = 'mconn-close-filtered';
const CLEAR_CLOSED_KEY = 'mconn-clear-closed';
const LOGS_CLEAR_KEY = 'mconn-logs-clear';


/** 日志内存结果上限（同桌面 `MAX_BUFFERED_ROWS`）。它不是检索历史上限。 */
const MAX_BUFFERED_ROWS = 500;
const SEARCH_DEBOUNCE_MS = 180;
/** 核内级别的重读间隔（仅日志分段挂载期间）。 */
const RUNTIME_LEVEL_POLL_MS = 5000;

const LEVEL_WEIGHT: Record<LogLevel, number> = {
  debug: 0,
  info: 1,
  warn: 2,
  error: 3,
  fatal: 4,
};

let logSubscriptionSeq = 0;
function nextLogSubscriptionId(): string {
  logSubscriptionSeq += 1;
  return `mobile-logs-${Date.now()}-${logSubscriptionSeq}`;
}

/**
 * 移动连接可用于创建规则的域名与目的 IP。
 *
 * 判据在桌面 `connection-rule-subjects.ts`（**唯一实现点**：`dest` 那一格是拼了端口的串，
 * 喂进去会静默少一条「复制 IP」）。本函数只做「行视图模型 → 那个函数要的形状」这一次投影，
 * 且**只写一次** —— 行动作面板与「加入规则」面板必须看到同一组对象，各投一次早晚会分叉。
 */
function subjectsOf(row: ConnRowVM): RuleSubject[] {
  return connectionRuleSubjects({
    id: row.id,
    chains: [row.chain],
    rule: row.rule,
    metadata: {
      host: row.host,
      destinationIP: row.destIP,
    },
  });
}

function matchesLog(row: LogRow, threshold: number, source: LogSource, query: string): boolean {
  return (
    LEVEL_WEIGHT[row.level] >= threshold &&
    (source === 'all' || row.source === source) &&
    (!query || row.message.toLowerCase().includes(query) || row.level.includes(query))
  );
}

/** 旧日志「归档 / 删除」的失败回显键（两颗都在「更多」面板里按下，故与屏级动作同档）。 */
const LEGACY_WRITE_KEY = 'screen';

/** Screen command sheets and the connection row's single action sheet. */
type OverflowSheet = 'overflow' | 'dock-overflow';
type SheetKind =
  | OverflowSheet | 'dock-sort'
  | 'sort'
  | { row: string; launcher: HTMLButtonElement };

export function MobileConnectionsScreen(): ReactElement {
  const exactRule = useExactRuleFilter((s) => s.exactRule);
  const setExactRule = useExactRuleFilter((s) => s.setExactRule);
  const { t } = useTranslation();
  /** 薄封装：呈现层是纯组件，不该自己持有 i18next 实例。 */
  const tr = useCallback(
    (key: string, vars?: Record<string, unknown>): string => t(key, vars ?? {}) as string,
    [t],
  );
  /** 供回调读取最新翻译函数，避免把 `t` 塞进每个 `useCallback` 的依赖里。 */
  const trRef = useRef(tr);
  trRef.current = tr;

  const privacyMode = useAppStore((s) => s.privacyMode);
  const proxyStatus = useAppStore((s) => s.proxyStatus);
  const readEpoch = iosMeasurementSession(proxyStatus)?.epoch;
  const readOnly = isObservedIosVpn(proxyStatus);
  const config = useEffectiveConfig();
  const diskConfig = useAppStore((s) => s.config);
  const saveConfig = useAppStore((s) => s.saveConfig);
  const loadConfig = useAppStore((s) => s.loadConfig);
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);
  const redactLogs = useLogRedactStore((s) => s.redactLogs);
  const toggleRedactLogs = useLogRedactStore((s) => s.toggleRedactLogs);
  const { armed, confirmTwice, reset: resetConfirmation } = useConfirmTwice();

  const [segment, setSegment] = useState<ConnSegment>(exactRule === null ? 'overview' : 'active');
  const [sheet, setSheet] = useState<SheetKind | null>(null);
  const [launchedRuleForm, setLaunchedRuleForm] = useState<string>();
  const inPlaceRuleOpen = useMobileFormStore((state) =>
    launchedRuleForm !== undefined && state.hasInstance(launchedRuleForm));
  const dismissConnectionDock = useRef<FloatingActionDismissHandler | null>(null);
  const pendingDockDismiss = useRef<FloatingActionDismissHandler | null>(null);
  const finishSheetCommand = useCallback((run: () => void) => {
    pendingDockDismiss.current = dismissConnectionDock.current;
    dismissConnectionDock.current = null;
    setSheet(null);
    run();
  }, []);
  useLayoutEffect(() => {
    if (sheet !== null) return;
    // Let the child release its focus trap before returning to the dock
    // launcher. A layout commit still collapses the dock before repaint.
    const dismiss = pendingDockDismiss.current;
    pendingDockDismiss.current = null;
    dismiss?.();
  }, [sheet]);
  const [expandedId, setExpandedId] = useState<string | null>(null);
  /* 展开的连接行是一个**模式态**，系统返回键先把它收起来 —— 登记点在下面 `visibleRows` 算出来之后，
     理由见那里。分段（概览/活动/已结束/日志）不吃返回：IA 里分段是屏内视图，不是栈，
     返回把视图切回上一个分段等于凭空发明一段历史。 */
  const collapseRow = useCallback(() => setExpandedId(null), []);

  /* ═══════════ 写失败的行内回显（本屏唯一可见通道）═══════════ */

  /**
   * 键 → 已翻译的文案。`screen` 是屏级动作（屏头溢出里按下的那些），`row:<id>` 是行级。
   * **每次重试先清**，否则上一次的红字会挂在一个已经成功的控件旁边。
   */
  const [writeErrors, setWriteErrors] = useState<Record<string, string>>({});
  const clearWriteError = useCallback((key: string) => {
    setWriteErrors((prev) => {
      if (!(key in prev)) return prev;
      const next = { ...prev };
      delete next[key];
      return next;
    });
  }, []);

  /**
   * **本屏唯一的写出口。**每一处会改后端状态或碰系统资源的调用都必须经过它。
   *
   * `action` 回 `false` 与抛异常是**同一类失败**：后端 `connections_close` 一族把
   * 「核没跑 / gRPC 连不上 / 内核拒绝」装进 `ok:false` 的正常应答里，只 `catch` 是接不住的。
   * 两条腿都写进 `writeErrors` —— 门 ⑧ 逐条钉着它们，空 catch 与只回滚状态都不算数。
   */
  const runWrite = useCallback(
    async (key: string, failKey: string, action: () => Promise<boolean>, feedback: 'inline' | 'toast' = 'inline'): Promise<boolean> => {
      clearWriteError(key);
      try {
        const ok = await action();
        if (!ok) {
          if (feedback === 'toast') toast.error(trRef.current(failKey));
          else setWriteErrors((prev) => ({ ...prev, [key]: trRef.current(failKey) }));
        }
        return ok;
      } catch (err) {
        console.error('[mobile-connections] write failed:', key, err);
        if (feedback === 'toast') toast.error(trRef.current(failKey));
        else setWriteErrors((prev) => ({ ...prev, [key]: trRef.current(failKey) }));
        return false;
      }
    },
    [clearWriteError],
  );

  /* ═══════════ 活动 / 已结束：增量协议两条腿 ═══════════ */

  const [search, setSearch] = useState('');
  const [paused, setPaused] = useState(false);
  const [sort, setSort] = useState<SortState<ConnSortKey> | null>(null);

  const [activeRows, setActiveRows] = useState<ConnRowVM[]>([]);
  const [closedRows, setClosedRows] = useState<ConnRowVM[]>([]);
  const [clock, setClock] = useState({ at: 0, sequence: 0 });
  const [activeStatus, setActiveStatus] = useState<ConnectionsViewProps['listStatus']>('loading');
  const [closedLoaded, setClosedLoaded] = useState(false);

  const activeFeedRef = useRef(createActiveFeed());
  const closedFeedRef = useRef(createClosedFeed());
  const [aggregate, setAggregate] = useState<ConnectionsAggregate | null>(() => lastAggregate(proxyStatus));
  /** 帧回调读取最新的隐私设置，以便在投影时移除来源 IP。 */
  const privacyRef = useRef(privacyMode);
  privacyRef.current = privacyMode;

  const onDetailFrame = useCallback((update: ConnectionsDetailUpdate) => {
    if (!matchesIosMeasurementEpoch(useAppStore.getState().proxyStatus, update.iosMeasurementEpoch, readEpoch ?? null)) return;
    const frame = applyActiveFrame(activeFeedRef.current, update, privacyRef.current);
    // 被 generation / sequence 守卫拒掉的帧：**原样保留上一批行**，不清空、不合并。
    if (frame === null) return;
    setActiveRows(frame.rows);
    setClock({ at: frame.at, sequence: frame.sequence });
    setActiveStatus(frame.snapshotTooLarge ? 'tooLarge' : 'loaded');
  }, [readEpoch]);

  useEffect(() => {
    if (paused || segment !== 'active') return;
    /* 每次（重）订阅都清速率记账：恢复时两帧之间隔了整段暂停时长，拿旧账去减会算出一个
       被 clamp 成 0 的假速率，而那一格看起来完全正常。桌面同一处也是这么做的。 */
    activeFeedRef.current.prev.clear();
    const sub = createTopicSubscription<ConnectionsDetailUpdate>(
      {
        onFrame: (cb) => api.stats.onConnectionsDetail(cb),
        subscribe: () => api.stats.subscribe('detail'),
        unsubscribe: () => api.stats.unsubscribe('detail'),
      },
      onDetailFrame,
    );
    sub.setWanted(true);
    return () => sub.dispose();
  }, [paused, segment, onDetailFrame]);

  /*
   * **离开活动段**才整体清账 —— 暂停不清。
   *
   * 暂停的语义是「停止更新」，不是「清屏」：用户按下暂停，正是为了把此刻这一屏**留住**看清楚。
   * 把 `paused` 写进这条守卫，暂停会当场把列表清空 —— 那比不做暂停更坏。桌面同一处的守卫
   * 也只看视图（`ConnectionsScreen.tsx` 的 `if (view === 'active') return;`）。
   *
   * `generation` 必须一起回 `null`，否则重进本段后的第一帧 reset 会被当成「同代重复」拒掉，
   * 列表停在旧数据上一动不动。
   */
  useEffect(() => {
    if (segment === 'active') return;
    resetActiveFeed(activeFeedRef.current);
    setActiveRows([]);
    setClock({ at: 0, sequence: 0 });
    setActiveStatus('loading');
  }, [segment]);

  useEffect(() => {
    if (segment !== 'closed') return;
    setClosedLoaded(false);
    const sub = createTopicSubscription<ConnectionsClosedUpdate>(
      {
        onFrame: (cb) => api.stats.onConnectionsClosed(cb),
        subscribe: () => api.stats.subscribe('closed'),
        unsubscribe: () => api.stats.unsubscribe('closed'),
      },
      (update) => {
        if (!matchesIosMeasurementEpoch(useAppStore.getState().proxyStatus, update.iosMeasurementEpoch, readEpoch ?? null)) return;
        setClosedRows(applyClosedFrame(closedFeedRef.current, update, privacyRef.current));
        setClosedLoaded(true);
      },
    );
    sub.setWanted(true);
    return () => {
      sub.dispose();
      resetClosedFeed(closedFeedRef.current);
      setClosedRows([]);
      setClosedLoaded(false);
    };
  }, [segment, readEpoch]);

  /* ═══════════ 概览：TOP 聚合 ═══════════ */

  const [topN, setTopN] = useState(10);

  useEffect(() => {
    if (segment !== 'overview') return;
    const sub = createTopicSubscription<ConnectionsAggregate>(
      {
        onFrame: (cb) => api.stats.onConnectionsAggregate(cb),
        subscribe: () => api.stats.subscribe('aggregate'),
        unsubscribe: () => api.stats.unsubscribe('aggregate'),
      },
      (value) => {
        const live = useAppStore.getState().proxyStatus;
        if (matchesIosMeasurementEpoch(live, value.iosMeasurementEpoch, readEpoch ?? null)) {
          rememberAggregate(live, value);
          setAggregate(value);
        }
      },
    );
    sub.setWanted(true);
    return () => sub.dispose();
  }, [segment, readEpoch]);

  // Changing the source invalidates retained rows even while the activity list is paused.
  useLayoutEffect(() => {
    resetActiveFeed(activeFeedRef.current);
    resetClosedFeed(closedFeedRef.current);
    setActiveRows([]);
    setClosedRows([]);
    setClock({ at: 0, sequence: 0 });
    setActiveStatus('loading');
    setClosedLoaded(false);
    // 挂载时这里取回的就是初值那一帧；换了会话则取不到，回到「加载中」。
    setAggregate(lastAggregate(useAppStore.getState().proxyStatus));
  }, [readEpoch, readOnly]);

  const hosts: BarVM[] = useMemo(
    () =>
      [...(aggregate?.hosts ?? [])]
        // 先剔除后端的「其它」合并桶再排序截断：它的 count 常居高，小 N 下会挤掉真实域名。
        .filter((h) => h.name !== TOPOLOGY_OTHERS_KEY)
        .sort((a, b) => b.count - a.count)
        .slice(0, topN)
        .map((h) => ({ label: h.name, count: h.count, aurora: true })),
    [aggregate, topN],
  );

  const outbounds: BarVM[] = useMemo(
    () =>
      [...(aggregate?.outbounds ?? [])]
        .sort((a, b) => b.count - a.count)
        .slice(0, topN)
        .map((o) => ({
          // sentinel 合并桶必须换成本地化文案，**永远不许原样显示**
          // （`data-contract.json#connections-aggregate` 的 trap）。域名卡那边是整条剔除，
          // 出站卡这边是替换 —— 出站的「其它」是一个有意义的分组，剔掉会让占比对不上 100%。
          label:
            o.name === TOPOLOGY_OTHERS_KEY
              ? tr('home.others')
              : o.name === 'Direct'
                ? tr('home.routingDirect')
                : o.name,
          count: o.count,
          direct: o.name === 'Direct',
        })),
    [aggregate, topN, tr],
  );

  /* ═══════════ 日志腿 ═══════════ */

  const [logs, setLogs] = useState<LogRow[]>([]);
  const [logSearch, setLogSearch] = useState('');
  const [logSnapshot, setLogSnapshot] = useState<LogSearchSnapshot | null>(null);
  const [logStreamReady, setLogStreamReady] = useState(false);
  const [logStreamFailed, setLogStreamFailed] = useState(false);
  const [logSearchFailed, setLogSearchFailed] = useState(false);
  const [logStreamAttempt, setLogStreamAttempt] = useState(0);
  const [logSource, setLogSource] = useState<LogSource>('all');
  const [follow, setFollow] = useState(true);
  const [pendingCount, setPendingCount] = useState(0);
  const [logPage, setLogPage] = useState(0);
  const [runtimeLevel, setRuntimeLevel] = useState<RuntimeLogLevel | null>(null);
  const [diagnosticMode, setDiagnosticMode] = useState<boolean | null>(null);
  const [diagnosticBusy, setDiagnosticBusy] = useState(false);

  const followRef = useRef(follow);
  followRef.current = follow;
  const logsRef = useRef(logs);
  logsRef.current = logs;
  const pendingRef = useRef<LogRow[]>([]);
  const pendingSearchRef = useRef<LogSearchSnapshot | null>(null);
  const hydratedSearchKeyRef = useRef<string | null>(null);
  const lastIdRef = useRef(-1);
  const logReadEpoch = useRef(0);
  const lastUserScrollAtRef = useRef<number | null>(null);
  const displayedLogPageRef = useRef(0);
  const logViewRef = useRef<HTMLDivElement>(null);
  const runtimeSeqRef = useRef(0);
  const runtimeMountedRef = useRef(false);

  const level: LogLevel = config?.logLevel ?? 'info';
  const displayLevel: LogLevel = diagnosticMode === true ? 'debug' : level;
  const threshold = LEVEL_WEIGHT[displayLevel];
  const logQuery = logSearch.trim().toLowerCase();
  const logSearchKey = `${displayLevel}\u0000${logSource}\u0000${logQuery}`;
  const logCriteriaRef = useRef({ key: logSearchKey, query: logQuery, threshold, source: logSource });
  logCriteriaRef.current = { key: logSearchKey, query: logQuery, threshold, source: logSource };

  const dedupe = useCallback((batch: LogRow[]): LogRow[] => {
    const fresh: LogRow[] = [];
    for (const l of batch) {
      if (typeof l._id !== 'number') {
        // 缺 `_id` 一律放行：宁可偶有重复行，也不能因为字段缺失把日志吞掉。
        fresh.push(l);
        continue;
      }
      if (l._id <= lastIdRef.current) continue;
      lastIdRef.current = l._id;
      fresh.push(l);
    }
    return fresh;
  }, []);

  /* 先监听、再水合；水合走**合并**而不是整体替换（两条腿同时起跑，替换会把订阅腿
     已经入列的行清掉 —— 表现为「核在高频输出时进日志页，历史区恒空」）。 */
  useEffect(() => {
    if (segment !== 'logs') return;
    let alive = true;
    setLogStreamReady(false);
    setLogStreamFailed(false);
    setLogSearchFailed(false);
    const subscriptionId = nextLogSubscriptionId();
    let off: (() => void) | null = null;

    const onBatch = (raw: LogRow[]) => {
      if (!alive || !Array.isArray(raw) || raw.length === 0) return;
      const batch = dedupe(raw);
      if (batch.length === 0) return;
      const criteria = logCriteriaRef.current;
      if (criteria.query) {
        const matched = batch.filter((row) =>
          matchesLog(row, criteria.threshold, criteria.source, criteria.query),
        );
        if (matched.length > 0) {
          const next = { key: criteria.key, rows: matched };
          if (followRef.current) {
            setLogSnapshot((previous) => mergeSearchSnapshot(previous, next, MAX_BUFFERED_ROWS));
          } else {
            pendingSearchRef.current = mergeSearchSnapshot(pendingSearchRef.current, next, MAX_BUFFERED_ROWS);
          }
        }
      }
      if (followRef.current) {
        setLogs((prev) => {
          const next = [...prev, ...batch];
          return next.length > MAX_BUFFERED_ROWS ? next.slice(-MAX_BUFFERED_ROWS) : next;
        });
      } else {
        pendingRef.current = mergeHydration(pendingRef.current, batch, MAX_BUFFERED_ROWS);
        setPendingCount(pendingRef.current.length);
      }
    };

    void (async () => {
      off = await api.logs.onReceivedBatchReady(onBatch);
      if (!alive) {
        off();
        off = null;
        return;
      }
      const epoch = logReadEpoch.current;
      const batch = await api.logs.get(subscriptionId, MAX_BUFFERED_ROWS);
      if (!alive) {
        void api.logs.unsubscribe(subscriptionId).catch(() => {});
        return;
      }
      if (!Array.isArray(batch)) throw new Error('LOG_SNAPSHOT_INVALID');
      setLogStreamReady(true);
      if (epoch !== logReadEpoch.current) return;
      const snapshot: LogRow[] = batch.slice(-MAX_BUFFERED_ROWS);
      const top = maxLogId(snapshot);
      if (top !== null && top > lastIdRef.current) lastIdRef.current = top;
      if (followRef.current) {
        setLogs((prev) => mergeHydration(prev, snapshot, MAX_BUFFERED_ROWS));
      } else {
        const shownIds = new Set(logsRef.current.map((row) => row._id).filter((id) => typeof id === 'number'));
        const unseen = snapshot.filter((row) => typeof row._id !== 'number' || !shownIds.has(row._id));
        pendingRef.current = mergeHydration(pendingRef.current, unseen, MAX_BUFFERED_ROWS);
        setPendingCount(pendingRef.current.length);
      }
    })().catch((err) => {
      if (!alive) return;
      alive = false;
      console.error('[mobile-connections] log hydrate failed:', err);
      off?.();
      off = null;
      void api.logs.unsubscribe(subscriptionId).catch(() => {});
      setLogStreamReady(false);
      setLogStreamFailed(true);
    });

    return () => {
      alive = false;
      off?.();
      off = null;
      void api.logs.unsubscribe(subscriptionId).catch(() => {});
      setLogStreamReady(false);
    };
  }, [segment, dedupe, logStreamAttempt]);

  /* 非空查询走后端完整保留环；页面内存上限只约束 IPC / DOM。 */
  useEffect(() => {
    if (segment !== 'logs') return;
    const key = logSearchKey;
    if (pendingSearchRef.current?.key !== key) pendingSearchRef.current = null;
    if (hydratedSearchKeyRef.current !== key) hydratedSearchKeyRef.current = null;
    if (!logQuery) {
      setLogSnapshot(null);
      setLogSearchFailed(false);
      return;
    }
    if (!logStreamReady) return;
    setLogSearchFailed(false);
    let alive = true;
    const epoch = logReadEpoch.current;
    const timer = window.setTimeout(() => {
      void api.logs
        .search(logQuery, displayLevel, logSource, MAX_BUFFERED_ROWS)
        .then((batch) => {
          if (!alive || epoch !== logReadEpoch.current) return;
          if (!Array.isArray(batch)) throw new Error('LOG_SEARCH_SNAPSHOT_INVALID');
          const next = { key, rows: batch };
          if (!followRef.current && hydratedSearchKeyRef.current === key) {
            pendingSearchRef.current = mergeSearchSnapshot(pendingSearchRef.current, next, MAX_BUFFERED_ROWS);
          } else {
            hydratedSearchKeyRef.current = key;
            setLogSnapshot((previous) => mergeSearchSnapshot(previous, next, MAX_BUFFERED_ROWS));
          }
          setLogSearchFailed(false);
        })
        .catch((err) => {
          if (!alive || epoch !== logReadEpoch.current) return;
          console.error('[mobile-connections] log search failed:', err);
          setLogSearchFailed(true);
        });
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [segment, logSearchKey, logQuery, displayLevel, logSource, logStreamReady, logStreamAttempt]);

  useEffect(() => {
    if (segment !== 'logs') return;
    let alive = true;
    api.logs
      .diagnosticState()
      .then((enabled) => {
        if (alive) setDiagnosticMode(enabled);
      })
      .catch(() => {
        if (alive) setDiagnosticMode(false);
      });
    return () => {
      alive = false;
    };
  }, [segment]);

  const refreshRuntimeLevel = useCallback(async () => {
    const seq = ++runtimeSeqRef.current;
    try {
      const next = await api.logs.runtimeLevel();
      if (runtimeMountedRef.current && seq === runtimeSeqRef.current) setRuntimeLevel(next);
    } catch {
      /* 读不到就保持上一份可自证状态，**不编一个级别**（`runtime-level.ts` 头注那条不变量）。 */
    }
  }, []);

  useEffect(() => {
    if (segment !== 'logs') return;
    runtimeMountedRef.current = true;
    void refreshRuntimeLevel();
    const timer = window.setInterval(() => void refreshRuntimeLevel(), RUNTIME_LEVEL_POLL_MS);
    const offLifecycle = api.proxy.onLifecycle(() => void refreshRuntimeLevel());
    return () => {
      runtimeMountedRef.current = false;
      runtimeSeqRef.current += 1;
      window.clearInterval(timer);
      offLifecycle();
    };
  }, [segment, refreshRuntimeLevel]);

  const runtimeView = runtimeLevelView(runtimeLevel, level, diskConfig?.logLevel ?? null);
  /* 写成三元而非拼键：拼出来的键会被 i18n 的死键判据判成「声明了但没人用」。 */
  const coreLevelHint =
    runtimeView.kind === 'known' && runtimeView.drift === 'unsaved'
      ? tr('logs.coreLevelDriftUnsaved')
      : runtimeView.kind === 'known' && runtimeView.drift === 'mismatch'
        ? tr('logs.coreLevelDriftMismatch')
        : tr('logs.coreLevelHint');
  const coreLevelNotice =
    runtimeView.kind === 'known' && runtimeView.drift
      ? tr('logs.coreLevelPending', { level: runtimeView.level.toUpperCase() })
      : runtimeView.kind === 'unavailable'
        ? tr('logs.coreLevelUnavailable')
        : null;

  const visibleLogs = useMemo(() => {
    const rows = logQuery ? (logSnapshot?.key === logSearchKey ? logSnapshot.rows : []) : logs;
    return rows.filter((row) => matchesLog(row, threshold, logSource, logQuery));
  }, [logs, logQuery, logSnapshot, logSearchKey, logSource, threshold]);

  const logWindow = pageWindow(
    visibleLogs.length,
    follow ? Number.MAX_SAFE_INTEGER : logPage,
    LOG_PAGE_SIZE,
  );
  displayedLogPageRef.current = logWindow.page;

  const redacting = shouldRedactLogs(privacyMode, redactLogs);
  const logRows: LogRowVM[] = useMemo(
    () =>
      visibleLogs.slice(logWindow.start, logWindow.end).map((l, i) => ({
        key: String(l._id ?? `${l.timestamp}-${i}`),
        ts: fmtLogTs(l.timestamp),
        level: l.level,
        message: redacting ? redactSensitive(l.message) : l.message,
      })),
    [visibleLogs, logWindow.start, logWindow.end, redacting],
  );

  const scrollLogsToBottom = useCallback(() => {
    const el = logViewRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, []);

  const pauseFollow = useCallback(() => {
    followRef.current = false;
    setLogPage(displayedLogPageRef.current);
    setFollow(false);
  }, []);

  const hasLogRows = logRows.length > 0;
  useEffect(() => {
    if (segment === 'logs' && follow && hasLogRows) scrollLogsToBottom();
  }, [segment, logRows, follow, hasLogRows, scrollLogsToBottom]);
  useEffect(() => {
    const view = logViewRef.current;
    if (segment !== 'logs' || !hasLogRows || !view) return;
    const resize = new ResizeObserver(() => {
      if (followRef.current) scrollLogsToBottom();
    });
    resize.observe(view);
    return () => resize.disconnect();
  }, [segment, hasLogRows, scrollLogsToBottom]);

  /* 离底检测：只有**用户**滚动脱离底部才打断跟随。首次水合、字体重排、程序化吸底
     都会发 scroll，把它们算成用户意图 ⇒ 跟随会自己莫名其妙断掉。 */
  useEffect(() => {
    const el = logViewRef.current;
    if (segment !== 'logs' || !el) return;
    const mark = (): void => {
      lastUserScrollAtRef.current = performance.now();
    };
    const onKeyDown = (event: KeyboardEvent): void => {
      if (isUpwardLogScrollKey(event.key, event.shiftKey)) mark();
    };
    const onScroll = (): void => {
      if (
        shouldPauseLogFollow({
          follow: followRef.current,
          metrics: el,
          lastUserIntentAt: lastUserScrollAtRef.current,
          now: performance.now(),
        })
      ) {
        pauseFollow();
      }
    };
    el.addEventListener('wheel', mark, { passive: true });
    el.addEventListener('touchstart', mark, { passive: true });
    el.addEventListener('pointerdown', mark, { passive: true });
    el.addEventListener('keydown', onKeyDown);
    el.addEventListener('scroll', onScroll, { passive: true });
    return () => {
      el.removeEventListener('wheel', mark);
      el.removeEventListener('touchstart', mark);
      el.removeEventListener('pointerdown', mark);
      el.removeEventListener('keydown', onKeyDown);
      el.removeEventListener('scroll', onScroll);
    };
  }, [segment, pauseFollow]);

  const resumeFollow = useCallback(() => {
    const pendingSearch = pendingSearchRef.current;
    pendingSearchRef.current = null;
    if (pendingSearch?.key === logCriteriaRef.current.key) {
      setLogSnapshot((previous) => mergeSearchSnapshot(previous, pendingSearch, MAX_BUFFERED_ROWS));
    }
    if (pendingRef.current.length > 0) {
      const pending = pendingRef.current;
      pendingRef.current = [];
      setPendingCount(0);
      setLogs((prev) => {
        const merged = [...prev, ...pending];
        return merged.length > MAX_BUFFERED_ROWS ? merged.slice(-MAX_BUFFERED_ROWS) : merged;
      });
    }
    followRef.current = true;
    setFollow(true);
    scrollLogsToBottom();
  }, [scrollLogsToBottom]);

  /* ═══════════ 列表派生：检索 → 排序 → 分页 ═══════════ */

  const listRows = segment === 'closed' ? closedRows : activeRows;
  const query = search.trim().toLowerCase();
  const filteredRows = useMemo(
    () => sortConnRows(filterByExactRule(listRows, segment === 'active' ? exactRule : null).filter((row) => matchConnRow(row, query)), sort, clock),
    [listRows, segment, exactRule, query, sort, clock],
  );
  const [listWindow, setPage] = useConnectionPage(filteredRows.length, segment, query, sort, exactRule?.key);
  const visibleRows = filteredRows.slice(listWindow.start, listWindow.end);

  /* 🔴 登记条件挂在**交给视图渲染的那批行**上，不是「`expandedId` 非空」。
     `expandedId` 是屏级 state，与「这一行现在还画不画得出来」完全解耦：连接结束会被下一帧
     从 `activeRows` 里移走、翻页会让它滑出窗口 —— 两种都是常态。那时屏上没有任何一行是展开的，
     而层还在表上 ⇒ 按返回「关」掉一个看不见的东西：用户看到的是**返回键没反应**，
     比接线之前的「按一下退出」更糟，正是本批要挡的那种新缺陷。
     另外八处登记都不需要这一步：弹层的层住在弹层组件里（卸载即退订），批选态与二级页是
     「state 真 ⇒ UI 必在场」，只有这一处能指向一个不在场的目标。
     行内面板（`ConnectionsView` 的 `ActionSheet`）登记得比它晚 ⇒ LIFO 先关面板、再收行。 */
  const detailLayer = useDismissableLayer(
    !privacyMode && expandedId !== null && visibleRows.some((row) => row.id === expandedId),
    collapseRow,
  );

  useEffect(() => {
    if (privacyMode) collapseRow();
  }, [privacyMode, collapseRow]);

  useEffect(() => {
    setExpandedId(null);
  }, [segment, exactRule, query, sort]);

  useEffect(() => {
    setSort(null);
    dismissConnectionDock.current = null;
    setSheet(null);
    /* 换段即清失败回显：一条「关闭连接失败」挂在日志段的页头下面，指的是一颗现在看不见的按钮 ——
       那不是回显，是噪声。回显的寿命等于「用户还看得见那颗控件」。 */
    setWriteErrors({});
  }, [segment]);

  /* ═══════════ 写操作（全部经 runWrite）═══════════ */

  const closeFailKey = 'connections.closeFailed';

  const onCloseRow = useCallback(
    (id: string) => {
      if (isObservedIosVpn(useAppStore.getState().proxyStatus)) return;
      const feed = activeFeedRef.current;
      const snapshot = activeRows;
      const generation = feed.sync.generation;
      // 乐观移除 + 入抑制集：detail 流按 1s 合并，请求发出时可能已有一帧在途，
      // 那帧仍会更新这条连接 ⇒ 行「关掉又冒回来」。
      feed.closing.add(id);
      setActiveRows((prev) => prev.filter((r) => r.id !== id));
      void runWrite(`row:${id}`, closeFailKey, async () => {
        const res = await api.connections.close(id).catch(() => null);
        if (res?.ok) return true;
        if (!isObservedIosVpn(useAppStore.getState().proxyStatus) && feed.sync.generation === generation) {
          setActiveRows((rows) => restoreFailedClosingRows(feed, rows, snapshot, [id]));
        }
        return false;
      });
    },
    [activeRows, runWrite],
  );

  const onCloseAll = useCallback(() => {
    if (isObservedIosVpn(useAppStore.getState().proxyStatus)) return;
    const ids = activeRows.map((r) => r.id);
    const feed = activeFeedRef.current;
    const snapshot = activeRows;
    const generation = feed.sync.generation;
    // fan-out **之前**批量入抑制集：请求在飞期间就可能有增量帧回来。
    for (const id of ids) feed.closing.add(id);
    void runWrite('screen', closeFailKey, async () => {
      const res = await api.connections.closeAll().catch(() => null);
      if (res?.ok) return true;
      if (!isObservedIosVpn(useAppStore.getState().proxyStatus) && feed.sync.generation === generation) {
        setActiveRows((rows) => restoreFailedClosingRows(feed, rows, snapshot, ids));
      }
      return false;
    });
  }, [activeRows, runWrite]);

  const onCloseFiltered = useCallback(() => {
    if (isObservedIosVpn(useAppStore.getState().proxyStatus)) return;
    // 射程是**筛选命中的全部**，不是当前页：分页只改 DOM 行数，不得把动作偷偷降级。
    const ids = filteredRows.map((r) => r.id);
    const feed = activeFeedRef.current;
    const snapshot = activeRows;
    const generation = feed.sync.generation;
    for (const id of ids) feed.closing.add(id);
    void runWrite('screen', closeFailKey, async () => {
      const results = await Promise.all(ids.map((id) => api.connections.close(id).catch(() => null)));
      if (results.every((r) => r?.ok)) return true;
      // **只放回失败的那几条**，成功的继续被抑制到删除增量追上为止，否则整批一起闪回。
      const failedIds = ids.filter((_, index) => !results[index]?.ok);
      if (!isObservedIosVpn(useAppStore.getState().proxyStatus) && feed.sync.generation === generation) {
        setActiveRows((rows) => restoreFailedClosingRows(feed, rows, snapshot, failedIds));
      }
      return false;
    });
  }, [filteredRows, activeRows, runWrite]);

  const onClearClosed = useCallback(() => {
    if (isObservedIosVpn(useAppStore.getState().proxyStatus)) return;
    void runWrite('screen', 'connections.clearClosedFailed', async () => {
      const snapshot = await api.stats.clearClosed();
      if (isObservedIosVpn(useAppStore.getState().proxyStatus)) return true;
      resetClosedFeed(closedFeedRef.current);
      setClosedRows([]);
      setClosedLoaded(true);
      return snapshot.connections.length === 0;
    });
  }, [runWrite]);

  const onClearLogs = useCallback(() => {
    void runWrite('screen', 'logs.clearFailed', async () => {
      logReadEpoch.current += 1;
      const boundary = await api.logs.clear();
      retainAfterClear([], boundary); // Validate before changing visible state.
      logReadEpoch.current += 1;
      lastIdRef.current = Math.max(lastIdRef.current, boundary - 1);
      setLogs(previous => retainAfterClear(previous, boundary));
      setLogSnapshot(previous => previous ? { ...previous, rows: retainAfterClear(previous.rows, boundary) } : null);
      const pendingSearch = pendingSearchRef.current;
      if (pendingSearch) pendingSearch.rows = retainAfterClear(pendingSearch.rows, boundary);
      pendingRef.current = retainAfterClear(pendingRef.current, boundary);
      setPendingCount(pendingRef.current.length);
      return true;
    });
  }, [runWrite]);

  const onToggleDiagnostic = useCallback(() => {
    if (diagnosticBusy) return;
    setDiagnosticBusy(true);
    void runWrite('screen', 'logs.diagnosticFailed', async () => {
      const enabled = await api.logs.setDiagnostic(!(diagnosticMode ?? false));
      setDiagnosticMode(enabled);
      toast.success(trRef.current(enabled ? 'logs.diagnosticEnabled' : 'logs.diagnosticDisabled'));
      return true;
    }).finally(() => setDiagnosticBusy(false));
  }, [diagnosticBusy, diagnosticMode, runWrite]);

  /* ═══════════ W26 前遗留的无界 `singbox.log`（归档 / 删除）═══════════ */

  /**
   * 只读探测结果。`null` = 还没问过；`exists:false` = 问过了、没有这个文件。
   *
   * 两者必须分开：`null` 时不画提示（不能凭「还没问到」就说「没有旧日志」），而 `exists:false`
   * 是一个**已知**答案。桌面同一条腿同样是先 `legacyInfo()` 再决定要不要画那块提示
   * （`LogsScreen.tsx` 的 `legacyLog` state）。
   */
  const [legacyLog, setLegacyLog] = useState<{ exists: boolean; bytes: number } | null>(null);

  useEffect(() => {
    if (segment !== 'logs') return;
    let alive = true;
    void api.logs
      .legacyInfo()
      .then((info) => {
        if (alive) setLegacyLog({ exists: info.exists, bytes: info.bytes });
      })
      .catch((err) => {
        /* 读不到就**保持 `null`**（不画提示），不编一个「没有旧日志」的答案：那会把一块 1.4 GB
           的历史资产说成不存在。失败没有可归因的控件（不是用户按出来的），故只留 console。 */
        console.error('[mobile-connections] read legacy log info failed:', err);
      });
    return () => {
      alive = false;
    };
  }, [segment]);

  const onArchiveLegacy = useCallback(() => {
    void runWrite(LEGACY_WRITE_KEY, 'logs.archiveLegacyFailed', async () => {
      const res = await api.logs.archiveLegacy();
      /* 用户在系统保存器里自己按了取消 —— **不是失败**，什么都不说（同两条导出腿）。 */
      if (res.error === 'cancelled') return true;
      if (!res.success) return false;
      setLegacyLog((cur) => (cur === null ? cur : { ...cur, exists: false, bytes: 0 }));
      if (res.archived) toast.success(trRef.current('logs.archiveLegacyDone'));
      return true;
    });
  }, [runWrite]);

  /**
   * 删除那份旧日志。
   *
   * 二次确认走**表单宿主的 `confirm` 层**（`forms/form-store.ts`），不走本屏其余四颗破坏性动作
   * 用的原地 `confirmTwice`，也**绝不**用 `window.confirm`：
   *  · `window.confirm` 被 tauri-plugin-dialog 的 init 脚本覆写成 `plugin:dialog|confirm`，
   *    ACL 漏授时整条腿抛 rejection，用户看到的是「操作失败」而不是一个确认框；
   *  · 这一颗与那四颗的差别是**不可逆且不可重来**：删掉的是用户的历史资产，不是一批可以再攒出来的
   *    连接或日志缓冲。原地「再点一次」在拇指底下只差 40 ms，而一层写明「删的是哪一个、删了会怎样」
   *    的面板才配得上这个后果。`ConfirmPanel` 的头注写的正是这条分工。
   *
   * `onConfirm` 自行关闭那一层（`MobileConfirmPayload` 的既定语义）。
   */
  const onDeleteLegacy = useCallback(() => {
    const size = legacyLog === null ? '' : fmtBytes(legacyLog.bytes);
    const instanceId = openMobileForm({
      kind: 'confirm',
      payload: {
        title: (tr) => tr('logs.deleteLegacy'),
        message: (tr) => tr('logs.legacyDeleteConfirm', { size }),
        confirmLabel: (tr) => tr('common.delete'),
        danger: true,
        onConfirm: () => {
          finishSheetCommand(() => {
            closeMobileForm(instanceId);
            void runWrite(LEGACY_WRITE_KEY, 'logs.deleteLegacyFailed', async () => {
              const res = await api.logs.deleteLegacy();
              setLegacyLog((cur) => (cur === null ? cur : { ...cur, exists: false, bytes: 0 }));
              if (res.deleted) toast.success(trRef.current('logs.deleteLegacyDone'));
              return true;
            });
          });
        },
      },
    });
  }, [finishSheetCommand, legacyLog, runWrite]);

  /** 旧日志仍在时持续提醒；操作完成后由短 Toast 回执。 */
  const legacyNotice = useMemo((): { tone: 'warn'; text: string } | null => {
    if (legacyLog === null || !legacyLog.exists) return null;
    return {
      tone: 'warn',
      text: tr('logs.legacyNotice', { size: fmtBytes(legacyLog.bytes) }),
    };
  }, [legacyLog, tr]);

  const [exportBusy, setExportBusy] = useState<'report' | 'logs' | null>(null);
  const exportInFlight = useRef(false);
  const [copyBusy, setCopyBusy] = useState(false);
  const copyInFlight = useRef(false);

  /*
   * 两种导出（诊断报告 / 纯日志）。保存框开在 Rust 侧；回来的 `filePath` 桌面是路径、
   * Android 是 `content://…`（W-18 起 SAF 目标不再被后端吃成「用户取消了」）。
   *
   * `error === 'cancelled'` 是用户自己在系统保存器里按了取消 —— **不是失败**，什么都不说。
   *
   * 🔴 两条腿刻意**各写一遍**，不抽成一个吃回调的 `runExport`：本屏的唯一写出口判据
   * （`connections-screen.test.tsx` ⑧）要求写调用落在 `runWrite(` 的**实参区间**内，
   * 而把 `api.*.export()` 挪进外层包装的回调里，它就落到区间外了 —— 那正是那道门要抓的形态。
   * 省六行换一条绕过唯一出口的路，不划算。
   */
  const onExportReport = useCallback(() => {
    if (exportInFlight.current) return;
    exportInFlight.current = true;
    setExportBusy('report');
    void runWrite('export:report', 'logs.exportDiagFailed', async () => {
      const res = await api.diagnostic.export();
      if (res.error === 'cancelled') return true;
      if (!res.success) return false;
      const done = res.shared ? 'mobileActions.shareOpened' : 'logs.exportDiagDone';
      toast.success(trRef.current(done));
      return true;
    }, 'toast').finally(() => { exportInFlight.current = false; setExportBusy(null); });
  }, [runWrite]);

  const onExportLogs = useCallback(() => {
    if (exportInFlight.current) return;
    exportInFlight.current = true;
    setExportBusy('logs');
    void runWrite('export:logs', 'logs.exportFailed', async () => {
      const res = await api.logs.export();
      if (res.error === 'cancelled') return true;
      if (!res.success) return false;
      toast.success(trRef.current('logs.exportDone'));
      return true;
    }, 'toast').finally(() => { exportInFlight.current = false; setExportBusy(null); });
  }, [runWrite]);

  const onCopyLogs = useCallback(() => {
    if (copyInFlight.current) return;
    copyInFlight.current = true;
    setCopyBusy(true);
    const text = visibleLogs
      .map(
        (l) =>
          `[${fmtLogTs(l.timestamp)}] ${l.level.toUpperCase()}: ${
            redacting ? redactSensitive(l.message) : l.message
          }`,
      )
      .join('\n');
    void runWrite('screen', 'common.copyFail', async () => {
      await navigator.clipboard.writeText(text);
      toast.success(trRef.current('connections.copied'));
      return true;
    }, 'toast').finally(() => { copyInFlight.current = false; setCopyBusy(false); });
  }, [visibleLogs, redacting, runWrite]);

  const onCopyText = useCallback(
    (key: string, text: string) => {
      if (copyInFlight.current) return;
      copyInFlight.current = true;
      setCopyBusy(true);
      void runWrite(key, 'common.copyFail', async () => {
        await navigator.clipboard.writeText(text);
        toast.success(trRef.current('connections.copied'));
        return true;
      }, 'toast').finally(() => { copyInFlight.current = false; setCopyBusy(false); });
    },
    [runWrite],
  );

  // The unified Operations sheet remains open while selecting Level and Source.
  const levelWriteInFlight = useRef(false);
  const [levelBusy, setLevelBusy] = useState(false);
  const onLevelChange = useCallback(
    async (next: LogLevel) => {
      if (!diskConfig || diagnosticMode === true || next === displayLevel || levelWriteInFlight.current) return;
      levelWriteInFlight.current = true;
      setLevelBusy(true);
      try {
        // 共用配置事务负责保存和运行核回执。
        if (editRoute('logLevel', stagingEnabled) === 'staged') {
          await submitEdit({
            id: 'setting:logLevel',
            kind: 'setting',
            label: `${trRef.current('logs.currentLevel')} ${next}`,
            entityPath: ['logLevel'],
            nextValue: next,
          });
          return;
        }
        await runWrite('screen', 'mobileConnections.logs.levelSaveFailed', async () => {
          const canAnnounce = configWriteFeedback();
          await saveConfig({ logLevel: next });
          if (canAnnounce()) toast.success(trRef.current('home.pendingSavedLogLevel', { level: next.toUpperCase() }));
          return true;
        });
      } finally {
        levelWriteInFlight.current = false;
        setLevelBusy(false);
      }
    },
    [diskConfig, diagnosticMode, displayLevel, stagingEnabled, submitEdit, saveConfig, runWrite],
  );

  /* ═══════════ 把连接对象写进规则（桌面 `RuleSubjectMenuItems.tsx` 那两颗）═══════════ */

  /**
   * 展示面取 effective：暂存中新建 / 编辑过的规则也必须能当追加目标，否则「刚加的规则挑不到」
   * （逐字同桌面 `RulePickDialog` 那一行的理由）。
   */
  const rules = useEffectiveRules();

  /**
   * 追加进已有规则 —— 与桌面 `RuleSubjectMenuItems#append` 同一条腿，判据全部来自 `rule-append.ts`
   * （`appendSubjectToRule` 返回**整条** Rule，`{...base}` 起底 + 镜像同步 ⇒ 幂等整体替换）。
   *
   * 桌面那份住在一个 `.tsx` 组件里（渲染 `.ctx-i` 菜单按钮，外观落桌面层叠链），复用不了组件；
   * 复用的是它下面那整层纯函数。
   */
  const onAppendToRule = useCallback(
    async (subject: RuleSubject, target: RuleAppendTarget): Promise<RuleActionStatus> => {
      const fail: RuleActionStatus = { kind: 'alert', text: trRef.current('rules.appendFail') };
      const state = useAppStore.getState();
      if (state.privacyMode || isObservedIosVpn(state.proxyStatus)) return fail;
      const { base, next } = prepareRuleAppend(target, subject);
      if (!next) return fail;
      const label = next.remarks?.trim() || trRef.current(ruleTypeNameKey(next.type));
      const admission = { pending: false };
      const ok = await runWrite('screen', 'rules.appendFail', async () => {
        const stagingEnabled = getStagingActive();
        if (editRoute('trafficRules', stagingEnabled) === 'staged') {
          const outcome = await submitEdit({
            id: `rule:${next.id}`,
            kind: 'rule',
            label: `${trRef.current('rules.editTitle')} ${label}`,
            entityPath: ['trafficRules', next.id],
            nextValue: next,
          });
          admission.pending = outcome === 'manual';
          return outcome !== 'ignored';
        }
        await api.rules.update(next, 'route', base);
        await loadConfig(true);
        return true;
      });
      if (!ok) return fail;
      return { kind: admission.pending ? 'staged' : 'added', text: admission.pending
        ? trRef.current('home.pendingGroupStaged')
        : trRef.current('rules.appendedBadge') };
    },
    [submitEdit, runWrite, loadConfig],
  );

  const onRemoveFromRule = useCallback(
    async (subject: RuleSubject, target: RuleRemovalTarget, label: string): Promise<RuleActionStatus> => {
      const result = await submitRuleRemoval(target, subject, label);
      if (result.kind === 'blocked') return {
        kind: 'alert', text: trRef.current(result.reason === 'lastValue' ? 'rules.removeLastValue' : 'rules.removeRuleConflict'),
      };
      if (result.kind === 'failed' || (result.kind === 'staged' && result.disposition === 'ignored')) {
        return { kind: 'alert', text: trRef.current('rules.removeFromRuleFail') };
      }
      const pending = result.kind === 'staged' && result.disposition === 'manual';
      return { kind: pending ? 'staged' : 'removed', text: pending
        ? trRef.current('home.pendingGroupStaged')
        : trRef.current('rules.removeFromRuleDone', { value: subject.value, rule: label }) };
    },
    [],
  );

  /* ═══════════ 面板（屏头溢出 / 行菜单 / 排序 / 日志筛选 / 导出 / 规则）═══════════ */

  const overflowItems = useMemo((): Array<SheetItem | 'separator'> => {
    if (segment === 'overview') return [];
    if (segment === 'active') {
      const items: Array<SheetItem | 'separator'> = [
        {
          id: 'pause',
          label: paused ? tr('connections.resume') : tr('connections.pause'),
          // 桌面把「暂停到底冻的是什么」留给了实现注释；触屏这边它是常驻的第二行。
          description: tr('mobileConnections.pauseNote'),
          onSelect: () => finishSheetCommand(() => setPaused((p) => !p)),
        },
        {
          id: 'sort',
          label: tr('mobileConnections.sort'),
          description: tr('mobileConnections.sortNote'),
          submenu: true,
          onSelect: () => setSheet('sort'),
        },
        'separator',
        {
          id: 'close-filtered',
          label: armed === CLOSE_FILTERED_KEY
            ? tr('connections.confirm')
            : tr('connections.closeFiltered', { n: filteredRows.length }),
          description: tr('connections.closeFilteredTitle'),
          danger: true,
          confirming: armed === CLOSE_FILTERED_KEY,
          // 桌面只在「搜索命中非空」时才显示这颗；这里在场并置灰 + 给理由（IA §3.3 第 2 条）。
          disabled: readOnly || (query === '' && exactRule === null) || filteredRows.length === 0,
          onSelect: () => confirmTwice(CLOSE_FILTERED_KEY, () => finishSheetCommand(onCloseFiltered)),
        },
        {
          id: 'close-all',
          label: armed === CLOSE_ALL_KEY ? tr('connections.confirm') : tr('connections.closeAll'),
          description: tr('connections.closeAllTitle'),
          danger: true,
          confirming: armed === CLOSE_ALL_KEY,
          disabled: readOnly || activeRows.length === 0,
          onSelect: () => confirmTwice(CLOSE_ALL_KEY, () => finishSheetCommand(onCloseAll)),
        },
      ];
      return items;
    }
    if (segment === 'closed') {
      return [
        {
          id: 'sort',
          label: tr('mobileConnections.sort'),
          description: tr('mobileConnections.sortNote'),
          submenu: true,
          onSelect: () => setSheet('sort'),
        },
        'separator',
        {
          id: 'clear-closed',
          label:
            armed === CLEAR_CLOSED_KEY
              ? tr('connections.confirmClearClosed')
              : tr('connections.clearClosed'),
          description: tr('connections.clearClosedTitle'),
          danger: true,
          confirming: armed === CLEAR_CLOSED_KEY,
          disabled: readOnly || closedRows.length === 0,
          onSelect: () => confirmTwice(CLEAR_CLOSED_KEY, () => finishSheetCommand(onClearClosed)),
        },
      ];
    }
    return [{ id: 'logs-actions', label: tr('mobileConnections.actions') }];
  }, [
    segment, paused, armed, query, exactRule, filteredRows.length, activeRows.length, closedRows.length,
    readOnly, tr, confirmTwice, finishSheetCommand, onCloseFiltered, onCloseAll, onClearClosed,
  ]);

  const sheetVM = useMemo((): SheetVM | null => {
    if (sheet === null) return null;
    const screenError = writeErrors['screen'];
    if (sheet === 'overflow' || sheet === 'dock-overflow') {
      if (segment === 'logs') {
        return {
          title: tr('mobileConnections.actions'),
          resetKey: 'log-actions',
          items: [],
          error: screenError,
          initialFocus: '[data-log-actions] [role="tab"][aria-selected="true"]',
          content: (
            <LogActions
              t={tr}
              level={displayLevel}
              source={logSource}
              levelBusy={levelBusy}
              levelDisabled={!diskConfig || diagnosticMode === true}
              levelHint={levelBusy ? tr('common.saving')
                : !diskConfig ? tr('common.loading')
                  : diagnosticMode === true ? tr('logs.diagnosticTipOn') : tr('logs.levelCaption')}
              onLevel={(next) => { void onLevelChange(next); }}
              onSource={setLogSource}
              follow={{
                id: 'follow', label: tr('logs.follow'),
                description: follow ? tr('logs.followTipOn') : tr('logs.followTipOff'),
                selected: follow, icon: <LogActionIcon kind="follow" aria-hidden="true" />,
                onSelect: follow ? pauseFollow : resumeFollow,
              }}
              diagnostics={[
                {
                  id: 'diagnostic', label: tr('logs.diagnosticMode'), selected: diagnosticMode === true,
                  description: diagnosticMode === null ? tr('common.loading')
                    : tr(diagnosticMode ? 'logs.diagnosticTipOn' : 'logs.diagnosticTipOff'),
                  disabled: diagnosticMode === null || diagnosticBusy, busy: diagnosticBusy,
                  icon: <LogActionIcon kind="diagnostic" aria-hidden="true" />,
                  onSelect: onToggleDiagnostic,
                },
                {
                  id: 'redact', label: tr('logs.redact'),
                  description: privacyMode ? tr('logs.privacyNote') : undefined,
                  accessibleDescription: !privacyMode ? tr('logs.redactTip') : undefined,
                  selected: shouldRedactLogs(privacyMode, redactLogs), disabled: privacyMode,
                  icon: <LogActionIcon kind="redact" aria-hidden="true" />,
                  onSelect: toggleRedactLogs,
                },
              ]}
              outputStatus={exportBusy ? tr('mobileActions.preparing') : undefined}
              output={[
                {
                  id: 'copy', label: tr('mobileActions.copyLogs'),
                  description: tr(visibleLogs.length === 0 ? 'mobileConnections.logs.emptyTitle' : 'logs.copyTip'),
                  disabled: visibleLogs.length === 0 || copyBusy, busy: copyBusy,
                  icon: <LogActionIcon kind="copy" aria-hidden="true" />,
                  onSelect: () => finishSheetCommand(onCopyLogs),
                },
                // Both original paths still open the native file picker; the
                // Android SAF URI write is still handled by picked_file.rs.
                {
                  id: 'export-report', label: tr('mobileActions.report'),
                  description: tr('mobileActions.reportHint'),
                  disabled: exportBusy !== null, busy: exportBusy === 'report',
                  icon: <LogActionIcon kind="export" aria-hidden="true" />,
                  onSelect: () => finishSheetCommand(onExportReport),
                },
                {
                  id: 'export-logs', label: tr('mobileActions.saveLogs'),
                  description: tr('logs.exportLogsOnlyDesc'),
                  disabled: exportBusy !== null, busy: exportBusy === 'logs',
                  icon: <NavLogsIcon aria-hidden="true" />,
                  onSelect: () => finishSheetCommand(onExportLogs),
                },
              ]}
              clear={{
                id: 'clear', label: tr(armed === LOGS_CLEAR_KEY ? 'logs.clearConfirm' : 'logs.clear'),
                description: tr('logs.clearTip'), danger: true, confirming: armed === LOGS_CLEAR_KEY,
                disabled: logs.length === 0 && pendingCount === 0 && visibleLogs.length === 0,
                icon: <LogActionIcon kind="clear" aria-hidden="true" />,
                onSelect: () => confirmTwice(LOGS_CLEAR_KEY, () => finishSheetCommand(onClearLogs)),
              }}
              legacy={legacyLog?.exists === true ? [
                {
                  id: 'archive-legacy', label: tr('logs.archiveLegacy'), description: tr('logs.legacyTitle'),
                  icon: <ResourceDownloadIcon aria-hidden="true" />,
                  onSelect: () => finishSheetCommand(onArchiveLegacy),
                },
                {
                  id: 'delete-legacy', label: tr('logs.deleteLegacy'), danger: true,
                  icon: <LogActionIcon kind="legacy-delete" aria-hidden="true" />,
                  onSelect: () => finishSheetCommand(onDeleteLegacy),
                },
              ] : []}
            />
          ),
        };
      }
      return {
        title: tr(sheet === 'dock-overflow' ? 'mobileConnections.actions' : 'mobileConnections.more'),
        items: sheet === 'dock-overflow'
          ? overflowItems.filter((item, index) => {
              if (item !== 'separator') return item.id !== 'sort';
              const previous = overflowItems[index - 1];
              return previous !== undefined && previous !== 'separator' && previous.id !== 'sort';
            })
          : overflowItems,
        error: screenError,
      };
    }
    if (sheet === 'sort' || sheet === 'dock-sort') {
      const keys = segment === 'closed' ? CLOSED_SORT_KEYS : ACTIVE_SORT_KEYS;
      return {
        title: tr('mobileConnections.sort'),
        body: tr('mobileConnections.sortNote'),
        items: keys.map((key) => ({
          id: key,
          label: tr(sortLabelKey(key)),
          description:
            sort?.key === key
              ? tr(sort.dir > 0 ? 'mobileConnections.sortAsc' : 'mobileConnections.sortDesc')
              : undefined,
          selected: sort?.key === key,
          onSelect: () => finishSheetCommand(() => setSort((cur) => cycleSortState(cur, key))),
        })),
      };
    }
    const row = listRows.find((r) => r.id === sheet.row);
    if (!row) return null;
    const reserveConnectionEditorReturn = () => {
      const { launcher } = sheet;
      // The connection may end while editing. Keep the current segment as a
      // fallback without resetting its list or scroll position.
      const selectedTab = launcher.closest('[data-conn-scope]')?.querySelector<HTMLElement>(
        '.mc-filter-row [role="tab"][aria-selected="true"]',
      );
      reserveSheetFocusReturn(launcher, selectedTab ?? undefined);
    };
    const subjects: ConnectionActionSubject[] = subjectsOf(row).map((subject) => {
      const label = tr(`connections.ruleSubjects.${subject.kind}`);
      const saved = diskConfig?.trafficRules;
      const exactByRule = new Map<string, RuleRemovalTarget[]>();
      const pendingRemovals = new Map<string, RuleRemovalTarget>();
      const ruleIds = new Set(rules.map(rule => rule.id));
      if (!readOnly) {
        for (const target of ruleRemovalTargets(rules, subject)) {
          const group = exactByRule.get(target.ruleId) ?? [];
          group.push(target);
          exactByRule.set(target.ruleId, group);
        }
        // Effective config includes local drafts; disk still contains the
        // subject until a manually staged removal is accepted.
        for (const target of ruleRemovalTargets(saved ?? [], subject)) {
          if (ruleIds.has(target.ruleId) && !exactByRule.has(target.ruleId)) pendingRemovals.set(target.ruleId, target);
        }
      }
      const existingOnDisk = saved && new Set(ruleAppendTargets(saved, subject)
        .filter((target) => target.block === 'contains').map((target) => `${target.ruleId}#${target.condIndex}`));
      const targets = readOnly ? [] : ruleAppendTargets(rules, subject).map((target) => {
        // A newly added condition uses its eventual index, so admission
        // replaces the action in the same row even when `condIndex` starts at -1.
        const index = target.condIndex < 0 && target.block === null
          ? ruleConditions(target.snapshot).filter(Boolean).length : target.condIndex;
        return {
          id: `${target.ruleId}#${index}`,
          ruleId: target.ruleId,
          snapshot: JSON.stringify(target.snapshot),
          label: target.remarks?.trim() || tr(ruleTypeNameKey(target.ruleType)),
          description: '',
          search: target.search,
          disabled: target.block !== null || pendingRemovals.has(target.ruleId),
          containsStatus: pendingRemovals.has(target.ruleId) ? 'staged' as const
            : target.block === 'contains' && existingOnDisk
              ? existingOnDisk.has(`${target.ruleId}#${target.condIndex}`) ? 'added' as const : 'staged' as const
              : undefined,
          onConfirm: () => onAppendToRule(subject, target),
        };
      });
      return {
        id: subject.kind,
        label,
        value: subject.value,
        copyLabel: tr('connections.copySubject', { type: label }),
        onCopy: () => onCopyText(`row:${row.id}`, subject.value),
        onNewRule: readOnly ? undefined : () => {
          const state = useAppStore.getState();
          if (state.privacyMode || isObservedIosVpn(state.proxyStatus)) return;
          reserveConnectionEditorReturn();
          setSheet(null);
          setLaunchedRuleForm(openMobileForm({
            kind: 'rule', preset: { type: subject.type, value: subject.value }, initialPlane: 'route',
          }));
        },
        targets,
        removalTargets: readOnly ? [] : rules.flatMap(rule => {
          const exact = exactByRule.get(rule.id);
          const pending = pendingRemovals.get(rule.id);
          const target = exact?.[0] ?? pending;
          if (!target) return [];
          const multiple = (exact?.length ?? 0) > 1;
          const needsEditor = multiple || target.block === 'lastValue';
          const label = rule.remarks?.trim() || tr(ruleTypeNameKey(target.type));
          return [{
            id: `remove:${rule.id}`,
            ruleId: rule.id,
            snapshot: target.snapshot,
            label,
            description: pending ? '' : multiple ? tr('rules.removeMultipleMatches')
              : target.block === 'lastValue' ? tr('rules.removeLastValue') : '',
            search: [label],
            disabled: false,
            ...(pending ? { removalPending: true } : needsEditor ? {
              onEdit: () => {
                const state = useAppStore.getState();
                if (state.privacyMode || isObservedIosVpn(state.proxyStatus)) return false;
                const current = effectiveCollection('trafficRules', state.rules, useStagedConfigStore.getState().entries);
                const matches = ruleRemovalTargets(current, subject).filter(next => next.ruleId === target.ruleId);
                if (matches[0]?.snapshot !== target.snapshot ||
                    (multiple ? matches.length <= 1 : matches[0].block !== 'lastValue')) return false;
                reserveConnectionEditorReturn();
                setSheet(null);
                openMobileForm({ kind: 'rule', ruleId: target.ruleId, initialPlane: 'route' });
                return true;
              },
            } : { onConfirm: () => onRemoveFromRule(subject, target, label) }),
          }];
        }),
      };
    });
    const items: Array<SheetItem | 'separator'> = [];
    if (segment === 'active' && !readOnly) {
      if (subjects.length > 0) items.push('separator');
      items.push({
        id: 'close',
        label: tr('connections.close'),
        danger: true,
        icon: <PowerOutlineIcon />,
        onSelect: () => {
          setSheet(null);
          onCloseRow(row.id);
        },
      });
    }
    return {
      title: tr('mobileConnections.actions'),
      resetKey: `connection-actions:${row.id}`,
      items,
      connectionActions: {
        subjects, copyBusy,
        subjectLabel: tr('connections.ruleSubject'),
        rulesLabel: tr('mobileConnections.addRule'),
        createLabel: tr('rules.addNew'),
        existingLabel: tr('rules.pickTitle'),
        unavailableLabel: tr('mobileConnections.rules.cannotAppend'),
        emptyLabel: tr('rules.pickEmpty'),
        searchLabel: tr('rules.pickSearchPh'),
        noMatchLabel: tr('rules.pickNoMatch'),
        confirmLabel: tr('common.add'),
        addedLabel: tr('rules.appendedBadge'),
        stagedLabel: tr('home.stagedOnlyBadge'),
        removeLabel: tr('rules.removeFromRule'),
        removeTargetsLabel: tr('rules.removableMatches'),
        removeEmptyLabel: tr('rules.removeRuleEmpty'),
        removeConfirmLabel: tr('rules.removeValueAction'),
        editRuleLabel: tr('rules.editTitle'),
        ruleChangedLabel: tr('rules.removeRuleConflict'),
      },
      error: writeErrors[`row:${row.id}`],
    };
  }, [
    sheet,
    segment,
    sort,
    overflowItems,
    finishSheetCommand,
    diskConfig,
    listRows,
    readOnly,
    rules,
    writeErrors,
    displayLevel, diagnosticMode, diagnosticBusy, logSource, exportBusy, levelBusy, diskConfig,
    follow, pauseFollow, resumeFollow, privacyMode, redactLogs, toggleRedactLogs, onToggleDiagnostic,
    armed, confirmTwice, logs.length, pendingCount, visibleLogs.length, onClearLogs, onCopyLogs,
    legacyLog, onArchiveLegacy, onDeleteLegacy,
    tr,
    onLevelChange,
    onCopyText,
    copyBusy,
    onCloseRow,
    onExportReport,
    onExportLogs,
    onAppendToRule,
    onRemoveFromRule,
  ]);

  const rowErrors = useMemo(() => {
    const out: Record<string, string> = {};
    for (const [key, text] of Object.entries(writeErrors)) {
      if (key.startsWith('row:')) out[key.slice('row:'.length)] = text;
    }
    return out;
  }, [writeErrors]);

  const onSearchChange = useCallback(
    (value: string) => {
      if (segment === 'logs') setLogSearch(value);
      else setSearch(value);
    },
    [segment],
  );

  return (
    <ConnectionsView
      t={tr}
      segment={segment}
      onSegment={(next) => {
        setSegment(next);
        if (next !== 'active') setExactRule(null);
      }}
      search={segment === 'logs' ? logSearch : search}
      exactRule={segment === 'active' ? exactRule : null}
      onClearExactRule={() => setExactRule(null)}
      onSearch={onSearchChange}
      overflow={overflowItems}
      onOverflow={(fromDock, dismiss) => {
        dismissConnectionDock.current = dismiss ?? null;
        setSheet(fromDock ? 'dock-overflow' : 'overflow');
      }}
      onDockSort={(dismiss) => {
        dismissConnectionDock.current = dismiss;
        setSheet('dock-sort');
      }}
      privacy={privacyMode}
      aggregateLoaded={aggregate !== null}
      topN={topN}
      onTopN={setTopN}
      hosts={hosts}
      outbounds={outbounds}
      rows={visibleRows}
      listTotal={filteredRows.length}
      listStatus={segment === 'closed' ? (closedLoaded ? 'loaded' : 'loading') : activeStatus}
      listWindow={listWindow}
      onListPage={setPage}
      clock={clock}
      expandedId={privacyMode ? null : expandedId}
      expandedLayer={detailLayer}
      onCollapseRow={collapseRow}
      onToggleRow={(id) => {
        if (!privacyMode) setExpandedId((cur) => (cur === id ? null : id));
      }}
      onRowMenu={(id, launcher) => setSheet({ row: id, launcher })}
      onCloseRow={readOnly ? undefined : onCloseRow}
      sort={sort}
      paused={paused}
      logRows={logRows}
      logTotal={visibleLogs.length}
      logWindow={logWindow}
      onLogPage={(next) => {
        followRef.current = false;
        setFollow(false);
        setLogPage(next);
      }}
      logPrivacyNote={privacyMode}
      logStreamReady={logStreamReady}
      logStreamFailed={logStreamFailed}
      logSearchFailed={logSearchFailed}
      onRetryLogs={() => setLogStreamAttempt((attempt) => attempt + 1)}
      legacyNotice={legacyNotice}
      coreLevelNotice={coreLevelNotice}
      coreLevelHint={coreLevelHint}
      follow={follow}
      pendingCount={pendingCount}
      onResumeFollow={resumeFollow}
      logViewRef={logViewRef}
      writeError={writeErrors['screen']}
      rowErrors={rowErrors}
      sheet={sheetVM}
      inPlaceRuleOpen={inPlaceRuleOpen}
      nativeSheetClose
      onCloseSheet={() => {
        dismissConnectionDock.current = null;
        if (sheet === 'overflow' || sheet === 'dock-overflow') resetConfirmation();
        setSheet(null);
      }}
      onBackSheet={sheet === 'sort' ? () => setSheet('overflow') : undefined}
    />
  );
}
