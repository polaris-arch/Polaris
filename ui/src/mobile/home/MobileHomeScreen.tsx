import { detectionRelativeTime } from '@/lib/relative-time';
import { hasBuiltinRuleRepairNotice } from '@/domain/builtin-rule-repair';
import { configWriteFeedback } from '@/store/config-write-feedback';
import { ruleRemovalTargets } from '@/domain/rule-removal';
import { prepareRuleAppend } from '@/lib/use-rule-append';
import { useQualifiedLatencies } from '../use-qualified-latencies';
import { measurementStartPermission } from '../MeasurementStartNotice';
import { useQuickConnect } from '../quick-connect';
import { LOCAL_NETWORK_DISMISS, LOCAL_NETWORK_SETTINGS, listenForLocalNetworkNotice, sendLocalNetworkAction } from '../local-network';
import { configuredExitId, iosMeasurementSession, isObservedIosVpn, matchesIosMeasurementEpoch, matchesObservedSession } from '@/domain/actual-exit';
import { unlockCooldownRemaining, useUnlockCooldown } from '@/hooks/use-unlock-cooldown';
import { SavedAutoSelectControls } from '@/mobile/SavedAutoSelectControls';
/**
 * 移动端「首页」的**接线层**：读 store、订阅事件流、发 IPC，把结果整形成 `view-model.ts` 的 props。
 * 呈现层（`HomeScreenView`）不认识 store，也不认识 `api` —— 这条分界是门能真渲染本屏的前提。
 *
 * 设计文档：`~/docs/polaris/design/polaris-mobile-screen-home-2026-09-04.md`。
 *
 * # 判据一律复用既有单一真值，本文件不新造一条
 *
 * 连接三态（`deriveTakeoverConnState`）、哨兵判定（`isDirectSelection` /
 * `isBlockSelection`）、延迟陈旧（`isLatencyStale`）、出口地区（`resolveExitRegion` /
 * `resolveExitNodeFlagCode`）、TS 出口警示（`deriveTsExitWarning`）、订阅生命周期
 * （`createTopicSubscription`）—— 全是桌面已有的腿。移动端另起一套，等于让同一份状态在两个客户端上
 * 得到两种解释。
 *
 * # 事件流：**桌面与 Android 共用同一份 relay 与同一批事件**
 *
 * 本屏订两个 topic：`stats`（流量图与诊断行）与 `detail`
 * （`ConnectionsDetailUpdate`，喂三张分析卡）。**不订 `aggregate`** —— 那是连接页 Top-N 排名专用，
 * 且它的 `count` 是**连接条数不是字节数**，按字节排名的卡一个都不能用它
 * （`data-contract.json#sources.connections-aggregate.traps`）。
 *
 * `detail` 是增量流，两条协议不变量必须由消费方兑现，漏一条就会把两份数据集合并：
 *  · `reset=true` 帧携带完整基线 ⇒ 整表替换；
 *  · `generation` 变了 ⇒ 前一代的一切作废（重连 / reset / 离线之后就是这样）；
 *    忽略 `generation` 的消费方会在一次重连之后把两个数据集混在一起。
 *
 * # 写失败必须可见（IA 裁定 #14）
 *
 * 所有写操作**必须**经 `runWrite` 这一个出口（`write-errors.ts` 的纯工厂），门对着源码逐个对拍。
 * 移动端没有 toast / 弹窗宿主，且本批不许往外壳里造 ⇒ 失败落成**贴着那颗控件**的行内红字。
 *
 * # 桌面屏只读不改
 *
 * 从 `components/screens/**` 引入的全部是 `.ts` 的纯函数 / 纯逻辑（`connection-state.ts`、
 * `format.ts`）。桌面 `.tsx` 一个都不引 —— 那是契约 A1 与节点屏那道门共同钉死的边界。
 */
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactElement, type RefObject } from 'react';
/* 本屏自己的样式面。外壳的 `mobile.css` 已定稿且不属本线射程，故另开一份并在
   `../mobile-entry.test.ts` 的契约 A1 允许集里登记 —— 那道门是**集合恰等**，
   多一份少一份都红，所以「加一份 CSS」必须是一次显式登记，不能悄悄进链路。 */
import './home.css';
import { useTranslation } from 'react-i18next';
import { api, IpcError, unlockApi } from '@/ipc';
import { manualNetworkContextMatches } from '@/contracts/manual-network-check';
import { manualSpeedTestCaps } from '@/domain/endpoint-routes';
import {
  ProxyErrorCode,
  type ConnectionsDetailUpdate,
  type ProxyMode,
  type ProxyModeType,
  type ProxyStatus,
  type Rule,
  type ServerConfig,
  type TrafficStatsUpdate,
} from '@/contracts/types';
import {
  getEffectiveConfig,
  iosObservedTailscaleByServer,
  observedTailscaleForNode,
  useAppStore,
  useEffectiveConfig,
  useEffectiveRules,
  useEffectiveServers,
} from '@/store/app-store';
import { MobileObservedTailnetDetails } from '../MobileMeshRouteEvidence';
import { isLatencyStale, useLatencyStore } from '@/store/use-latency-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { getStagingActive, useStagingActive } from '@/store/use-staging-active';
import {
  BLOCK_SERVER_ID,
  DIRECT_SERVER_ID,
  isBlockSelection,
  isDirectSelection,
} from '@/domain/direct-selection';
import { ruleConditions, ruleSubjectForValue, ruleTypeNameKey, type RuleSubject } from '@/domain/rules';
import {
  analyzeRuleCoverage,
  isShadowedTarget,
  matchAppendTargets,
  ruleAppendTargets,
  type RuleAppendTarget,
} from '@/components/dialogs/rule-append';
import { isReverseRegionRouting } from '@/domain/region-routing';
import { countryCodeToFlagAsset } from '@/domain/flag-assets';
import { getCountryCode } from '@/domain/flag-detect';
import { localizeRegion, resolveExitNodeFlagCode, resolveExitRegion } from '@/domain/exit-flag';
import { deriveTsExitWarning } from '@/domain/tailscale-exit-warning';
import { tsExitAction } from '../ts-exit-action';
import { useTailscaleLoginProgressStore } from '@/store/use-tailscale-login-progress-store';
import { createTopicSubscription } from '@/lib/topic-subscription';
import { withProxyStartClaim } from '@/lib/proxy-start-claim';
import { editRoute, stagedOnlyIds } from '@/lib/staged-config';
import { deriveTakeoverConnState } from '@/components/screens/home/connection-state';
import { configSaveErrorText } from '@/domain/action-error-text';
import type { ServiceId } from '@/contracts/unlock-detection';
import { UNLOCK_SERVICES, unlockBadgeSrc } from './unlock-services';
import { createRunWrite, iosVpnProfileRemovalFailure, withoutWriteError, writeErrorsFromProxyStatus, writeFailureText } from './write-errors';
import { EMPTY_TRAFFIC_BUFFER, pushIosTrafficHistory, pushTrafficStats, type TrafficBuffer } from './traffic-buffer';
import {
  applyDetail,
  compositionOf,
  EMPTY_ACTIVE_TABLE,
  filterByHostQuery,
  hostTopOf,
  ruleHitsOf,
  totalBytesOf,
  type ActiveTable,
} from './aggregate';
import { closeMobileForm, openMobileForm, useMobileFormStore } from '../forms/form-store';
import { protocolLabel } from '@/components/screens/nodes/nodes-logic';
import { HomeScreenView, ROUTING_KEY, RULE_ACTION_KEY } from './HomeScreenView';
import { useHomeSpeedTest } from './use-home-speed-test';
import { beginSwitchToast } from '@/components/screens/shared/switch-receipt-feedback';
import { toast } from '@/lib/error-handler';
import { navigateMobile } from '../navigate';
import { mobileCoreLifecycle } from '../mobile-power';
import type {
  AppendTargetVM,
  CoreLifecycle,
  HomeScreenViewProps,
  NodeIdentity,
  NodePickRow,
  RuleSubjectVM,
  RuleSubjectView,
  UnlockEntryVM,
  WriteErrors,
} from './view-model';

/** 协议显示名：与节点卡同一份（`nodes-logic#protocolLabel`），不在本屏另抄一张会漂的表。 */
const protocolLabelOf = (p: string | undefined): string => (p === undefined ? '' : protocolLabel(p));

const appendConditionKey = ({ ruleId, condIndex, type }: Pick<RuleAppendTarget, 'ruleId' | 'condIndex' | 'type'>) =>
  `${ruleId}#${condIndex}#${type}`;

function knownAppendContents(rules: readonly Rule[], subject: RuleSubject) {
  return new Set([
    ...ruleAppendTargets(rules, subject).filter((target) => target.block === 'contains').map(appendConditionKey),
    ...ruleRemovalTargets(rules, subject).map(appendConditionKey),
  ]);
}

/**
 * 移动端的接管方式：**恒为 TUN，不是一个可选项，也不读 `config.proxyModeType`**。
 *
 * 三档接管里另外两档（`systemProxy` / `manual`）全靠 `mixed-in` 本地代理入站，而
 * `crates/config-engine/src/builder/inbounds.rs` 在 `platform == "android"` 时不发它 ⇒
 * 那两档在 Android 上产出的配置**一个用户流量入站都没有**。配置里那个字段的默认值恰恰是
 * `systemProxy`（`user_config/app_config.rs`），所以**照读它反而是错的**：全新安装会拿到
 * 一个盘上写着 systemProxy、实际跑着 TUN 的配置，连接态判定会走进「系统代理未生效」那条
 * 移动端根本不存在的分支。故这里把平台事实写成常量，让读点自己说清楚它读的是平台不是配置。
 *
 * 配置生成侧（Android 无条件发 TUN 入站、不看 `proxy_mode_type`）由另一条线归口，本文件不碰。
 *
 * ⚠️ 连带结论，登记在此：`deriveTakeoverConnState` 的 `proxy-degraded`（「系统代理未生效」）
 * 这一态在移动端**结构上不可达** —— 那条分支的前提就是 `mode === 'systemProxy'`。呈现层仍照
 * 三态渲染，是因为 `TakeoverConnState` 是与桌面共用的契约类型：把它在这一屏收窄，等于让一个
 * 纯组件渲染不出自己入参类型允许的取值。它不是一颗控件，不会诱导用户去做任何事，只是永不出现。
 */
const MOBILE_TAKEOVER: ProxyModeType = 'tun';

/** 「上次检测」的相对时间。分钟级即可 —— 这张卡的时效性预期本就在十分钟量级。 */
function checkedLabel(t: (k: string, o?: Record<string, unknown>) => string, at: number | null): string | null {
  return at === null ? null : detectionRelativeTime(at, t);
}

export function MobileHomeScreen({ trafficHistory }: { trafficHistory?: RefObject<TrafficBuffer> }): ReactElement {
  const { t, i18n } = useTranslation();
  const [writeErrors, setWriteErrors] = useState<WriteErrors>({});
  const [iosPreviousOperationUnconfirmed, setIosPreviousOperationUnconfirmed] = useState(false);
  const [iosProfileRemovalPending, setIosProfileRemovalPending] = useState(false);
  const [removedIosProfileFrom, setRemovedIosProfileFrom] = useState<ProxyStatus | null>(null);
  const mounted = useRef(false);
  const routingIntent = useRef<{ mode: ProxyMode } | null>(null);
  const [manualCheckBusy, setManualCheckBusy] = useState(false);
  const checkRun = useRef({ generation: 0, busy: false, alive: true, backendRequested: false, requestId: null as string | null });
  const normalMainRequired = manualSpeedTestCaps(false).normalMainRequired === true;
  const runWrite = useMemo(() => createRunWrite(setWriteErrors, t), [t]);
  useLayoutEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  /* ── store ───────────────────────────────────────────────────────────────── */
  const servers = useEffectiveServers();
  /* **磁盘侧**镜像，只用来算 staged-only 差集（`stagedOnlyIds` 的第二个入参），与节点屏同一条腿。 */
  const diskServers = useAppStore((s) => s.servers);
  const selectedServerId = useAppStore((s) => s.selectedServerId);
  const proxyStatus = useAppStore((s) => s.proxyStatus);
  const proxyStarting = useAppStore((s) => s.proxyStarting);
  const proxyStopping = useAppStore((s) => s.proxyStopping);
  const iosLegacyRecoveryRefused = useAppStore((s) => s.iosLegacyRecoveryRefused);
  const receivedIpInfo = useAppStore((s) => s.ipInfo);
  const mainUnlock = useAppStore((s) => s.unlock);
  const observedUnlock = useAppStore((s) =>
    matchesObservedSession(s.proxyStatus, s.observedUnlock?.iosMeasurementEpoch) ? s.observedUnlock : null);
  const privacyMode = useAppStore((s) => s.privacyMode);
  const startProxy = useAppStore((s) => s.startProxy);
  const stopProxy = useAppStore((s) => s.stopProxy);
  const switchServer = useAppStore((s) => s.switchServer);
  const beginUnlockCheck = useAppStore((s) => s.beginUnlockCheck);
  const applyUnlockSnapshot = useAppStore((s) => s.applyUnlockSnapshot);
  const setIpInfo = useAppStore((s) => s.setIpInfo);
  const latencyMap = useQualifiedLatencies(servers);
  const testedAt = useLatencyStore((s) => s.testedAt);
  const config = useEffectiveConfig();
  // A failed read falls back to the empty state instead of a permanent placeholder.
  const configUnread = useAppStore((s) => s.configLoading) && config === null;
  /* 规则写腿的三个依赖，与桌面 `RuleSubjectMenuItems` / `ConnectionTopology` 逐字同一批：
     有效规则表（含暂存重放）、暂存总开关、入条目。两端对「这次写该不该进暂存」必须同一个答案。 */
  const rules = useEffectiveRules();
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);
  const loadConfig = useAppStore((s) => s.loadConfig);

  const savedConfig = useAppStore((s) => s.config);
  const savePending = useStagedConfigStore((s) => s.entries.length > 0 || s.saveStatus === 'saving');
  const proxyRunning = proxyStatus?.running === true;
  const isIos = typeof document !== 'undefined' && document.documentElement.dataset.mobileOs === 'ios';
  const iosVpnChecking = isIos && proxyStatus === null;
  const iosSystemVpn = proxyRunning ? undefined : proxyStatus?.iosSystemVpn;
  // A confirmed removal settles only the old warning, even if the status refresh fails.
  const proxyErrorCode = proxyStatus === removedIosProfileFrom
    && proxyStatus?.errorCode === ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED ? undefined : proxyStatus?.errorCode;
  const systemVpn = proxyStatus?.androidSystemVpn;
  const readEpoch = iosMeasurementSession(proxyStatus)?.epoch;
  const measurementConnected = proxyRunning || readEpoch !== undefined;
  const ipInfo = matchesIosMeasurementEpoch(proxyStatus, receivedIpInfo?.iosMeasurementEpoch) ? receivedIpInfo : null;
  const unlock = iosSystemVpn === undefined ? mainUnlock : {
    results: observedUnlock?.results ?? {},
    running: false,
    checkedAt: observedUnlock?.checkedAt ?? null,
    lastRunAt: observedUnlock?.checkedAt ?? null,
    egress: observedUnlock?.egress ?? null,
  };
  const hideExit = iosVpnChecking || (iosSystemVpn !== undefined && !measurementConnected) || systemVpn !== undefined;
  const displayServerId = hideExit ? undefined : configuredExitId(proxyStatus, config);
  const unlockCooldown = useUnlockCooldown(measurementConnected ? unlock.lastRunAt : null);
  const routing = (config?.proxyMode ?? 'smart') as ProxyMode;
  const latencyCheck = useHomeSpeedTest({
    servers,
    diskServers,
    selectedId: displayServerId ?? null,
    running: measurementConnected,
    routing,
  });
  useEffect(() => {
    checkRun.current.alive = true;
    checkRun.current.generation += 1;
    // A normal-main preparation may change running/startTime itself. Only independent
    // checks use that old connection fence; iOS consumes the backend ready context below.
    return () => {
      checkRun.current.generation += 1;
      checkRun.current.alive = false;
      const requestId = checkRun.current.requestId;
      if (requestId && checkRun.current.backendRequested) void runWrite('network-check', async () => {
        try {
          await unlockApi.cancelManualCheck(requestId);
        } catch {
          const message = i18n.t('prerequisite.cancelFailed');
          toast.error(message);
          throw new Error(message);
        }
      });
    };
  }, [normalMainRequired, normalMainRequired ? null : proxyRunning,
    normalMainRequired ? null : proxyStatus?.startTime, selectedServerId, routing]);

  /* ── 事件流：stats + detail ─────────────────────────────────────────────── */
  const [stats, setStats] = useState<Pick<TrafficStatsUpdate, 'activeConnections' | 'iosMeasurementEpoch'> | null>(null);
  const [buffer, setBuffer] = useState<TrafficBuffer>(EMPTY_TRAFFIC_BUFFER);
  const [active, setActive] = useState<ActiveTable>(EMPTY_ACTIVE_TABLE);
  const localHistory = useRef(EMPTY_TRAFFIC_BUFFER);
  const bufRef = trafficHistory ?? localHistory;
  const runningGeneration = proxyStatus?.mainGeneration;
  const iosGeneration = isIos ? runningGeneration : undefined;
  const iosReadGeneration = measurementConnected ? iosGeneration : undefined;
  const knownStopped = proxyStatus?.running === false;
  const trafficStopped = knownStopped && readEpoch === undefined && (!isIos || iosSystemVpn === undefined);

  useLayoutEffect(() => {
    setStats(null);
    setBuffer(EMPTY_TRAFFIC_BUFFER);
    setActive(EMPTY_ACTIVE_TABLE);
    if (trafficStopped || (!bufRef.current.iosSource && bufRef.current.iosMeasurementEpoch !== readEpoch)) {
      bufRef.current = EMPTY_TRAFFIC_BUFFER;
    }
  }, [bufRef, knownStopped, readEpoch, trafficStopped, iosGeneration]);

  useEffect(() => {
    // Do not consume the provider history or request a detail baseline before
    // iOS has published the session that owns those frames.
    if (isIos && iosReadGeneration === undefined) return;
    const matchesTopicSession = (live: ProxyStatus | null, epoch: string | undefined) =>
      (!isIos || (live?.mainGeneration === iosReadGeneration
        && (live?.running === true || iosMeasurementSession(live) !== undefined)))
      && matchesIosMeasurementEpoch(live, epoch, readEpoch ?? null);
    // A newly mounted Home displays no history until it accepts a fresh, timed frame.
    let awaitingSample = true;
    const statsSub = createTopicSubscription<TrafficStatsUpdate>(
      {
        onFrame: (cb) => api.stats.onStatsUpdated(cb),
        subscribe: () => api.stats.subscribe('stats'),
        unsubscribe: () => api.stats.unsubscribe('stats'),
      },
      (s) => {
        const live = useAppStore.getState().proxyStatus;
        if (!matchesTopicSession(live, s.iosMeasurementEpoch)) return;
        const connected = live?.running || iosMeasurementSession(live) !== undefined;
        if ('trafficHistory' in s) {
          if (!isIos || !connected ||
              (live?.mainGeneration !== undefined && live.mainGeneration !== s.trafficHistory.generation)) return;
          const next = pushIosTrafficHistory(bufRef.current, s);
          if (next !== bufRef.current) setStats({
            iosMeasurementEpoch: s.iosMeasurementEpoch, activeConnections: s.activeConnections,
          });
          bufRef.current = next;
          setBuffer(next);
          return;
        }
        const sample = s.trafficSample;
        if (sample && (!connected ||
            (live?.mainGeneration !== undefined && live.mainGeneration !== sample.generation))) return;

        const next = pushTrafficStats(bufRef.current, s, Date.now(), awaitingSample);
        if (sample && next === bufRef.current) return;
        setStats(s);
        bufRef.current = next;
        if (sample !== undefined) {
          awaitingSample = sample === null;
          setBuffer(next);
        }
      },
    );
    const detailSub = createTopicSubscription<ConnectionsDetailUpdate>(
      {
        onFrame: (cb) => api.stats.onConnectionsDetail(cb),
        subscribe: () => api.stats.subscribe('detail'),
        unsubscribe: () => api.stats.unsubscribe('detail'),
      },
      (u) => {
        if (matchesTopicSession(useAppStore.getState().proxyStatus, u.iosMeasurementEpoch)) {
          setActive((prev) => applyDetail(prev, u));
        }
      },
    );
    statsSub.setWanted(true);
    detailSub.setWanted(true);
    return () => {
      statsSub.dispose();
      detailSub.dispose();
    };
  }, [bufRef, isIos, iosReadGeneration, readEpoch]);

  /* ── 派生 ────────────────────────────────────────────────────────────────── */
  const currentServer = useMemo(
    () => servers.find((s) => s.id === displayServerId),
    [servers, displayServerId],
  );
  // Closing revokes the measurement epoch before Stop settles. Hold only the
  // last confirmed card label during that transition, not the live exit data;
  // its flag is the name-derived one the disconnected card shows next.
  const lastIosNodeLabel = useRef<HomeScreenViewProps['iosClosingNodeLabel']>(undefined);
  const iosDisconnecting = isIos && (iosSystemVpn === 'closing'
    || (proxyStopping && (proxyRunning || iosSystemVpn === 'ready')));
  const iosClosingNodeLabel = iosDisconnecting ? lastIosNodeLabel.current : undefined;
  useLayoutEffect(() => {
    if (!isIos) return;
    if (measurementConnected && currentServer) {
      lastIosNodeLabel.current = {
        name: currentServer.name,
        protocolLabel: protocolLabelOf(currentServer.protocol),
        flagSrc: countryCodeToFlagAsset(getCountryCode(currentServer.name))?.src ?? null,
      };
    } else if (!iosDisconnecting) {
      lastIosNodeLabel.current = undefined;
    }
  }, [isIos, iosDisconnecting, measurementConnected, currentServer]);
  const observedTailnets = useAppStore((s) => iosObservedTailscaleByServer(s.iosObservedTailscaleStatuses, s));
  const observedTailnetDetails = useMemo(() => observedTailnets?.size ? servers.flatMap((server) => {
    const status = observedTailscaleForNode(observedTailnets, diskServers, server);
    return status ? [<MobileObservedTailnetDetails key={server.id} server={server} status={status} showName />] : [];
  }) : [], [observedTailnets, diskServers, servers]);

  /* 复用桌面那条腿而不是就地写 `running ? …`：连接三态的定义只该有一份。TUN 下它的口径是
     「核在跑 = 流量在经核」，故系统代理活态（`useSystemProxyLive`，驱动只挂在桌面 `App.tsx`）
     在这条分支上读不读都一样 —— 本屏因此不再订它。 */
  const connState = deriveTakeoverConnState({
    running: proxyRunning,
    proxyModeType: MOBILE_TAKEOVER,
    errorCode: proxyStatus?.errorCode,
  });

  /**
   * 核心生命周期及 iOS 首读。
   *
   * `proxyStatus.starting` 是**后端投影的「有起核腿在飞」**，而 `running:false` 期间也可能正在起核
   * （起核重试预算内一轮可达数十秒）。不读它，连接按钮在整个起核窗口里都是可点的 ⇒
   * 用户再点一下就**在已有起核腿之上再叠一次 start**（那句话是 `ProxyStatus.starting` 的字段注释
   * 逐字写的，托盘浮层为此专门读它）。
   *
   * 全局 store 的启停标记覆盖保存、命令和状态读回，在切页重挂载时也有效。
   * `errorCode` 排在 `running` 之后：成功起核会清空它，跑着的时候那个码是上一轮的陈旧记录。
   */
  const core: CoreLifecycle = mobileCoreLifecycle(proxyStatus, proxyStarting, proxyStopping, iosVpnChecking, proxyErrorCode);

  /** 哨兵选择**不是节点** —— 必须在碰 `currentServer` 之前分支，否则卡片会渲染出一个空名字。 */
  const node: NodeIdentity = useMemo(() => {
    if (isDirectSelection(displayServerId)) return { kind: 'direct' };
    if (isBlockSelection(displayServerId)) return { kind: 'block' };
    if (currentServer === undefined) {
      if (isIos && proxyRunning) return { kind: 'unconfirmed' };
      return { kind: 'none', pending: !!config?.selectionIntent || proxyRunning, configUnread };
    }
    // Until the proxy exit is probed (disconnected, or connected but not yet probed) show the flag the node
    // list derives from the name; the probed exit flag replaces it once known (user decision 2026-12-18).
    const code = resolveExitNodeFlagCode(measurementConnected, ipInfo?.proxy?.countryCode) ?? getCountryCode(currentServer.name);
    return {
      kind: 'node',
      serverId: currentServer.id,
      displayedServer: currentServer,
      name: currentServer.name,
      protocolLabel: protocolLabelOf(currentServer.protocol),
      flagSrc: code === null ? null : (countryCodeToFlagAsset(code)?.src ?? null),
      latencyMs: latencyMap[currentServer.id],
      latencyStale: isLatencyStale(testedAt[currentServer.id]),
    };
  }, [displayServerId, currentServer, latencyMap, testedAt, isIos, proxyRunning, measurementConnected, ipInfo, config?.selectionIntent, configUnread]);

  const tsId = currentServer?.protocol?.toLowerCase() === 'tailscale' ? currentServer.id : undefined;
  const tsLoggedIn = useAppStore((s) => (tsId ? !!s.tailscaleLoginStates[tsId] : false));
  const tsStatus = useAppStore((s) => (tsId ? s.tailscaleStatuses[tsId] : undefined));
  const tsAuthUrl = useAppStore((s) => (tsId ? s.tailscaleAuthUrls[tsId] : undefined));
  const tsLoginAttempt = useTailscaleLoginProgressStore((s) => (tsId ? s.attempts[tsId] : undefined));
  const tsExitWarning = deriveTsExitWarning({
    selectedServer: currentServer,
    loggedIn: tsLoggedIn,
    proxyModeDirect: routing === 'direct',
    proxyRunning,
    status: tsStatus,
  });

  const entries = useMemo(() => [...active.byId.values()], [active]);
  const composition = useMemo(() => compositionOf(entries), [entries]);
  const ruleHits = useMemo(() => ruleHitsOf(entries), [entries]);
  /* 主机 Top 卡的筛选词。声明在这里而不是下面那块「屏级 UI 状态」里：它是紧跟着的那条 `useMemo`
     的依赖，`const` 的 TDZ 让「先用后声明」直接是一个运行期错误，不是风格问题。 */
  const [hostQuery, setHostQuery] = useState('');
  /* 主机 Top：先按筛选词过滤整个窗口，再聚合排名（判据 `filterByHostQuery`，与后端
     `project_connections_topology_iter` 逐字同源）。顺序反过来就只能在已经看得见的 5 行里筛，
     那不解决「在大集合里定位」这个问题 —— 桌面那条注释说的是同一件事。
     筛选词不参与另外两张卡：`traffic-composition` / `rule-hits` 与本卡共用同一个窗口这条口径
     （`data-contract.json#globalRules` 第 2 条）说的是**数据窗口**，而筛选是本卡自己的一次取景；
     把它渗进另外两张卡会让卡头上的合计与用户没动过的那两张卡对不上。 */
  const { hosts, hostCount } = useMemo(
    () => hostTopOf(filterByHostQuery(entries, hostQuery)),
    [entries, hostQuery],
  );
  const windowBytes = useMemo(() => totalBytesOf(entries), [entries]);

  /**
   * 出口地区。`text` 分支产出的 `region` **未本地化**（`resolveExitRegion` 刻意保持 i18n 无关，
   * 以便 node 直测），调用方必须再过一道 `localizeRegion` —— 少这一道，境外直连出口会把一个裸
   * `US` 直接呈现给用户，而不是「美国」。
   */
  const directRoute = routing === 'direct' || isDirectSelection(displayServerId);
  const iosConnected = isIos && (proxyRunning || iosSystemVpn === 'ready');
  const hideExitInfo = hideExit || (iosConnected && config === null);
  const exitIp = hideExitInfo ? undefined : (measurementConnected && !directRoute ? ipInfo?.proxy : ipInfo?.direct)?.ip;
  const exitPending = iosVpnChecking || (iosConnected && (hideExitInfo || ipInfo === null
    || ipInfo.loading === true || ipInfo.updatedAt === 0));
  const exitRegionRaw = !hideExitInfo
    ? resolveExitRegion(measurementConnected && !directRoute, ipInfo?.proxy, ipInfo?.direct)
    : { kind: 'none' as const };
  const exitRegion =
    exitRegionRaw.kind === 'text'
      ? {
          kind: 'text' as const,
          region: localizeRegion(exitRegionRaw.region, i18n.language) ?? exitRegionRaw.region,
        }
      : exitRegionRaw;

  /*
   * ⚠️ `checking` 必须从 `unlock.running` 派生，不能指望 `results` 里出现它：
   * `beginUnlockCheck`（`store/app-store.ts`）在开测那一刻把 `results` **清空**，
   * 于是检测在飞的整段时间里每个服务都会回落到 `idle` —— 七颗徽章一起退回灰度，
   * 规范里那一档 animated 的 `checking`（`unlock-detection.md:69`）在移动端根本渲染不出来。
   * 桌面同一张卡走的就是这条派生（`components/screens/home/HomeScreen.tsx`）。
   */
  const unlockVms: readonly UnlockEntryVM[] = useMemo(
    () =>
      UNLOCK_SERVICES.map((s) => ({
        id: s.id,
        name: s.name,
        badgeSrc: unlockBadgeSrc(s.id),
        result: unlock.running
          ? ({ status: 'checking' } as const)
          : (unlock.results[s.id] ?? { status: 'idle' }),
      })),
    [unlock.results, unlock.running],
  );
  // A route switch can precede the next unlock frame. Do not attach the other
  // egress's results or timestamp to the currently displayed address.
  const directUnlockCurrent = !!ipInfo?.direct?.ip && unlock.egress?.ip === ipInfo.direct.ip;
  const proxyUnlockDifferent = !!ipInfo?.proxy?.ip && !!unlock.egress?.ip && unlock.egress.ip !== ipInfo.proxy.ip;
  const staleUnlockForRoute = measurementConnected && !unlock.running
    && (directRoute ? !directUnlockCurrent : proxyUnlockDifferent);
  const visibleUnlockVms = staleUnlockForRoute
    ? unlockVms.map((service) => ({ ...service, result: { status: 'idle' as const } }))
    : unlockVms;

  /* ── 屏级 UI 状态 ────────────────────────────────────────────────────────── */
  /* 只在暂存里、盘上还没有的节点。选它做出口会连带一次整核重启（差集要落盘才生效），
     故必须**标出来**而不是混在里面 —— 与节点屏逐字同一条口径。 */
  const stagedOnly = useMemo(() => stagedOnlyIds(servers, diskServers), [servers, diskServers]);

  const [pickerOpen, setPickerOpen] = useState(false);
  const pickerSession = useRef(0);
  const ruleSession = useRef(0);
  const pendingRuleSession = useRef<number | null>(null);
  useEffect(() => () => { pickerSession.current += 1; ruleSession.current += 1; }, []);
  const [pickerQuery, setPickerQuery] = useState('');
  /* 「给这个主机加一条规则」面板挂着的观测对象；`null` = 面板没开。存对象而不是存 host 字符串 ——
     判定（是 IP 还是域名）在开面板那一刻做一次就够，存字符串会让每个消费点各判一遍。 */
  const [ruleSubject, setRuleSubject] = useState<RuleSubject | null>(null);
  const [ruleSubjectView, setRuleSubjectView] = useState<RuleSubjectView>('menu');
  const [newRuleEditorId, setNewRuleEditorId] = useState<string | null>(null);
  const newRuleEditorOpen = useMobileFormStore((store) => store.stack.some((entry) => entry.instanceId === newRuleEditorId));
  const [appendQuery, setAppendQuery] = useState('');
  const [appendBusy, setAppendBusy] = useState(false);
  const [appendReceipt, setAppendReceipt] = useState<string | null>(null);
  /* 网络检测卡里点开详情的那个服务（`unlock-detection.md`「Interaction」）。存 id 不存快照 ——
     结果对象会在下一轮检测里被整体替换，存快照的详情会停在旧结论上。这里**不写任何东西**，
     故不进 `WRITE_CONTROLS`：它是一次纯读的展开。 */
  const [unlockDetailId, setUnlockDetailId] = useState<ServiceId | null>(null);

  const pickRows: readonly NodePickRow[] = useMemo(() => {
    return servers
      .map((s) => ({
        server: s,
        isCurrent: s.id === displayServerId,
        stagedOnly: stagedOnly.has(s.id),
        latencyMs: latencyMap[s.id],
        latencyStale: isLatencyStale(testedAt[s.id]),
        protocolLabel: protocolLabelOf(s.protocol),
      }));
  }, [servers, latencyMap, testedAt, displayServerId, stagedOnly]);

  /**
   * 「阻断」在**直连模式**下不可选，并把原因写在旁边。判据与桌面 `HomeScreen.tsx` 的
   * `blockDisabledReason` 逐字同源：`route.final` 恒 = `direct` 时没有一条流量经过 proxy-selector，
   * 选中阻断是一次静默 no-op —— 用户会以为自己断网了。
   */
  const blockDisabledReason = routing === 'direct' ? t('home.blockExitUnavailableInDirect') : null;

  /* ── ⑦ 主机 Top 行上的规则面板：判据全部复用桌面那批纯函数 ─────────────── */

  /** 客户端启发式覆盖提示（`analyzeRuleCoverage`）。只影响提示与排序，不禁用任何动作。 */
  const coverage = useMemo(
    () => (ruleSubject === null || privacyMode ? null : analyzeRuleCoverage(rules, ruleSubject)),
    [rules, ruleSubject, privacyMode],
  );

  const ruleSubjectVM: RuleSubjectVM | null = useMemo(() => {
    if (ruleSubject === null || coverage === null) return null;
    const covering =
      coverage.firstId === null ? null : (rules.find((r) => r.id === coverage.firstId) ?? null);
    return {
      subject: ruleSubject,
      coveringName:
        covering === null ? null : covering.remarks?.trim() || t(ruleTypeNameKey(covering.type)),
    };
  }, [ruleSubject, coverage, rules, t]);

  // Preserve real priority order so a confirmed receipt replaces Add in the same row.
  const appendTargets: readonly AppendTargetVM[] = useMemo(() => {
    if (ruleSubject === null || coverage === null || privacyMode) return [];
    const savedRules = savedConfig?.trafficRules;
    const saved = savedRules ? knownAppendContents(savedRules, ruleSubject) : null;
    const exact = new Set(ruleRemovalTargets(rules, ruleSubject).map(appendConditionKey));
    return matchAppendTargets(ruleAppendTargets(rules, ruleSubject), appendQuery)
      .map((target) => {
        const key = appendConditionKey(target);
        const contains = target.block === 'contains' || exact.has(key);
        const stillSaved = saved?.has(key);
        // The draft has removed the value, but adding it again would overlap the unconfirmed write.
        const pendingRemoval = target.block === null && !contains && stillSaved;
        const containsStatus = contains && stillSaved ? 'added'
          : pendingRemoval || (contains && saved !== null) ? 'staged' : undefined;
        return {
          stableId: `${target.ruleId}#${target.condIndex < 0 && target.block === null
            ? ruleConditions(target.snapshot).filter(Boolean).length : target.condIndex}`,
          target: contains ? { ...target, block: 'contains' as const } : target,
          shadowed: !contains && isShadowedTarget(coverage, target),
          containsStatus,
        };
      });
  }, [rules, ruleSubject, coverage, appendQuery, savedConfig, privacyMode]);

  /* ── 写腿。每一处写调用都在 `runWrite(` 里，门逐个对拍 ─────────────────── */

  /**
   * 连接开关。
   *
   * `withProxyStartClaim` 认领本次起核：提权门那两码（`HELPER_NOT_INSTALLED` /
   * `HELPER_GATE_ABORTED`）后端是**双出口** —— 既 emit `event:proxyError`，又让本次 start reject。
   * 本屏的 `runWrite` 就是发起方的 await 腿；不认领则事件腿会把同一次失败**再报一遍**。
   * 认领期内事件腿让位，而托盘 / 开机自动连接这些无人 await 的入口不经此处、未认领，照常由事件腿报。
   * **删掉这层包裹即回归双报**（`lib/proxy-start-claim.test.ts` 的消费面守卫钉着它）。
   */
  const iosStopCleanupFailed = isIos && core === 'error' && iosSystemVpn === undefined
    && proxyErrorCode === ProxyErrorCode.IOS_STOP_CLEANUP_FAILED;
  const offerIosProfileRecovery = isIos && iosSystemVpn === undefined && !iosLegacyRecoveryRefused
    && !iosStopCleanupFailed
    && (core === 'stopped' || core === 'error')
    && proxyErrorCode !== ProxyErrorCode.IOS_SESSION_ACTIVE
    && proxyErrorCode !== ProxyErrorCode.IOS_RETIREMENT_UNKNOWN
    && (iosPreviousOperationUnconfirmed
      || proxyErrorCode === ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED);

  const connectBlocked = !proxyRunning && !iosSystemVpn && !systemVpn && !offerIosProfileRecovery
    ? savePending ? t('prerequisite.saveConfiguration') : !savedConfig ? t('common.loading') : undefined
    : undefined;

  const toggleConnection = useCallback(() => {
    if (iosVpnChecking || iosSystemVpn === 'unavailable') return;
    setWriteErrors((prev) => withoutWriteError(prev, 'remove-ios-vpn-profile'));
    void runWrite(
      'connect',
      async () => {
        try {
          if (proxyRunning || iosSystemVpn === 'ready') await stopProxy();
          else if (offerIosProfileRecovery) await withProxyStartClaim(() => startProxy(true));
          else await withProxyStartClaim(() => startProxy());
          setIosPreviousOperationUnconfirmed(false);
        } catch (error) {
          const code = error instanceof IpcError ? error.code : undefined;
          if (code === ProxyErrorCode.BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED && hasBuiltinRuleRepairNotice()) return;
          const recoveryRefused = useAppStore.getState().iosLegacyRecoveryRefused;
          setIosPreviousOperationUnconfirmed(!recoveryRefused
            && (offerIosProfileRecovery || code === ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED));
          // A refused recovery is shown from shared state, including after a visit to Activity.
          if (!proxyRunning && iosSystemVpn !== 'ready' && recoveryRefused
            && (code === ProxyErrorCode.IOS_RETIREMENT_UNKNOWN || code === ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED)) return;
          throw error;
        }
      },
      () => mounted.current,
    );
  }, [runWrite, proxyRunning, iosVpnChecking, iosSystemVpn, startProxy, stopProxy, offerIosProfileRecovery]);

  const onToggleConnect = (): void => {
    const runtime = useAppStore.getState();
    if (runtime.privacyMode || runtime.proxyStarting || runtime.proxyStopping || runtime.proxyStatus?.starting) return;
    if (!proxyRunning && !iosSystemVpn && !systemVpn && !offerIosProfileRecovery) {
      const draft = useStagedConfigStore.getState();
      if (!useAppStore.getState().config || draft.entries.length > 0 || draft.saveStatus === 'saving') return;
    }
    toggleConnection();
  };

  const quickConnect = useQuickConnect((s) => s.requested);
  useEffect(() => {
    if (!quickConnect || privacyMode || !proxyStatus || !savedConfig) return;
    useQuickConnect.setState({ requested: false });
    if (!proxyRunning && !systemVpn) onToggleConnect();
  });

  const [localNetworkNotice, setLocalNetworkNotice] = useState(false);
  useEffect(() => listenForLocalNetworkNotice(setLocalNetworkNotice), []);

  const onRemoveIosVpnProfile = () => {
    const instanceId = openMobileForm({
      kind: 'confirm',
      payload: {
        title: (t) => t('mobileHome.iosVpnProfileRemove'),
        message: (t) => t('mobileHome.iosVpnProfileRemoveConfirm'),
        confirmLabel: (t) => t('common.delete'),
        danger: true,
        onConfirm: async () => {
          if (!useMobileFormStore.getState().hasInstance(instanceId)) return;
          closeMobileForm(instanceId);
          if (!mounted.current || useAppStore.getState().iosLegacyRecoveryRefused) return;
          setIosProfileRemovalPending(true);
          setWriteErrors((prev) => withoutWriteError(prev, 'remove-ios-vpn-profile'));
          const previousStatus = useAppStore.getState().proxyStatus;
          try {
            await runWrite('remove-ios-vpn-profile', async () => {
              await api.proxy.removeIosVpnProfile();
              setIosPreviousOperationUnconfirmed(false);
              setRemovedIosProfileFrom(previousStatus);
              setWriteErrors((prev) => withoutWriteError(prev, 'connect'));
              toast.success(t('mobileHome.iosVpnProfileRemoved'));
              void useAppStore.getState().refreshProxyStatus();
            }, () => mounted.current, (error) => iosVpnProfileRemovalFailure(t, error));
          } finally {
            setIosProfileRemovalPending(false);
          }
        },
      },
    });
  };

  /**
   * 网络检测。**必须消费返回值**：后端有多条早退路径把终态直接塞在返回值里、不经事件，
   * 只监听事件会在那些路径上永远停在「检测中」（这条逐字取自桌面 `HomeScreen.tsx:774`）。
   */
  const runNetworkCheck = useCallback(() => {
    const { proxyStatus, unlock: liveUnlock, observedUnlock: lastObserved } = useAppStore.getState();
    const startedEpoch = iosMeasurementSession(proxyStatus)?.epoch;
    const startedObservedVpn = isObservedIosVpn(proxyStatus);
    const lastRunAt = startedEpoch === undefined ? liveUnlock.lastRunAt
      : lastObserved?.iosMeasurementEpoch === startedEpoch ? lastObserved.checkedAt : null;
    if (checkRun.current.busy || ((proxyStatus?.running || startedEpoch !== undefined) &&
      ((startedEpoch === undefined && liveUnlock.running) || unlockCooldownRemaining(lastRunAt) > 0))) return;
    checkRun.current.busy = true;
    const generation = ++checkRun.current.generation;
    const startedRunning = proxyStatus?.running === true;
    const startedAt = proxyStatus?.startTime;
    const startedServerId = useAppStore.getState().selectedServerId;
    const startedRouting = getEffectiveConfig()?.proxyMode ?? 'smart';
    const startedConfig = JSON.stringify(getEffectiveConfig());
    const requestId = normalMainRequired ? crypto.randomUUID() : null;
    checkRun.current.requestId = requestId;
    checkRun.current.backendRequested = false;
    setManualCheckBusy(true);
    let requestedUnlockState = useAppStore.getState().unlock;
    const ownsUnlockDisplay = () => checkRun.current.alive
      && checkRun.current.generation === generation
      && useAppStore.getState().unlock === requestedUnlockState;
    let localPartialFailure: Error | undefined;
    void runWrite('network-check', async () => {
      if (requestId) {
        const allowStart = startedObservedVpn ? false : await measurementStartPermission();
        if (allowStart === null) return;
        if (!checkRun.current.alive || checkRun.current.generation !== generation
          || (startedEpoch !== undefined && !matchesIosMeasurementEpoch(useAppStore.getState().proxyStatus, startedEpoch))
          || JSON.stringify(getEffectiveConfig()) !== startedConfig || useAppStore.getState().selectedServerId !== startedServerId) return;
        checkRun.current.backendRequested = true;
        const result = await unlockApi.manualCheck(requestId, true, allowStart);
        const previous = useAppStore.getState().proxyStatus;
        const current = await api.proxy.getStatus();
        const state = useAppStore.getState();
        if (checkRun.current.generation !== generation || !checkRun.current.alive
          || state.selectedServerId !== startedServerId
          || JSON.stringify(getEffectiveConfig()) !== startedConfig
          || (startedObservedVpn && result.context.iosMeasurementEpoch === undefined)
          || (startedEpoch !== undefined && startedEpoch !== result.context.iosMeasurementEpoch)
          || !manualNetworkContextMatches(result.context, requestId, current)
          || (state.proxyStatus !== previous && !manualNetworkContextMatches(result.context, requestId, state.proxyStatus))) return;
        if (state.proxyStatus === previous) state.setProxyStatus(current);
        if (result.ipInfo.data && matchesIosMeasurementEpoch(current, result.ipInfo.data.iosMeasurementEpoch)) {
          setIpInfo(result.ipInfo.data);
        }
        if (result.context.iosMeasurementEpoch !== undefined) {
          if (result.unlock.data) applyUnlockSnapshot({ ...result.unlock.data, iosMeasurementEpoch: result.context.iosMeasurementEpoch });
        } else if (ownsUnlockDisplay()) {
          if (result.unlock.data) applyUnlockSnapshot(result.unlock.data);
          else state.setUnlock({ running: false });
        }
        const failures = [result.ipInfo.error && t('prerequisite.ipInfoFailed'),
          result.unlock.error && t('prerequisite.unlockFailed')].filter(Boolean);
        if (failures.length) {
          // Only the two locally translated outcomes above can replace the generic error text.
          localPartialFailure = new Error(failures.join(' '));
          throw localPartialFailure;
        }
        return;
      }
      beginUnlockCheck();
      requestedUnlockState = useAppStore.getState().unlock;
      const [ip, services] = await Promise.allSettled([
        api.ipInfo.get(true, true),
        unlockApi.run(true),
      ] as const);
      const currentState = useAppStore.getState();
      const current = currentState.proxyStatus;
      if (!checkRun.current.alive || checkRun.current.generation !== generation ||
          (current?.running === true) !== startedRunning || current?.startTime !== startedAt ||
          currentState.selectedServerId !== startedServerId ||
          (getEffectiveConfig()?.proxyMode ?? 'smart') !== startedRouting) return;
      if (ip.status === 'fulfilled') setIpInfo(ip.value);
      if (ownsUnlockDisplay()) {
        if (services.status === 'fulfilled') applyUnlockSnapshot(services.value);
        else useAppStore.getState().setUnlock({ running: false });
      }
      if (ip.status === 'rejected') throw ip.reason;
      if (services.status === 'rejected') throw services.reason;
    }, undefined, error => localPartialFailure && error === localPartialFailure
      ? localPartialFailure.message : writeFailureText(t, error)).finally(() => {
      const requested = checkRun.current.backendRequested;
      checkRun.current.busy = false;
      checkRun.current.requestId = null;
      checkRun.current.backendRequested = false;
      if (requestId && requested && !startedObservedVpn && ownsUnlockDisplay()) {
        useAppStore.getState().setUnlock({ running: false });
      }
      if (checkRun.current.alive) setManualCheckBusy(false);
    });
  }, [runWrite, beginUnlockCheck, applyUnlockSnapshot, setIpInfo, normalMainRequired, t]);

  const onUseAsExit = useCallback(
    (server: ServerConfig) => {
      // Only a known manual selection may skip the authoritative switch/readback.
      const session = pickerSession.current;
      const config = useAppStore.getState().config;
      if (config && config.selectionIntent === undefined && server.id === config.selectedServerId) {
        setPickerOpen(false);
        return;
      }
      void runWrite('switch-node', async () => {
        const reportReceipt = beginSwitchToast(t, toast);
        const receipt = await switchServer(server.id);
        reportReceipt(pickerSession.current === session ? receipt : null, server.name);
      }, () => pickerSession.current === session).then(() => {
        /* 失败也关：选择器是一层覆盖，错误留在它下面等于看不见。关掉之后行内错误就贴在
           动作行的「切换节点」那颗控件下面 —— 那是用户刚刚动过的地方，且是可见的。 */
        if (pickerSession.current === session) setPickerOpen(false);
      });
    },
    [runWrite, switchServer, t],
  );

  /** Sentinel exits use the same authoritative switch receipt as real nodes. */
  const onPickSentinel = useCallback(
    (kind: 'direct' | 'block') => {
      if (kind === 'block' && blockDisabledReason !== null) return;
      const id = kind === 'direct' ? DIRECT_SERVER_ID : BLOCK_SERVER_ID;
      const session = pickerSession.current;
      const config = useAppStore.getState().config;
      if (config && config.selectionIntent === undefined && id === config.selectedServerId) {
        setPickerOpen(false);
        return;
      }
      void runWrite('switch-node', async () => {
        const reportReceipt = beginSwitchToast(t, toast);
        const receipt = await switchServer(id);
        const label = t(kind === 'direct' ? 'home.routingDirect' : 'home.routingBlock');
        reportReceipt(pickerSession.current === session ? receipt : null, label);
      }, () => pickerSession.current === session).then(() => {
        /* 失败也关，理由同 `onUseAsExit`：选择器是一层覆盖，错误留在它下面等于看不见。 */
        if (pickerSession.current === session) setPickerOpen(false);
      });
    },
    [blockDisabledReason, runWrite, switchServer, t],
  );

  const onSetRouting = useCallback(
    (v: ProxyMode) => {
      const current = getEffectiveConfig();
      const { updateProxyMode } = useAppStore.getState();
      if (!current || (routingIntent.current?.mode ?? current.proxyMode) === v) return;
      const intent = { mode: v };
      routingIntent.current = intent;
      void runWrite('routing', async () => {
        try {
          const label = t(ROUTING_KEY[v]);
          const canAnnounce = configWriteFeedback();
          const result = await updateProxyMode(v, label);
          if (mounted.current && result === 'saved' && canAnnounce()) toast.success(t('common.savedValue', { value: label }));
        } catch (error) {
          if (mounted.current) toast.error(configSaveErrorText(error, t));
          throw error;
        } finally {
          if (routingIntent.current === intent) routingIntent.current = null;
        }
      });
    },
    [runWrite, t],
  );


  /** Match the action to the warning: missing auth URL must not open exit setup. */
  const onTsExitAction = useCallback(() => {
    if (tsId === undefined) return;
    const action = tsExitAction(tsExitWarning, {
      liveUrl: tsStatus?.authURL, storeUrl: tsAuthUrl, attempt: tsLoginAttempt, normalMainRequired,
    });
    if (action.kind === 'login-url') {
      void runWrite('switch-node', () => api.system.openExternal(action.url));
    } else {
      openMobileForm({ kind: action.kind === 'login-panel' ? 'ts-login' : 'ts-exit', serverId: tsId });
    }
  }, [tsExitWarning, tsStatus?.authURL, tsAuthUrl, tsLoginAttempt, tsId, runWrite, openMobileForm, normalMainRequired]);

  /* ── ⑦：一键预设保留默认顺序；显式新建调用共用表单 ──────── */

  /**
   * 打开「给这个主机加一条规则」面板。
   *
   * 判不出观测对象（`hostNameOf` 的第三级回落是 `rule` 名，那是一条规则的名字不是一个目的地）
   * ⇒ **不开面板**。呈现层对这类行也不画按钮，故这里只是二次守门。
   */
  const onOpenRuleSubject = useCallback((host: string) => {
    const state = useAppStore.getState();
    if (state.privacyMode || isObservedIosVpn(state.proxyStatus)) return;
    const subject = ruleSubjectForValue(host);
    if (subject === null) return;
    ruleSession.current += 1;
    setRuleSubject(subject);
    setRuleSubjectView('menu');
    setAppendQuery('');
    setAppendReceipt(null);
  }, []);

  /**
   * 一键预设直接添加一条只含该对象的规则，不进入新建表单或调整默认顺序。
   *
   * 暂存闸门与桌面 `ConnectionTopology#addSubjectRule` 逐字同形：`trafficRules` 是 Class B、
   * 无副作用 ⇒ 默认腿（进暂存）。新增时**前端自铸 id**：条目现在就要一个稳定的实体寻址键，
   * 而后端只在落盘那一刻才发 id。
   */
  const addSubjectRule = useCallback(
    (action: 'proxy' | 'direct', remarks: string) => {
      const subject = ruleSubject;
      if (subject === null || isObservedIosVpn(useAppStore.getState().proxyStatus)) return;
      const session = ruleSession.current;
      if (pendingRuleSession.current === session) return;
      pendingRuleSession.current = session;
      void runWrite('rule-add', async () => {
        const rule = {
          type: subject.type,
          values: [subject.value],
          action,
          enabled: true,
          remarks,
        };
        if (editRoute('trafficRules', stagingEnabled) === 'staged') {
          const entityId = crypto.randomUUID();
          void submitEdit({
            id: `rule:${entityId}`,
            kind: 'rule',
            label: `${t('rules.newTitle')} ${subject.value}`,
            entityPath: ['trafficRules', entityId],
            nextValue: { ...rule, id: entityId },
          });
        } else {
          await api.rules.add(rule, 'route');
          void loadConfig(true);
        }
      }, () => ruleSession.current === session).then(() => {
        /* 成功失败都关：面板是一层覆盖，`rule-add` 的行内错误贴在它下面那张卡上。 */
        if (pendingRuleSession.current === session) pendingRuleSession.current = null;
        if (ruleSession.current === session) setRuleSubject(null);
      });
    },
    [ruleSubject, runWrite, stagingEnabled, submitEdit, t, loadConfig],
  );

  const onQuickRule = useCallback(
    (action: 'proxy' | 'direct') => {
      const subject = ruleSubject;
      if (subject === null) return;
      addSubjectRule(
        action,
        t('home.ruleRemarks', { action: t(RULE_ACTION_KEY[action]), value: subject.value }),
      );
    },
    [ruleSubject, addSubjectRule, t],
  );

  const onOpenNewRule = useCallback(() => {
    const state = useAppStore.getState();
    if (!ruleSubject || state.privacyMode || isObservedIosVpn(state.proxyStatus) || pendingRuleSession.current !== null) return;
    ruleSession.current += 1;
    setRuleSubject(null);
    setNewRuleEditorId(openMobileForm({
      kind: 'rule',
      preset: { type: ruleSubject.type, value: ruleSubject.value },
      initialPlane: 'route',
    }));
  }, [ruleSubject]);

  // The only mutating control in the existing-rule picker is its explicit Add button.
  const onAppendToRule = useCallback(
    (target: RuleAppendTarget) => {
      const subject = ruleSubject;
      const state = useAppStore.getState();
      if (subject === null || state.privacyMode || isObservedIosVpn(state.proxyStatus)) return;
      // Saved rules may have changed since the picker rendered its staged targets.
      const latestSavedConfig = useAppStore.getState().config;
      const savedRules = latestSavedConfig?.trafficRules?.filter((rule) => rule.id === target.ruleId);
      if (savedRules && knownAppendContents(savedRules, subject).has(appendConditionKey(target))) return;
      const session = ruleSession.current;
      if (pendingRuleSession.current !== null) return;
      pendingRuleSession.current = session;
      setAppendBusy(true);
      setAppendReceipt(null);
      void runWrite('rule-add', async () => {
        const { base, next } = prepareRuleAppend(target, subject);
        if (!base || !next || ruleRemovalTargets([base], subject).some((entry) => entry.condIndex === target.condIndex)) {
          throw new Error(t('rules.appendFail'));
        }
        const label = next.remarks?.trim() || t(ruleTypeNameKey(next.type));
        let manual = false;
        const stagingEnabled = getStagingActive();
        if (editRoute('trafficRules', stagingEnabled) === 'staged') {
          const result = await submitEdit({
            id: `rule:${next.id}`,
            kind: 'rule',
            label: `${t('rules.editTitle')} ${label}`,
            entityPath: ['trafficRules', next.id],
            nextValue: next,
          });
          if (result === 'ignored') throw new Error(t('rules.appendFail'));
          manual = result === 'manual';
        } else {
          await api.rules.update(next, 'route', base);
          await loadConfig(true);
        }
        if (ruleSession.current === session && !useAppStore.getState().privacyMode) {
          setAppendReceipt(t(manual ? 'home.stagedOnlyBadge' : 'rules.appendedBadge'));
        }
      }, () => ruleSession.current === session, () => t('rules.appendFail')).finally(() => {
        if (pendingRuleSession.current === session) pendingRuleSession.current = null;
        setAppendBusy(false);
      });
    },
    [ruleSubject, runWrite, t, submitEdit, loadConfig],
  );

  const shownTraffic = measurementConnected && buffer.iosMeasurementEpoch === readEpoch &&
    (runningGeneration === undefined || buffer.generation === runningGeneration) ? buffer : EMPTY_TRAFFIC_BUFFER;

  return (
    <HomeScreenView
      t={t}
      writeErrors={writeErrorsFromProxyStatus(writeErrors, {
        running: proxyRunning,
        errorCode: iosLegacyRecoveryRefused
          && (proxyErrorCode === undefined || proxyErrorCode === ProxyErrorCode.IOS_PREVIOUS_OPERATION_UNCONFIRMED)
          ? ProxyErrorCode.IOS_RETIREMENT_UNKNOWN : proxyErrorCode,
        error: proxyStatus?.error,
        iosSystemVpn,
      }, t)}
      core={core}
      systemVpn={systemVpn}
      iosSystemVpn={iosSystemVpn}
      connState={connState}
      node={node}
      iosClosingNodeLabel={iosClosingNodeLabel}
      observedTailnetDetails={observedTailnetDetails.length > 0 ? observedTailnetDetails : undefined}
      onToggleConnect={onToggleConnect}
      connectBlocked={connectBlocked}
      onCheckIosVpn={iosStopCleanupFailed ? useAppStore.getState().refreshProxyStatus : undefined}
      iosProfileRecovery={offerIosProfileRecovery || iosProfileRemovalPending
        ? { pending: iosProfileRemovalPending, onRemove: onRemoveIosVpnProfile, canRecover: offerIosProfileRecovery }
        : undefined}
      onNetworkCheck={runNetworkCheck}
      networkCheckBusy={manualCheckBusy || (measurementConnected && unlock.running)}
      networkCheckCooling={unlockCooldown}
      networkCheckTip={t('mobileHome.networkCheckHelp')}
      latencyCheck={latencyCheck}
      tsExitWarning={tsExitWarning}
      onTsExitAction={onTsExitAction}
      localNetworkNotice={localNetworkNotice ? {
        onOpenSettings: () => sendLocalNetworkAction(LOCAL_NETWORK_SETTINGS),
        onDismiss: () => sendLocalNetworkAction(LOCAL_NETWORK_DISMISS),
      } : undefined}
      pickerOpen={pickerOpen}
      onOpenPicker={() => { pickerSession.current += 1; setPickerQuery(''); setPickerOpen(true); }}
      onClosePicker={() => { pickerSession.current += 1; setPickerOpen(false); }}
      pickerQuery={pickerQuery}
      onPickerQuery={setPickerQuery}
      autoSelectControls={<SavedAutoSelectControls showStatus t={t} query={pickerQuery} />}
      pickRows={pickRows}
      pickerSubscriptions={config?.subscriptions ?? []}
      onUseAsExit={onUseAsExit}
      onPickSentinel={onPickSentinel}
      blockDisabledReason={blockDisabledReason}
      routing={routing}
      /* 真机 2026-07-20 §1.4 的移植：反向（回国）分流在首页必须是**常驻可见**的。
         判据复用 `domain/region-routing.ts`，不在本屏就地写 `config?.regionRouting?.reverse`
         —— 那会漏掉 `enabled` 这个前置条件（关掉地区分流后 `reverse` 是死数据，提示即噪音）。 */
      reverseRouting={isReverseRegionRouting(config)}
      exitRegion={exitRegion}
      exitFlagSrc={
        exitRegion.kind === 'flag' ? (countryCodeToFlagAsset(exitRegion.code)?.src ?? null) : null
      }
      exitIsDirect={!hideExitInfo && (!measurementConnected || directRoute)}
      exitPending={exitPending}
      exitProbing={!hideExitInfo && ipInfo?.loading === true}
      exitIp={hideExitInfo ? null : privacyMode ? '••••' : exitIp ?? null}
      onSetRouting={onSetRouting}
      unlock={visibleUnlockVms}
      unlockCheckedLabel={staleUnlockForRoute ? null : checkedLabel(t, unlock.checkedAt)}
      unlockRunning={unlock.running}
      unlockDetailId={unlockDetailId}
      onOpenUnlockDetail={setUnlockDetailId}
      onCloseUnlockDetail={() => setUnlockDetailId(null)}
      samples={shownTraffic.samples}
      trafficTotals={shownTraffic.baseline ? {
        download: shownTraffic.baseline.down,
        upload: shownTraffic.baseline.up,
      } : undefined}
      trafficWindow={shownTraffic.iosSource && {
        endMonotonicMs: shownTraffic.iosSource.nowMonotonicMs,
        awaitingRate: shownTraffic.baseline?.breakBefore === true,
      }}
      composition={composition}
      ruleHits={ruleHits}
      onOpenRuleHit={(ruleGroup) => { void navigateMobile('connections', undefined, { ruleGroup }); }}
      hosts={hosts}
      hostCount={hostCount}
      hostsMasked={privacyMode}
      hostQuery={hostQuery}
      onHostQuery={setHostQuery}
      ruleSubject={iosSystemVpn === undefined && !privacyMode ? ruleSubjectVM : null}
      ruleSubjectView={ruleSubjectView}
      onOpenRuleSubject={iosSystemVpn === undefined ? onOpenRuleSubject : undefined}
      onCloseRuleSubject={() => { ruleSession.current += 1; setRuleSubject(null); }}
      onRuleSubjectView={setRuleSubjectView}
      onQuickRule={onQuickRule}
      onOpenNewRule={onOpenNewRule}
      newRuleEditorOpen={newRuleEditorOpen}
      appendQuery={appendQuery}
      onAppendQuery={setAppendQuery}
      appendTargets={appendTargets}
      appendBusy={appendBusy}
      appendReceipt={appendReceipt}
      onAppendToRule={onAppendToRule}
      windowBytes={windowBytes}
      windowConnections={entries.length}
      connectionsEmptyKey={active.snapshotTooLarge ? 'connections.snapshotTooLarge'
        : (iosVpnChecking || iosConnected) && active === EMPTY_ACTIVE_TABLE ? 'connections.loading' : undefined}
      kernelConnections={measurementConnected && stats?.iosMeasurementEpoch === readEpoch ? stats?.activeConnections ?? null : null}
    />
  );
}
