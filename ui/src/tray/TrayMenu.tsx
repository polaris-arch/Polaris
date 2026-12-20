import { serverSwitchErrorCode, serverSwitchErrorText } from '@/domain/action-error-text';
import { configuredExitId } from '@/domain/actual-exit';
import { autoSelectTarget } from '@/domain/auto-select-target';
import { needsHelperRecovery, revealHelperRecovery } from '@/domain/helper-recovery';
import { MeasurementLabel } from '@/mobile/MeasurementLabel';
import { useAppStore, acquireConfigSync, refreshConfig } from '@/store/app-store';
import { autoSelectT } from './auto-select-labels';
import { AutoSelectControls } from '@/mobile/AutoSelectControls';
import { withConfigWriteLock } from '@/lib/config-write-lock';
/**
 * 托盘自绘浮层 UI（原型 `.tray-menu` L2905-2963 移植）——**真实接线，无假 UI**。
 *
 * 独立窗口（与主窗不共享 JS 堆 → 无法共享 Zustand store），故自持最小本地状态：挂载即 invoke 读
 * config/status/ipInfo，并订阅 `event:proxyStarted`/`event:proxyStopped`/`event:configChanged` +
 * 窗口 focus 保持新鲜。业务动作全走既有 `@/ipc` 的 `api`（连接/断开/切节点/切模式），窗口生命周期
 * （显示主窗/退出/收起/自适应高）走 tray 模块的自定义 command。
 *
 * 两级视图（对齐原型）：main（状态卡 + 连接 + 节点·最近 MRU + 节点入口 + 模式 + 接管方式 + 测速 +
 * 打开主窗 + 打开设置 + 检查更新 + 锁定 + 轻量 + 退出）/ nodes（全部节点切换）。
 * 「打开设置」与「检查更新」（对齐 上游 `TrayManager.ts:421/425`）已补齐 —— 后者旧注释给的阻塞理由
 * （「workspace 无 HTTP/TLS 栈，结构性缺失」）本就已不成立：`runtime/http.rs` 的 `HttpRuntime` 与
 * `update_check` 命令均已接线且在用（更新页与常驻横幅都走这条链）。
 * 测速/锁定/节点·最近（MRU，数据源 `config.recentServerIds`，由 `server_switch` 写入，见
 * `commands/server.rs push_recent_server_id`）均已真实接线。
 */

import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { invoke, IpcError } from '@/ipc/ipc-client';
import { IPC_CHANNELS } from '@/domain/ipc-channels';
import { api } from '@/ipc';
import PolarisStarSprite from '@/components/brand-icons/PolarisStarSprite';
import type {
  UserConfig,
  ServerConfig,
  ProxyErrorCode,
  ProxyMode,
  ProxyModeType,
} from '@/contracts/types';
import {
  groupServersBySubscription,
  defaultOpenGroupIds,
  sortServersByName,
  type ServerGroup,
} from '@/domain/server-grouping';
import {
  BLOCK_SERVER_ID,
  DIRECT_SERVER_ID,
  isBlockSelection,
  isDirectSelection,
} from '@/domain/direct-selection';
import { sortServersByLatency } from '@/domain/server-latency-sort';
// 全量测速的目标集口径：与首页圆钮 / 节点页「全部测速」**同一条过滤线**（domain 单一真值）。
import { desktopSpeedTestCaps, speedTestableIds } from '@/domain/endpoint-routes';
// 桌面通知出口（浮层无 toast 层，且托盘操作常在主窗关闭时发生 → 系统通知是唯一送达路径）。
import { notifyDesktop, setDesktopNotificationsEnabled } from '@/lib/desktop-notify';
import { traySwitchFeedback } from './switch-receipt';
import { beginSwitchReceiptFeedback, receiveSwitchRejection } from '@/components/screens/shared/switch-receipt-feedback';
import { useNodeSortStore } from '@/store/use-node-sort-store';
import { useLatencyStore, subscribeLatencyEvents } from '@/store/use-latency-store';
import { subscribeSpeedTestRun, useStopSpeedTest } from '@/store/use-speed-test-run';
import { latLevel } from '@/components/screens/shared/format';
// 节点行国旗：与首页出口选单**同一个渲染器 + 同一个数据源**（名称派生 `flagCodeForName`）——
// 那处的语义是「这个节点自称在哪」，托盘节点行是同一件事的另一个视图，故共用而不新写。
// 跨目录只读引用，同上面 `shared/format` 的先例。
// 窗高收敛（锁 + 屏幕换代重武装）住在纯逻辑模块里：本仓 vitest 是 node 环境，effect/hook 跑不起来，
// 判据只能挂在离开 React 也能跑的那一半上（同 `settings-logic.ts::wireUpdateProgress` 的做法）。
import {
  armFontsReadyRemeasure,
  armScreenChangeRemeasure,
  resetTrayHeightLock,
  trayNaturalWindowHeight,
  trayReportedHeight,
} from './tray-menu-height';
import { flagCodeForName } from '@/components/screens/nodes/NdFlag';
import { FlagImg } from '@/components/FlagImg';
// FakeIP-TUN 待纠正快照消费（纯函数）：与 HomeScreen.applyIntercept 同源，切到 TUN 时把迁移冻结的
// enableFakeIp:false 一次性回 true（见 fakeip-tun-entry.ts 头注）。跨目录只读引用，同 shared/format 先例。
// 降级态（核在跑但流量没经核）与主窗**同一个判定**：跨窗各写一套必然分叉，而分叉的形态就是
// 「主窗琥珀说未生效、托盘绿点说已连接」。取数走 store 的一次性取数出口（浮层不常驻轮询）。
import {
  deriveTakeoverConnState,
  type SystemProxyLive,
} from '@/components/screens/home/connection-state';
import { fetchSystemProxyLive, isSystemProxyLiveApplicable } from '@/store/use-system-proxy-live';
// `deriveTrayConnectButton` 内部收口到主窗同一个 `deriveConnectButtonState`：托盘是独立窗口（不共享
// Zustand store），一旦各写一套判定就必然分叉——原来的 `running ? stop : start` 正是分叉出来的缺陷
// （起核期 running 恒 false ⇒ 点击在已有起核腿之上叠第二个核）。
import {
  deriveTrayConnectButton,
  isTrayServerConfigured,
  normalizeLatency,
  protoShort,
  resolveTrayExitIp,
} from './tray-node-select';
import { applyTrayTheme } from './tray-theme';
import { t, trayLang, refreshTrayLang, measurementT, type TrayKey } from './labels';
import { LANGUAGE_STORAGE_KEY } from '@/domain/language';
import { trayStatusTone, TRAY_TONE_DOT_CLASS } from './tray-status-tone';
import { revealSiblingGroup, useRevealAfterCommit } from '@/components/reveal';

const MODES: ReadonlyArray<{ v: ProxyMode; k: TrayKey }> = [
  { v: 'smart', k: 'tray.modeSmart' },
  { v: 'global', k: 'tray.modeGlobal' },
  { v: 'direct', k: 'tray.modeDirect' },
];

// 接管方式（systemProxy/TUN/manual）——对齐 上游 TrayManager 的 proxyModeTypeSubmenu（traySystemProxy/
// trayTun/trayLocalOnly）。原型托盘未绘此段，但审查判 HIGH「概念在 Settings 存活仅托盘域未接线」→ 补齐。
// 文案沿用 Polaris 既有措辞（en-US settings.tunMode="TUN Mode" / manualMode="Local Only"）。
const TAKEOVERS: ReadonlyArray<{ v: ProxyModeType; k: TrayKey }> = [
  { v: 'systemProxy', k: 'tray.takeoverSystemProxy' },
  { v: 'tun', k: 'tray.takeoverTun' },
  { v: 'manual', k: 'tray.takeoverManual' },
];

declare global {
  interface Window {
    /** 主进程冷建浮层时注入；ready 回执必须携同一代次，旧 WebView 的迟到消息才不能展示新窗。 */
    __POLARIS_TRAY_GENERATION__?: number;
    /** macOS 非激活托盘窗的指针坐标桥；仅补 WebKit 丢掉的 hover，不参与点击/焦点。 */
    __POLARIS_NATIVE_HOVER__?: (clientX: number, clientY: number) => void;
    /** 既有宿主 eval 桥：所有调用重量；只有成功展开后的精确 show 原因恢复交互。 */
    __POLARIS_TRAY_REMEASURE__?: (reason?: unknown) => void;
  }
}

const NATIVE_HOVER_TARGET = [
  '.tray-i:not(:disabled):not(.disabled)',
  '.tray-back:not(:disabled)',
  '.tray-grp-t:not(:disabled)',
].join(',');

/**
 * 非激活 WKWebView 不派发 mousemove 时，由 AppKit 传 client 坐标补一枚纯视觉 class。
 * 命中仍复用现有可操作行的 class/disabled 语义；不合成 MouseEvent，避免触发业务 handler 或改变焦点。
 */
function applyNativeTrayHover(clientX: number, clientY: number): void {
  const next =
    Number.isFinite(clientX) && Number.isFinite(clientY)
      ? document.elementFromPoint(clientX, clientY)?.closest<HTMLElement>(NATIVE_HOVER_TARGET) ?? null
      : null;
  document.querySelectorAll<HTMLElement>('.tray-native-hover').forEach((element) => {
    if (element !== next) element.classList.remove('tray-native-hover');
  });
  next?.classList.add('tray-native-hover');
}

export default function TrayMenu() {
  // This WebView owns its own store/feed. Never hydrate main-window staged state here.
  const config = useAppStore((state) => state.config);
  const configRef = useRef<UserConfig | null>(config);
  configRef.current = config;
  const servers = config?.servers ?? [];
  const subscriptions = config?.subscriptions ?? [];
  const proxyStatus = useAppStore(state => state.proxyStatus);
  const selectedId = configuredExitId(proxyStatus, config);
  const mounted = useRef(false);
  const trayLifecycle = useRef(0);
  const hydrateGeneration = useRef(0);
  const interactionEpoch = useRef(0);
  const interactionActive = useRef(true);
  const hydrationRequests = useRef(new Set<AbortController>());
  const refreshOnShow = useRef<() => void>(() => {});
  // A warm WebView stays mounted after native click-away. Retire work on the
  // observable blur as well as explicit hide; a later show starts a new owner.
  const retireInteraction = useCallback(() => {
    interactionActive.current = false;
    interactionEpoch.current++;
    hydrateGeneration.current++;
    hydrationRequests.current.forEach((controller) => controller.abort());
  }, []);
  const [running, setRunning] = useState(false);
  // 后端 `ProxyStatus.starting`（读时投影）：`running:false` 期间也可能正在起核（重试预算内可达数十秒）。
  // 托盘每次弹出获焦即 hydrate → 打开浮层时拿到的是当次的真值。
  const [starting, setStarting] = useState(false);
  // 后端 `ProxyStatus.errorCode`（与 `event:proxyError` 同源同点落值）：A2 的「错误态可辨」靠它。
  // **读快照而非监听 proxyError 事件**：浮层隐藏期间也会有崩溃发生，事件那会儿没人听；而每次弹出
  // 都会 hydrate ⇒ 读快照恒能拿到当下真值（且清除路径已由 runtime 层保证，托盘不必自己想何时清标记）。
  // 存**码本体**而非布尔：降级判定要区分 `SYSTEM_PROXY_FAILED` 与其它码（见 deriveTakeoverConnState），
  // 折成布尔就把这个信息扔了。
  const [errorCode, setErrorCode] = useState<ProxyErrorCode | undefined>(undefined);
  // 系统代理**活态**（一次性取数，随 hydrate 走 ⇒ 浮层每次弹出拿到的是当次真值）。
  // 不做常驻轮询：浮层是「弹出才可见、几秒就收起」的窗，常驻查询纯烧 exec（理由见 use-system-proxy-live 头注）。
  const [systemProxyLive, setSystemProxyLive] = useState<SystemProxyLive>('unknown');
  const [ip, setIp] = useState('');
  const statusDetailRef = useRef<HTMLDivElement>(null);
  const [statusDetailOverflowing, setStatusDetailOverflowing] = useState(false);
  const [view, setView] = useState<'main' | 'nodes'>('main');
  // 「全部节点」二级视图里当前展开的分组（多组可同时展开，非手风琴互斥）。默认全折叠 ——
  // 浮层窗高按内容自适应，几十上百个节点平铺时整窗会拉成一条贴不下屏的长条；折叠后一屏就是分组目录。
  const [openGroups, setOpenGroups] = useState<ReadonlyMap<string, boolean>>(new Map());
  // 本窗发起的在飞启停方向。**不是布尔 busy**：布尔只能表达"忙"，而忙的时候恰恰需要区分"正在启动
  // （可取消）"与"正在停止（不可操作）"——旧的 `busy` 一律置灰，等于把取消入口一起关掉了。
  const [pending, setPending] = useState<'start' | 'stop' | null>(null);
  // 测速互斥闸（前端半）：在测则「测速」项置灰 + 文案转「测速中」，杜绝连点触发多条并发（审查 MED
  // 「前后端均无 busy/single-flight」）。后端另有进程级单飞闸（commands/speedtest.rs）兜跨窗口并发。
  const [testing, setTesting] = useState(false);
  // 浮层内的一次性提示行（浮层无 toast 层、无 dialog 层 —— 这是它唯一的可回显表面）。
  // 用于：测速集为空、切 TUN 自动开 FakeIP 等动作的告知。
  // Keep the receipt's meaning while the tray stays open across a language change.
  const [renderNotice, setRenderNotice] = useState<(() => string) | null>(null);
  const notice = renderNotice?.();
  const setNotice = (render: (() => string) | null) => setRenderNotice(() => render);
  const modeIntent = useRef(0);
  const takeoverIntent = useRef(0);
  // 「检查更新」在飞（互斥闸：连点会并发发多次 GitHub 请求）。
  const [checking, setChecking] = useState(false);
  // 检查结果属于「检查更新」这一行自身，不进上方 tray-note：提示条会改变自然高，受平台高度上限
  // 夹取后把底部的轻量模式/退出挤进滚动区。结果徽标保留在同一按钮里，长标签在按钮内换行。
  const [updateResult, setUpdateResult] = useState<'noUpdate' | 'failed' | null>(null);
  // 浮层语言（A3）：`labels.ts` 的模块状态**可变**，但改了不会自己触发 React 重渲染 →
  // 用一个 state 作渲染依赖，`refreshTrayLang()` 之后 setState 一次，`t()` 在那次渲染里就取到新语言。
  const [lang, setLang] = useState(trayLang);
  // 测速结果（ALL-NODES 视图延迟徽标）：读全局 store。托盘窗与主窗**不共享 JS 堆** ⇒ 这是本窗
  // 独立的 store 实例，靠各自订阅同一后端事件流收敛到同一真值（事件向全部窗口广播）。
  const latencies = useLatencyStore((s) => s.latencyMap);

  // 托盘是独立 JS 堆；即使它通常会在隐藏超时后被整体回收，显示期间也与主窗遵循同一缓存边界。
  useEffect(() => {
    useLatencyStore.getState().retainServerIds(servers.map((server) => server.id));
  }, [servers]);
  // 按延迟排序偏好：持久化 + 同源 localStorage 共享（use-node-sort-store.ts 顶部注释），
  // 托盘直接读本 store —— 无需后端排序 command（纯渲染端视图偏好，同源 webview 天然共享）。
  const sortByLatency = useNodeSortStore((s) => s.sortByLatency);
  const menuRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  // 高度锁：**主视图最近一次量到的值胜**，节点视图的测量不进锁，因此折叠/展开只改变卡片内部滚动
  // 内容，不让外层菜单忽高忽低。判据与清锁时机在 `tray-menu-height.ts`。
  // 挡住「忽高忽低」的是下面那个 `view === 'main'` 条件，不是「只认第一次」—— 后者已去掉：它给锁
  // 加了时间维度，把「漏掉一个触发源」从「晚一拍自愈」放大成「永久错」，而触发源是枚举出来的。
  const fixedMenuHeightRef = useRef<number | null>(null);
  // 清锁**动作**的落点，同时是重量 effect 的依赖：清了锁还得真的再量一次——屏幕变小/换屏时
  // DOM 内容一个字节没动，ResizeObserver 不会自己 fire，只清锁的话没人来触发下一次测量。
  const [remeasureNonce, setRemeasureNonce] = useState(0);
  const requestRemeasure = useCallback(() => {
    resetTrayHeightLock(fixedMenuHeightRef);
    setRemeasureNonce((n) => n + 1);
  }, []);
  // 最近一次已知的 config.uiTheme（hydrate 写）。onFocus / matchMedia 监听是**挂载一次**的闭包，
  // 直接读 config state 会捕获到过期值 → 用 ref 拿最新 uiTheme，主题折算才跟得上配置变更。
  const uiThemeRef = useRef<UserConfig['uiTheme']>(undefined);

  // React 已完成本窗首个 commit 后回执 ready。ResizeObserver 的 useLayoutEffect 先于本 effect 运行，
  // 因而冷窗不会在内容高尚未上报时提前露出 420px 初始壳；代次缺失则宁可保持 hidden。
  useEffect(() => {
    const generation = window.__POLARIS_TRAY_GENERATION__;
    if (!Number.isSafeInteger(generation) || generation === undefined || generation < 0) return;
    void invoke(IPC_CHANNELS.TRAY_RENDERER_READY, { generation }).catch(() => {});
  }, []);

  // 弹出/切视图时把焦点落到菜单**容器本身**（`role=menu` + `tabindex=-1`），而非首个按钮（defect#2）。
  // 根因：旧实现鼠标点托盘弹出走 `win.set_focus()`（+ querySelector('button').focus()）会给首个可点按钮
  // （设备上是「连接代理」，harness 里因 hydrate 前 Connect 置灰而落到「智能分流」）打上 :focus-visible
  // 焦点环——原生菜单鼠标打开时不高亮任何项。改为聚焦非交互容器：任何按钮都不获焦 → 无焦点环；键盘
  // 方向键仍可用（document keydown 处理器按 activeElement 计算，容器不在 items 中→ArrowDown 落首项，
  // 且那次 .focus() 发生在键盘事件内→WebKit 判定 :focus-visible→焦点环正常显示，a11y 焦点环不丢）。
  const focusMenu = useCallback(() => {
    // preventScroll 必须：容器 `.tray-menu` 顶部留有 margin-top（贴菜单栏的 native 间隙），默认 focus
    // 会把它 scrollIntoView → 把该间隙滚出窗口上沿。
    menuRef.current?.focus({ preventScroll: true });
  }, []);

  // W32：主窗口不在前台时 WebKit 会丢掉 hover 事件，但 accept_first_mouse 已能让点击直达。
  // 这里只注册主进程的坐标桥；一旦 WebKit 恢复真实 mousemove，立即清桥接 class，让原生 :hover 接管。
  // 腿 A：宿主每次展开浮层都清一次高度锁（桥由 `tray/window.rs::show_ready_overlay` eval 调）。
  // 为什么必须由宿主推：show 那条路径（reposition → show → reposition → focus）一个字节都没往
  // renderer 送，被温着的 WebView 重新显示时前端毫不知情。
  // 为什么不挂在既有的 `window.focus` 上：那条腿的触发源是**获焦**而不是**展示**，而这个浮层
  // 恰恰是为「不抢焦点」而生的 non-activating 宿主（`tray/platform.rs`），本文件已有多处为
  // WebKit 在非激活窗上丢事件打的补丁（`__POLARIS_NATIVE_HOVER__` 补的就是丢掉的 mousemove）——
  // 把「量不量」押在一个已知会丢的事件上，等于给这次修复留一条随机失效的腿。
  // 同桥也承接 screen-change。只有宿主成功 show 后的精确原因恢复交互；旧无参/未知原因仅重量。
  useLayoutEffect(() => {
    window.__POLARIS_TRAY_REMEASURE__ = (reason) => {
      requestRemeasure();
      if (reason === 'show') refreshOnShow.current();
    };
    return () => {
      delete window.__POLARIS_TRAY_REMEASURE__;
    };
  }, [requestRemeasure]);

  useLayoutEffect(() => {
    window.__POLARIS_NATIVE_HOVER__ = applyNativeTrayHover;
    const clearNativeHover = () => applyNativeTrayHover(Number.NaN, Number.NaN);
    document.addEventListener('mousemove', clearNativeHover, { passive: true });
    return () => {
      document.removeEventListener('mousemove', clearNativeHover);
      clearNativeHover();
      delete window.__POLARIS_NATIVE_HOVER__;
    };
  }, []);

  const hydrate = useCallback(async (refresh: 'initial' | 'fresh' | false = false) => {
    if (!interactionActive.current) return;
    const life = trayLifecycle.current;
    const mine = ++hydrateGeneration.current;
    const current = () => mounted.current && interactionActive.current && life === trayLifecycle.current && mine === hydrateGeneration.current;
    let connected = false;
    const controller = refresh ? new AbortController() : null;
    if (controller) hydrationRequests.current.add(controller);
    try {
      const [, status] = await Promise.all([
        refresh ? refreshConfig({ fresh: refresh === 'fresh', reason: refresh === 'fresh' ? 'tray-focus' : 'mount', signal: controller!.signal }) : Promise.resolve(),
        api.proxy.getStatus(),
      ]);
      if (!current()) return;
      if (!useAppStore.getState().config) return;
      connected = status.running;
      setRunning(status.running);
      useAppStore.setState({ proxyStatus: status });
      setStarting(status.starting ?? false);
      setErrorCode(status.errorCode);
      if (isSystemProxyLiveApplicable(status.running, status.appliedProxyModeType, status.starting)) {
        const live = await fetchSystemProxyLive();
        if (!current()) return;
        setSystemProxyLive(live);
      } else {
        setSystemProxyLive('unknown');
      }
    } catch {
      if (!current()) return;
      // Config/status failure preserves the last trustworthy state.
      return;
    } finally {
      if (controller) hydrationRequests.current.delete(controller);
    }
    try {
      const snap = await api.ipInfo.peek();
      if (!current()) return;
      setIp(resolveTrayExitIp(connected, snap.proxy?.ip, snap.direct?.ip));
    } catch { /* IP unavailable: preserve the current display. */ }
  }, []);
  refreshOnShow.current = () => {
    retireInteraction();
    interactionActive.current = true;
    applyTrayTheme(uiThemeRef.current);
    setLang(refreshTrayLang());
    setNotice(null);
    setUpdateResult(null);
    setView('main');
    focusMenu();
    void hydrate('fresh');
  };

  useLayoutEffect(() => {
    mounted.current = true;
    interactionActive.current = true;
    const life = ++trayLifecycle.current;
    const applyPublication = (cfg: UserConfig) => {
      if (!mounted.current || life !== trayLifecycle.current) return;
      configRef.current = cfg;
      setDesktopNotificationsEnabled(cfg.desktopNotifications);
      setLang(refreshTrayLang());
      uiThemeRef.current = cfg.uiTheme ?? 'system';
      applyTrayTheme(uiThemeRef.current);
      void hydrate();
    };
    const offConfig = useAppStore.subscribe((state, previous) => {
      if (state.config && state.config !== previous.config) applyPublication(state.config);
    });
    const releaseConfig = acquireConfigSync({ scope: 'tray' });
    if (configRef.current) applyPublication(configRef.current);
    void hydrate('initial');
    const offStarted = api.proxy.onStarted(() => {
      setRunning(true);
      setSystemProxyLive('unknown');
      setIp('');
      void hydrate();
    });
    const offStopped = api.proxy.onStopped(() => {
      setRunning(false);
      setStarting(false);
      setSystemProxyLive('unknown');
      setIp('');
      void hydrate();
    });
    const onFocus = () => refreshOnShow.current();
    const onStorage = (event: StorageEvent) => {
      if (event.key === LANGUAGE_STORAGE_KEY) setLang(refreshTrayLang());
    };
    // The host's existing injected blur handler invokes tray_hide. Observe that
    // same event; do not issue another hide or add a config/native protocol.
    window.addEventListener('blur', retireInteraction);
    window.addEventListener('focus', onFocus);
    window.addEventListener('storage', onStorage);
    return () => {
      mounted.current = false;
      trayLifecycle.current++;
      retireInteraction();
      offStarted(); offStopped(); offConfig(); releaseConfig();
      window.removeEventListener('blur', retireInteraction);
      window.removeEventListener('focus', onFocus);
      window.removeEventListener('storage', onStorage);
    };
  }, [hydrate, retireInteraction]);

  // ── 键盘操作（像内置菜单）──
  // ↑↓/Home/End 在可操作项间导航（`button:not([disabled])` 天然跳过分隔线/静态标签/置灰项；「全部节点」
  // 的分组头本身是展开钮 ⇒ **在导航环里**，这是对的：折叠态下它是那一组唯一够得着的落点）；Esc 关闭浮层；
  // Enter/Space 由原生 <button> 直接激活，无需在此处理。挂 document 级监听（浮层是独立窗口/独立 JS 堆，
  // 不与主窗冲突）→ 即便焦点落在非按钮区（如状态卡）也能响应。切视图（main↔nodes）后由下方 effect 重聚焦。
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        retireInteraction();
        void invoke(IPC_CHANNELS.TRAY_HIDE).catch(() => {});
        return;
      }
      if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'Home' && e.key !== 'End') return;
      const menu = menuRef.current;
      if (!menu) return;
      e.preventDefault();
      const items = Array.from(menu.querySelectorAll<HTMLButtonElement>('button:not([disabled])'));
      if (items.length === 0) return;
      const cur = items.findIndex((el) => el === document.activeElement);
      let next: number;
      if (e.key === 'Home') next = 0;
      else if (e.key === 'End') next = items.length - 1;
      else {
        const dir = e.key === 'ArrowDown' ? 1 : -1;
        next = cur < 0 ? (dir > 0 ? 0 : items.length - 1) : (cur + dir + items.length) % items.length;
      }
      items[next]?.focus();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [retireInteraction]);

  // 切视图（main↔nodes）后焦点落回菜单容器（非按钮）：切视图由**点击**触发，聚焦按钮同样会打上
  // :focus-visible 焦点环（同 defect#2）。容器获焦下方向键仍从首项起步导航（见 focusMenu 注释）。
  useEffect(() => {
    focusMenu();
  }, [view]);

  // 系统主题实时跟随：浮层在保温期内隐藏仍存活，系统明暗切换时 matchMedia 'change' 触发——即便浮层
  // 此刻隐藏也更新 data-theme，故下次弹出时 DOM 已是新主题、从根上消除「点托盘闪旧主题」（onFocus
  // 的同步校正是兜底：万一隐藏态收不到 change 事件，弹出获焦时仍会校正）。仅 uiTheme 为 'system'/未设
  // 时真正跟随（折算在 applyTrayTheme 内部判定）；显式 light/dark 时该回调等价重设同值 = no-op。
  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => applyTrayTheme(uiThemeRef.current);
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
  }, []);

  // ALL-NODES 视图延迟徽标：逐节点流式回填，不等整批。写入口与主窗共用 `use-latency-store`
  // （本窗是**另一个 store 实例**，见该文件「托盘窗是独立 JS 堆」一节——两窗各自收敛到同一后端事件流）。
  // TrayMenu 是托盘窗的根组件、生命周期即窗口生命周期 ⇒ 这里就是本窗的「顶层持久位置」。
  // 腿 B（**次级**）：菜单正开着时屏幕换代（改分辨率 / 拖到另一块屏 / 插拔扩展显示器）也要重新收敛。
  // 权威信号在宿主侧 —— mac 的 `NSApplicationDidChangeScreenParametersNotification`、Win 的
  // `WM_DPICHANGED` 经 tao 归一成的 `WindowEvent::ScaleFactorChanged`，两者都经腿 A 那条 eval 桥
  // 推进来（`tray/{platform,window}.rs`）。本腿留着覆盖宿主够不着的一类：浏览器级缩放（Ctrl +/-）
  // 与 Windows 上同 DPI 的分辨率变化（`WM_DISPLAYCHANGE` 要自挂窗口过程才拿得到）。
  // 看屏幕不看窗、以及为什么每次 fire 后必须用新值重建 query，理由都在
  // `armScreenChangeRemeasure` 的头注里；核实程度分平台，见 `screenMetricQueries`。
  useEffect(() => armScreenChangeRemeasure(window, requestRemeasure), [requestRemeasure]);

  // 腿 C（**双保险**）：字体落定后再收敛一次。全新安装后第一次展开，`config` 到位早于 Web 字体换上，
  // 度量因此偏矮。锁改成「主视图最近值胜」之后本腿不再是必需 —— 字体换上会引起真实重排，
  // `ResizeObserver` 本来就会 fire 并把锁刷成新值；留着它是因为「字体落定」与「布局重排」不是
  // 同一件事的两个名字（同宽回落、只改基线时可能量不出尺寸变化），而它的成本只是一个 promise 回调。
  useEffect(() => armFontsReadyRemeasure(document, requestRemeasure), [requestRemeasure]);

  useEffect(() => subscribeLatencyEvents({ poll: false }), []);
  useEffect(() => subscribeSpeedTestRun(), []);
  const stopSpeedTest = useStopSpeedTest();
  useEffect(() => api.proxy.onError((event) => {
    if (event.errorCode === 'RUNTIME_SELECTION_REJECTED') {
      receiveSwitchRejection(event.errorParams?.selectionIntentGeneration);
    }
  }), []);

  // 每次重排都重新收敛：主视图的每一次测量都写进锁，节点视图再长也只在卡片内部滚动，全部折叠也
  // 不会把整个自绘菜单缩成一截（那段时间回报的是最近一次主视图的值）。
  // 锁的清空由上面三条腿负责（展开 / 屏幕换代 / 字体落定），`remeasureNonce` 是它们逼这里重跑的那条依赖。
  useLayoutEffect(() => {
    const report = () => {
      // 外卡片必须铺满宿主以保持节点视图高度，但它的 rect/scrollHeight 因此不能用作自然高：
      // 内容缩短后两者仍至少是旧窗高。独立内层不受 viewport 夹限，初始 420px 能长、长→短也能缩；
      // 外层继续承担滚动、边框、padding 与四边 margin，宿主平台夹限和非 main 高度锁均不变。
      const menu = menuRef.current;
      const content = contentRef.current;
      if (!menu || !content) return;
      const style = getComputedStyle(menu);
      const measuredHeight = trayNaturalWindowHeight(content.getBoundingClientRect().height, {
        top: menu.getBoundingClientRect().top,
        paddingTop: parseFloat(style.paddingTop || '0'),
        paddingBottom: parseFloat(style.paddingBottom || '0'),
        borderTop: parseFloat(style.borderTopWidth || '0'),
        borderBottom: parseFloat(style.borderBottomWidth || '0'),
        marginBottom: parseFloat(style.marginBottom || '0'),
      });
      const fixedHeight = trayReportedHeight(
        fixedMenuHeightRef,
        measuredHeight,
        !!config && view === 'main',
      );
      void invoke(IPC_CHANNELS.TRAY_RESIZE, { height: fixedHeight }).catch(() => {});
    };
    report();
    const ro = new ResizeObserver(report);
    if (menuRef.current) ro.observe(menuRef.current);
    if (contentRef.current) ro.observe(contentRef.current);
    ro.observe(document.body);
    return () => ro.disconnect();
  }, [config, view, remeasureNonce]);

  const hide = () => {
    retireInteraction();
    return void invoke(IPC_CHANNELS.TRAY_HIDE).catch(() => {});
  };

  /**
   * W14：动作失败必须在浮层里可见。旧口径「错误经 proxy:error 事件在主窗呈现」在主窗关闭
   * （托盘常驻）时整条失效——那正是「点了没反应」的来源。浮层没有 toast/dialog，notice 行
   * （`tray-note`）是它唯一的回显表面；失败路径一律**不关浮层**，让 notice 有机会被看到。
   * IPC 原始诊断只留在 console；notice 必须保持辅助窗口可用的五语通用提示。
   */
  const noticeActionFailure = (actionKey: TrayKey, err: unknown) => {
    console.error('[TrayMenu] action failed:', actionKey, err);
    if (!mounted.current || !interactionActive.current) return;
    // The main renderer may be destroyed in lightweight mode. Do not rely on its
    // proxy:error subscriber or an OS notification to expose the repair action.
    if (needsHelperRecovery((err as { code?: unknown } | null)?.code)) {
      void revealHelperRecovery();
    }
    setNotice(() => t('tray.actionFailed', { action: t(actionKey), detail: t('tray.actionFailedDetail') }));
  };

  /* ── 连接钮派生态（与主窗 HomeScreen 共用 `deriveConnectButtonState`）──
   * 已配置含「直连」哨兵（isTrayServerConfigured），否则 direct-only 配置无法从托盘启动
   * （此前只判 servers.length>0，与 Home 的 serverConfigured 口径分裂，见 tray-node-select.ts）。
   *
   * `starting` 有两个来源，缺一不可：
   *  - `pending === 'start'`：**本窗**发起的那一轮（点了连接、start 还没返回）。用户往往就在这个浮层里
   *    等着，取消入口首先要在这里可用。
   *  - 后端 `ProxyStatus.starting`：主窗/自动连接/崩溃自愈发起的那一轮。托盘没有 store 可共享，只能从
   *    状态快照得知；缺了它，从主窗点连接后再打开托盘，看到的仍是"连接代理" ⇒ 点下去叠第二次起核。 */
  const connBtn = deriveTrayConnectButton({
    running,
    backendStarting: starting,
    pending,
    serverConfigured: !!config && isTrayServerConfigured(selectedId, servers.length),
  });

  const toggleConnect = async () => {
    const life = trayLifecycle.current, operation = interactionEpoch.current;
    const current = () => mounted.current && interactionActive.current && life === trayLifecycle.current && operation === interactionEpoch.current;
    const { action } = connBtn;
    if (action === 'none' || connBtn.disabled) return;
    // **取消腿**：启动中点击 = 打断在飞的那一轮（走 stop 通道），**绝不**再发一次 start。
    // 旧实现按 `running` 分发，而起核期 running 恒 false ⇒ 点击必走 start 分支 ⇒ 在已有起核腿之上
    // 再叠一个核。这不是文案问题，是真会多起一个进程。
    setPending(action === 'start' ? 'start' : 'stop');
    try {
      if (action === 'start') {
        // `config` 只用于「配置加载完了没」这道守门；起核载荷由后端读盘（见 Rust `proxy_start` 头注）
        // —— 浮层这份快照只在它打开时取一次，正是最容易陈旧的那一份。
        if (!config) return;
        await api.proxy.start();
      } else {
        await api.proxy.stop();
      }
      // **不关浮层**（原型 `:4236` `tray-connect` 无 `hidden=true`）：连完通常还要看一眼状态点/延迟，
      // 或接着切个节点。原型只有「选节点」那一条关（`:4237`）。
    } catch (err) {
      /* 失败：保持浮层打开；主窗开着时错误仍经 proxy:error 呈现，托盘态（主窗关闭）由 notice 行兜底（W14） */
      if (current()) noticeActionFailure(action === 'start' ? 'tray.connect' : 'tray.disconnect', err);
    } finally {
      setPending(null);
    }
  };

  // 切模式同样**不关浮层**（原型 `:4240` `tray-mode` 无 `hidden=true`）—— 切完模式常接着切节点，
  // 每点一次就收起会逼用户反复唤出托盘。射程与原型逐条对齐：只有「选节点」关。
  const setMode = async (mode: ProxyMode) => {
    const life = trayLifecycle.current, operation = interactionEpoch.current;
    const intent = ++modeIntent.current;
    const current = () => mounted.current && interactionActive.current && life === trayLifecycle.current
      && operation === interactionEpoch.current && intent === modeIntent.current;
    return withConfigWriteLock(async () => {
      if (intent !== modeIntent.current) return;
      try {
        const result = await api.config.updateMode(mode);
        if (!current()) return;
        if (result.status === 'needsManual' || result.status === 'blockedByPending') {
          setNotice(() => t('tray.manageInMain'));
        } else if (result.status !== 'saved') {
          noticeActionFailure('tray.groupMode', result.status);
        } else if (result.runtimeApply?.pendingApply) {
          setNotice(() => t('tray.manageInMain'));
        } else if (result.runtimeApply?.status === 'hotApplied' && result.runtimeApply.configurationDurable === true) {
          const label = MODES.find((option) => option.v === mode);
          if (label) setNotice(() => t(label.k));
        }
      } catch (error) {
        if (current()) noticeActionFailure('tray.groupMode', error);
      }
    });
  };

  // 只提交用户选择的接管方式。后端判定热应用，需用户确认的变更交给主窗待应用条。
  const setTakeover = async (modeType: ProxyModeType) => {
    const life = trayLifecycle.current, operation = interactionEpoch.current;
    const intent = ++takeoverIntent.current;
    const sameInteraction = () => mounted.current && interactionActive.current && life === trayLifecycle.current
      && operation === interactionEpoch.current;
    const current = () => sameInteraction() && intent === takeoverIntent.current;
    if (!config) {
      hide();
      return;
    }
    return withConfigWriteLock(async () => {
      if (intent !== takeoverIntent.current) return;
      try {
        // 迁移中的 FakeIP 修正同时走桌面通知和当前浮层提示。
        const { corrected, pendingApply, autoRebuilt, status } = await api.config.setTakeover(modeType);
        const correction = corrected && sameInteraction();
        if (correction) void notifyDesktop(() => t('tray.takeoverTun'), () => t('tray.fakeIpAutoEnabled'));
        if (!current()) return;
        const guidance = pendingApply || status === 'needsManual'
          ? 'tray.manageInMain'
          : autoRebuilt === true ? 'tray.reconnectScheduled' : undefined;
        if (correction || guidance) {
          setNotice(() => [
            correction ? t('tray.fakeIpAutoEnabled') : undefined,
            guidance ? t(guidance) : undefined,
          ].filter(Boolean).join(' '));
          return;
        }
      } catch (err) {
        if (current()) {
          if (err instanceof IpcError && err.code === 'CONFIG_TAKEOVER_BLOCKED_BY_PENDING') {
            setNotice(() => t('tray.manageInMain'));
          } else {
            noticeActionFailure('tray.groupTakeover', err);
          }
        }
        return;
      }
      hide();
    });
  };

  const switchExit = async (id: string, node: () => string) => {
    const life = trayLifecycle.current, operation = interactionEpoch.current;
    const current = () => mounted.current && interactionActive.current && life === trayLifecycle.current && operation === interactionEpoch.current;
    const reconcile = beginSwitchReceiptFeedback(() => {
      if (current()) setNotice(() => t('tray.actionFailedDetail'));
    });
    try {
      const receipt = await useAppStore.getState().switchServer(id);
      if (reconcile(current() ? receipt : null) || !current() || !receipt) return;
      const { noticeKey, close } = traySwitchFeedback(receipt);
      setNotice(noticeKey ? () => t(noticeKey, { node: node() }) : null);
      if (close) {
        setView('main');
        hide();
      }
    } catch (err) {
      reconcile(null);
      if (current()) {
        console.error('[tray] switch failed:', err);
        const code = serverSwitchErrorCode(err);
        setNotice(() => serverSwitchErrorText(code, key => key.startsWith('autoSelect.') ? autoSelectT(key) : t('tray.actionFailedDetail')));
      }
    }
  };

  const switchNode = (id: string) => {
    const name = servers.find((server) => server.id === id)?.name;
    return switchExit(id, () => name ?? t('tray.nodes'));
  };

  // 直连与节点选择共用原子后端事务和活核收据；浮层快照只用于是否已加载的门。
  const pickDirect = async () => {
    if (!config) return;
    await switchExit(DIRECT_SERVER_ID, () => t('tray.modeDirect'));
  };

  // 阻断哨兵也交给同一受限选择事务；真正的 route 变化由后端给出重启/待应用收据。
  // 直连模式下该项已 disabled，这里二次守门 —— 走到这里说明浮层渲染态与配置态脱节
  // （如浮层关着的期间主窗改了 proxyMode），保留后端同款二次守门。
  const pickBlock = async () => {
    if (!config || blockDisabledReason) return;
    await switchExit(BLOCK_SERVER_ID, () => t('tray.blocked'));
  };

  /* ── 测速：**全量**（A5）──
   *
   * 此前只测「当前选中的那一个节点」，与 上游 托盘 `tray-actions.ts:232` 的全量测速分叉，也与本仓
   * 首页圆钮 / 节点页「全部测速」分叉 —— 同一句「测速」在三处测出三个集合。
   *
   * 集合口径与主窗共用 `speedTestableIds` 和接管方式判定：
   *  - 与 `HomeScreen.onSpeedTest` / `nodes-logic` 逐字节同一条过滤线（domain 单一真值），
   *    排除结构性测不出真值的节点（reverseMesh 走 OS default 会测出直连假好值 / custom endpoint 无
   *    gate 真值 / TS-mesh-only 是公网黑洞）—— 测了只会产生假数值；
   *  - `mainCorePool: running` 是 path-aware 位：TS-exit 仅在主核池可用（=代理在跑）时可测。
   *
   * 空集**不发请求**（上游 `use-speed-test.ts:51-54` 同款）：空跑一轮既浪费也让用户读作"测过了都超时"。
   * 浮层没有 toast，故提示落在 notice 行上。
   *
   * 不关浮层——对齐原型 tray-speedtest（notify 后不隐藏），用户可切到全部节点视图看流式回填。
   * 互斥闸：在测则忽略连点；置 testing 灰态，await invoke（server_speed_test 是 async、resolve=整批测完）
   * 后 finally 复位。 */
  const onSpeedTest = async () => {
    if (testing) return;
    const ids = speedTestableIds(servers, desktopSpeedTestCaps(proxyStatus, config?.proxyModeType));
    const life = trayLifecycle.current, operation = interactionEpoch.current;
    const current = () => mounted.current && interactionActive.current && life === trayLifecycle.current && operation === interactionEpoch.current;
    if (ids.length === 0) {
      setNotice(() => t('tray.noTestableNodes'));
      return;
    }
    setNotice(null);
    setTesting(true);
    try {
      await api.server.speedTest(ids);
    } catch (err) {
      // 后端单飞闸拒绝（在测时连点）是预期噪音，与真实失败同走 notice——两者对用户都是
      // 「点了没反应」，区分成本大于收益；文案里 detail 自会带出原因（W14）。
      if (current()) noticeActionFailure('tray.speedtest', err);
    } finally {
      setTesting(false);
    }
  };

  /* ── 打开设置（A1，对齐 上游 `TrayManager.ts:421` 的 trayOpenSettings）──
   *
   * 设置屏只存在于主窗（浮层里没有也不该有 268px 的设置页）⇒ 这是唯一需要「跨窗令主窗跳屏」的动作。
   * 走**既有** `tray_show_main` 加的受限目标屏参数，不新增 command、不复活已删净的 `EVENT_NAVIGATE`
   * 通用路由（选型理由见 `src-tauri/src/tray/model.rs::normalize_tray_screen` 上方注释）。 */
  const openSettings = () =>
    void invoke(IPC_CHANNELS.TRAY_SHOW_MAIN, { screen: 'settings' }).catch((err) =>
      noticeActionFailure('tray.openSettings', err),
    );

  /* ── 检查更新（A1，对齐 上游 `TrayManager.ts:425` + `tray-actions.ts:195-220`）──
   *
   * 旧头注称"workspace 无 HTTP/TLS 栈"是结构性缺失 —— 那已不成立：`update_check` 已注册、
   * `crates/updater` 完整、`api.update.check` 早在更新页与常驻横幅上跑着。
   *
   * 整条链（check → hasUpdate → 弹 mini 提醒窗）收在后端 `tray_check_update` 里，**与原生兜底菜单
   * 共用同一个实现**（见 `src-tauri/src/tray.rs`）——两个入口共用一条链，不会出现「菜单查到的和浮层
   * 查到的不一样」；且弹窗要的 `currentVersion` 真值在主进程手里（`app.package_info()`），放前端拼
   * 只会多一条可能与启动期自动检查读出不同值的路径。返回 true = 已弹提醒窗。
   *
   * 暂无可用更新或检查失败时，在检查按钮内显示对应的结果徽标。 */
  const checkUpdate = async () => {
    const life = trayLifecycle.current, operation = interactionEpoch.current;
    const current = () => mounted.current && interactionActive.current && life === trayLifecycle.current && operation === interactionEpoch.current;
    if (checking) return;
    setChecking(true);
    setUpdateResult(null);
    try {
      const hasUpdate = await invoke<boolean>(IPC_CHANNELS.TRAY_CHECK_UPDATE);
      if (!current()) return;
      if (hasUpdate) {
        hide(); // 提醒窗已弹出，浮层让位
        return;
      }
      setUpdateResult('noUpdate');
    } catch {
      if (current()) setUpdateResult('failed');
    } finally {
      setChecking(false);
    }
  };

  // 立即锁定：进隐私态（原型 tray-lock: $('#tray').hidden=true; openLock()）。setPrivacyMode(true)
  // → 后端 emit enterPrivacyMode → 主窗 App 订阅收敛 → LockOverlay 遮罩（主窗即便当前隐藏，renderer 仍活、
  // 订阅在，下次显示即锁）。不强行 tray_show_main：锁定是为隐藏内容，不该反把主窗弹出来。
  // W14 修法顺序约束：**先 await 成功才 hide**。旧序「先 hide 再 await + 空 catch」= 失败时浮层已收起、
  // 隐私态没进、notice 无处显示——用户以为锁了实际没锁，是安全相关的「点了没反应」。
  const lockNow = async () => {
    const life = trayLifecycle.current, operation = interactionEpoch.current;
    const current = () => mounted.current && interactionActive.current && life === trayLifecycle.current && operation === interactionEpoch.current;
    try {
      await api.config.setPrivacyMode(true);
    } catch (err) {
      if (current()) noticeActionFailure('tray.lockNow', err);
      return;
    }
    if (current()) hide();
  };

  // A2：浮层状态（与原生图标同一条优先级，见 tray-status-tone.ts）+ 降级位。
  // 降级判定**复用主窗那个纯函数**（`deriveTakeoverConnState`），不在浮层重写一套：跨窗各写一套
  // 必然分叉，而分叉的形态正是「主窗琥珀说未生效、托盘绿点说已连接」（2026-07-28 复审抓出）。
  const tone = trayStatusTone({
    running,
    starting,
    errored: !!errorCode,
    degraded:
      deriveTakeoverConnState({
        running,
        proxyModeType: proxyStatus?.appliedProxyModeType,
        errorCode,
        systemProxyLive,
      }) === 'proxy-degraded',
  });
  const statusLabel =
    tone === 'connected'
      ? t('tray.statusConnected')
      : tone === 'degraded'
        ? t('tray.statusProxyInactive')
        : tone === 'connecting'
          ? t('tray.statusConnecting')
          : tone === 'error'
            ? t('tray.statusError')
            : t('tray.statusDisconnected');
  // `lang` 只作渲染依赖存在（`t()` 读的是 labels 模块状态）。显式引用一次，免得被当成未使用而删掉
  // ——删了它语言切换就不再触发重渲染，回归成"必须重启才跟得上"的老 bug，且 tsc 不会报任何错。
  void lang;

  const directSelected = isDirectSelection(selectedId);
  const blockSelected = isBlockSelection(selectedId);
  const selected = servers.find((s) => s.id === selectedId);
  // 阻断必须在这里如实成名：漏了它状态卡会显「未选择节点」，而实际是用户主动选的有效出口，
  // 那就是谎报（且与首页的「阻断」文案分叉，两处本是同一状态的两个视图）。
  const nodeName = directSelected
    ? t('tray.modeDirect')
    : blockSelected
      ? t('tray.blocked')
      : selected?.name ?? t('tray.noNode');
  const statusDetail = ip ? `${nodeName} · ${ip}` : nodeName;

  // 状态副标题保留默认 ellipsis；仅「确实显示 IP 且确实溢出」时开放悬停跑马灯。
  // 距离从真实 scrollWidth 量，不按 IPv4/IPv6 字符数猜：节点名、字体与 locale 都会改变最终宽度。
  useLayoutEffect(() => {
    const el = statusDetailRef.current;
    if (!el) return;

    const measure = () => {
      const distance = Math.max(0, el.scrollWidth - el.clientWidth);
      const overflowing = !!ip && distance > 1;
      const direction = getComputedStyle(el).direction === 'rtl' ? 1 : -1;
      el.style.setProperty('--tray-status-scroll-distance', `${direction * distance}px`);
      el.style.setProperty(
        '--tray-status-scroll-duration',
        `${Math.max(5, 2 + distance / 28).toFixed(2)}s`,
      );
      setStatusDetailOverflowing((current) =>
        current === overflowing ? current : overflowing,
      );
    };

    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [ip, statusDetail]);
  const currentMode = config?.proxyMode ?? 'smart';
  /** 与首页 blockDisabledReason 同判据：直连模式下阻断不生效 ⇒ 托盘该项也禁用。
   *  文案比首页短：浮层宽 268px，行内提示与「阻断」标签同行，长句会挤掉标签。 */
  const blockDisabledReason =
    currentMode === 'direct' ? t('tray.noEffectInDirect') : null;
  const currentTakeover: ProxyModeType = config?.proxyModeType ?? 'systemProxy';
  // 原 `canConnect` 已并入 `connBtn`（`deriveConnectButtonState` 的 disabled）：可点性与「点了干什么」
  // 必须出自同一次派生，分成两处算就会再次出现「按钮可点但走错分支」这类不一致。

  // 节点分组（自建/组网/各订阅）：groupServersBySubscription 单一真值，与 Home 的 NodeMenu 同一
  // 消费口径（includeEmptyMesh=false，托盘不显空组）。
  const groups = useMemo<ServerGroup[]>(
    () => groupServersBySubscription(servers, subscriptions, false),
    [servers, subscriptions]
  );
  const groupLabel = (g: ServerGroup) =>
    g.isManual ? t('tray.groupManual') : g.isMesh ? t('tray.groupMesh') : g.name;

  // A nodes-view opening owns its expansion choices, as in NodeMenu. Accepted
  // config/status publications may change the current exit or replace arrays;
  // preserve known groups and seed only groups first seen in this opening.
  const defaultOpen = defaultOpenGroupIds(groups, selectedId);
  if (view === 'nodes' && groups.some(group => !openGroups.has(group.id))) {
    const next = new Map(openGroups);
    for (const group of groups) {
      if (!next.has(group.id)) next.set(group.id, defaultOpen.has(group.id));
    }
    setOpenGroups(next);
  }
  const openNodesView = () => {
    // Native show returns to main; entering nodes again is a fresh opening.
    setOpenGroups(new Map(groups.map(group => [group.id, defaultOpen.has(group.id)])));
    setView('nodes');
  };

  const scheduleReveal = useRevealAfterCommit();
  const toggleGroup = (id: string) => {
    setOpenGroups(previous => {
      const next = new Map(previous);
      next.set(id, !previous.get(id));
      return next;
    });
  };

  // 最近连接节点（MRU，原型 tray-mru L2917 移植）：当前节点置顶 + 历史（`config.recentServerIds`，
  // server_switch 写入）去重后至多 2 个，共 3 项——对齐原型 `[st.node.name, ...st.mru.filter(x=>x!==
  // st.node.name)].slice(0,3)`。直连哨兵不入选（原型 pickDirectExit 不碰 mru）；历史里指向已删除节点
  // 的 id 解析不出 ServerConfig，随之跳过（同原型 `nodeBy(nm); if(!n) return ''`），故显示条数可能 <3。
  const recentItems = useMemo<ServerConfig[]>(() => {
    // 阻断同直连：不是节点、不入 MRU（否则 `selectedId` 会以一个查不到 ServerConfig 的 id 占位）。
    if (directSelected || blockSelected) return [];
    const recentIds = config?.recentServerIds ?? [];
    const ids = [selectedId, ...recentIds.filter((id) => id !== selectedId)].slice(0, 3);
    return ids
      .filter((id): id is string => !!id)
      .map((id) => servers.find((s) => s.id === id))
      .filter((s): s is ServerConfig => !!s);
  }, [config?.recentServerIds, directSelected, blockSelected, selectedId, servers]);



  return (
    <>
      <PolarisStarSprite />
      <div className="tray-menu" ref={menuRef} role="menu" tabIndex={-1}>
        <div className="tray-menu-content" ref={contentRef}>
        {/* 状态卡：连接态 + 当前节点 + 出口 IP。
            A2：四态（连接 / 连接中 / 异常 / 未连接）与**原生托盘图标同一条优先级**折算
            （`trayStatusTone` ↔ Rust `resolve_tray_state`）。此前只有 ok/idle 二态，起核中与崩溃
            都显示成"未连接"——图标与浮层各说各话。 */}
        <div className={`tray-status${running ? '' : ' stopped'}`}>
          <span className="ts-mk">
            <svg viewBox="-46 -46 92 92">
              <use href="#polarisStar" />
            </svg>
          </span>
          <div className="ts-tx">
            <b>{statusLabel}</b>
            <div
              ref={statusDetailRef}
              className={`tray-status-detail${statusDetailOverflowing ? ' is-overflowing' : ''}`}
              aria-label={statusDetail}
              tabIndex={statusDetailOverflowing ? 0 : undefined}
            >
              <span className="tray-status-detail-track">{statusDetail}</span>
            </div>
          </div>
          <span className={`dot ${TRAY_TONE_DOT_CLASS[tone]}`} />
        </div>

        {/* 一次性提示行：浮层无 toast / 无 dialog 层，这是它唯一的可回显表面（测速空集 /
            检查更新结果 / FakeIP 自动启用告知）。空串即不渲染，不占高度。 */}
        {notice && <div className="tray-note">{notice}</div>}

        {view === 'main' ? (
          <div className="tray-view">
            <button
              className="tray-i accent"
              onClick={() => void toggleConnect()}
              disabled={connBtn.disabled}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M12 3v9" strokeLinecap="round" />
                <path d="M6.5 6.8a7 7 0 108.9 0" strokeLinecap="round" />
              </svg>
              <span>
                {/* 文案跟 action 走（不是跟 running 走）：启动中必须显「取消启动」，否则用户读作
                    "还没连上，再点一下"——正是叠第二次 start 的诱因。 */}
                {connBtn.action === 'cancel'
                  ? t('tray.cancelStartup')
                  : connBtn.action === 'stop'
                    ? t('tray.disconnect')
                    : t('tray.connect')}
              </span>
            </button>

            {/* **这一段不再被 `servers.length > 0` 门住**：出口选择里有两个「非节点出口」（直连 / 阻断），
                零节点时它们仍然是合法且唯一可用的出口。此前整段被门掉 ⇒ 零节点用户从托盘**够不到**
                「全部节点」入口 ⇒ 够不到直连行，而 `isTrayServerConfigured(DIRECT_SERVER_ID, 0)` 早已
                判 true（连接按钮可点）—— 于是「能连但选不了出口」。阻断会继承同一缺陷，故一并解除。
                recentItems 在零节点时自然为空数组，组头文案随之退化成「节点」，无需额外分支。 */}
            <div className="tray-sep" />
            <div className="tray-group-h">
              {recentItems.length > 0 ? t('tray.nodesRecent') : t('tray.nodes')}
            </div>
            {recentItems.map((s) => {
              const on = selectedId === s.id;
              const lat = normalizeLatency(latencies[s.id]);
              return (
                <button
                  key={`recent-${s.id}`}
                  className={`tray-i${on ? ' on' : ''}`}
                  aria-current={on || undefined}
                  onClick={() => void switchNode(s.id)}
                >
                  <span className={`tray-node-dot ${latLevel(lat)}`} aria-hidden />
                  <FlagImg code={flagCodeForName(s.name)} />
                  <span className="tray-node-name">{s.name}</span>
                  <span className="tray-proto">{protoShort(s.protocol)}</span>
                  {(!on || lat !== undefined) && (
                    <span className={`tray-lat ${latLevel(lat)}`}><MeasurementLabel serverId={s.id} displayedServer={s} translate={measurementT} /></span>
                  )}
                  {on && (
                    <svg className="tk" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" aria-hidden="true">
                      <path d="M5 12l5 5 9-11" />
                    </svg>
                  )}
                </button>
              );
            })}
            <button className="tray-i" onClick={openNodesView}>
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <rect x="3" y="4" width="18" height="7" rx="1.5" />
                <rect x="3" y="13" width="18" height="7" rx="1.5" />
              </svg>
              <span>{t('tray.allNodes')}</span>
              <svg className="tray-chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M9 6l6 6-6 6" />
              </svg>
            </button>

            <div className="tray-sep" />
            <div className="tray-group-h">{t('tray.groupMode')}</div>
            {MODES.map((m) => (
              <button
                key={m.v}
                className="tray-i"
                onClick={() => void setMode(m.v)}
              >
                {m.v === 'smart' && (
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                    <circle cx="12" cy="12" r="9" />
                    <path d="M3 12h18" />
                  </svg>
                )}
                {m.v === 'global' && (
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                    <path d="M4 4h16v16H4z" />
                  </svg>
                )}
                {m.v === 'direct' && (
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                    <path d="M4 12h16" />
                  </svg>
                )}
                <span>{t(m.k)}</span>
                {currentMode === m.v && (
                  <svg className="tk" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4">
                    <path d="M5 12l5 5 9-11" />
                  </svg>
                )}
              </button>
            ))}

            {/* 接管方式（systemProxy/TUN/manual）——托盘内直切（审查 HIGH，对齐 上游 proxyModeTypeSubmenu）。
                切换走 setTakeover（后端最新配置事务，与 HomeScreen.applyIntercept 同源）。 */}
            <div className="tray-sep" />
            <div className="tray-group-h">{t('tray.groupTakeover')}</div>
            {TAKEOVERS.map((tk) => (
              <button key={tk.v} className="tray-i" onClick={() => void setTakeover(tk.v)}>
                {tk.v === 'systemProxy' && (
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                    <rect x="3" y="4" width="18" height="12" rx="2" />
                    <path d="M8 20h8M12 16v4" strokeLinecap="round" />
                  </svg>
                )}
                {tk.v === 'tun' && (
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                    <path d="M12 3l7 3v6c0 4-3 7-7 8-4-1-7-4-7-8V6z" strokeLinejoin="round" />
                  </svg>
                )}
                {tk.v === 'manual' && (
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                    <path d="M5 6h14M5 12h9M5 18h14" strokeLinecap="round" />
                    <circle cx="17" cy="12" r="2" />
                  </svg>
                )}
                <span>{t(tk.k)}</span>
                {currentTakeover === tk.v && (
                  <svg className="tk" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4">
                    <path d="M5 12l5 5 9-11" />
                  </svg>
                )}
              </button>
            ))}

            <div className="tray-sep" />
            {/* 测速（原型 tray-speedtest L2925，闪电图标）：测选中节点，结果流式回填 nodes 视图延迟徽标。
                批量在测时这一项改为停止；运行号到达之前置灰 + 文案转「测速中」（互斥闸前端半）。 */}
            <button className="tray-i" onClick={stopSpeedTest ? stopSpeedTest.run : () => void onSpeedTest()}
              disabled={stopSpeedTest ? stopSpeedTest.pending : testing}>
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M13 2L4 14h6l-1 8 9-12h-6z" />
              </svg>
              <span>{stopSpeedTest ? t('tray.stopSpeedtest') : testing ? t('tray.testing') : t('tray.speedtest')}</span>
            </button>
            <button
              className="tray-i"
              onClick={() =>
                void invoke(IPC_CHANNELS.TRAY_SHOW_MAIN).catch((err) =>
                  noticeActionFailure('tray.openMain', err),
                )
              }
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <rect x="3" y="4" width="18" height="16" rx="2" />
                <path d="M3 9h18" />
              </svg>
              <span>{t('tray.openMain')}</span>
            </button>
            {/* 打开设置（A1，上游 TrayManager.ts:421 的 trayOpenSettings）：显示主窗 + 跳设置屏。 */}
            <button className="tray-i" onClick={openSettings}>
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <circle cx="12" cy="12" r="3.2" />
                <path d="M19.4 15a1.6 1.6 0 00.3 1.8l.1.1a2 2 0 11-2.8 2.8l-.1-.1a1.6 1.6 0 00-1.8-.3 1.6 1.6 0 00-1 1.5V21a2 2 0 11-4 0v-.1A1.6 1.6 0 008 19.4a1.6 1.6 0 00-1.8.3l-.1.1a2 2 0 11-2.8-2.8l.1-.1a1.6 1.6 0 00.3-1.8 1.6 1.6 0 00-1.5-1H3a2 2 0 110-4h.1A1.6 1.6 0 004.6 8a1.6 1.6 0 00-.3-1.8l-.1-.1a2 2 0 112.8-2.8l.1.1a1.6 1.6 0 001.8.3H9a1.6 1.6 0 001-1.5V3a2 2 0 114 0v.1a1.6 1.6 0 001 1.5 1.6 1.6 0 001.8-.3l.1-.1a2 2 0 112.8 2.8l-.1.1a1.6 1.6 0 00-.3 1.8V9a1.6 1.6 0 001.5 1H21a2 2 0 110 4h-.1a1.6 1.6 0 00-1.5 1z" />
              </svg>
              <span>{t('tray.openSettings')}</span>
            </button>
            {/* 检查更新（A1，上游 TrayManager.ts:425 的 trayCheckUpdates）：有更新弹 mini 提醒窗；
                无更新/失败落本按钮右侧的紧凑结果，不再撑高菜单把退出项挤进滚动区。
                在飞则置灰（连点会并发发多次 GitHub 请求）。 */}
            <button
              className="tray-i"
              onClick={() => void checkUpdate()}
              disabled={checking}
              aria-label={checking ? t('tray.checkingUpdate') : undefined}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M12 20a8 8 0 10-7.6-5.5" strokeLinecap="round" />
                <path d="M4 9V4.5M4 9h4.5" strokeLinecap="round" strokeLinejoin="round" />
                <path d="M12 8v4.5l3 1.8" strokeLinecap="round" />
              </svg>
              <span className="tray-update-label">
                {checking ? t('tray.checking') : t('tray.checkUpdate')}
              </span>
              {!checking && updateResult && (
                <span
                  className={`tray-update-result ${updateResult === 'noUpdate' ? 'ok' : 'err'}`}
                  aria-live="polite"
                >
                  {updateResult === 'noUpdate'
                    ? t('tray.noUpdateAvailable')
                    : t('tray.updateCheckFailed')}
                </span>
              )}
            </button>
            {/* 立即锁定（原型 tray-lock L2927，锁图标）：进隐私态，主窗遮罩靠 enterPrivacyMode 事件收敛。 */}
            <button className="tray-i" onClick={() => void lockNow()}>
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <rect x="5" y="11" width="14" height="9" rx="2" />
                <path d="M8 11V8a4 4 0 018 0v3" />
              </svg>
              <span>{t('tray.lockNow')}</span>
            </button>
            {/* C16 进入轻量模式（原型 tray L2942）：**销毁主窗 webview 释放内存，保托盘+核活**。
                当前与主窗关闭按钮共用同一后端腿；本项保留为“主窗仍开着时立即释放”的显式入口。
                tray_enter_lightweight 在销毁前置 LightweightState 保核 + clear_window 释放 stats 订阅账。
                唤出：托盘浮层的明确主窗入口、Linux 原生菜单或 Dock/任务栏 → show_main_window 重建主窗。 */}
            <button
              className="tray-i"
              onClick={() =>
                void invoke(IPC_CHANNELS.TRAY_ENTER_LIGHTWEIGHT).catch((err) =>
                  noticeActionFailure('tray.lightweight', err),
                )
              }
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7" />
              </svg>
              <span>{t('tray.lightweight')}</span>
            </button>
            <div className="tray-sep" />
            <button
              className="tray-i danger"
              onClick={() =>
                void invoke(IPC_CHANNELS.TRAY_QUIT).catch((err) =>
                  noticeActionFailure('tray.quit', err),
                )
              }
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M9 21H5a2 2 0 01-2-2V5a2 2 0 012-2h4M16 17l5-5-5-5M21 12H9" />
              </svg>
              <span>{t('tray.quit')}</span>
            </button>
          </div>
        ) : (
          <div className="tray-view">
            <button className="tray-back" onClick={() => setView('main')}>
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M15 6l-6 6 6 6" />
              </svg>
              <span>{t('tray.allNodes')}</span>
            </button>

            {/* 直连置顶（DIRECT_SERVER_ID 哨兵，与 Home NodeMenu 的 onPickDirect 同款「快捷直连」——
                此前托盘不识别该哨兵：直连选中时显「未选择节点」，且 direct-only 配置无法从托盘启动，
                见 tray-node-select.ts isTrayServerConfigured 的注释）。 */}
            {/* `on` 类：选中态视觉与节点行统一（flow-weak 填充 + flow-hi 文字）。此前托盘**压根没有
                这个类** —— 选中的那一行与旁边任何一行长得一模一样，唯一区别是行尾延迟数字被换成勾
                （而未测速的行本就没有数字可换 ⇒ 选中态可能完全不可见）。取值见 styles/index.css。 */}
            <button
              className={`tray-i${directSelected ? ' on' : ''}`}
              onClick={() => void pickDirect()}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M4 12h16" />
              </svg>
              <span>{t('tray.modeDirect')}</span>
              {directSelected && (
                <svg className="tk" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4">
                  <path d="M5 12l5 5 9-11" />
                </svg>
              )}
            </button>
            {/* 阻断紧随直连，与首页 NodeMenu 逐项对齐（同一状态的两个视图，选项集合必须一致）。
                图标沿用应用分流「阻断」的斜杠语汇。

                禁用原因走**行内可见文本**而不是 `data-tip`：`initTooltips` 只在 App.tsx（主窗）挂载，
                托盘是独立 webview、压根没有 tooltip 引擎 ⇒ `data-tip` 在这里是死属性（而原生 `title=`
                被 G10 门禁止，见 lib/tooltip-wiring.test.ts）。行内文本反而恒可见，不依赖悬浮。 */}
            <button
              // `act-block-txt` = 动作标签轴常驻红。**不能**改钩 `.tray-i.danger`：上面那颗「退出」
              // 也是 `tray-i danger`，那样会把退出一并涂成常驻红（不在裁定范围内）。
              className={`tray-i danger act-block-txt${blockSelected ? ' on' : ''}${blockDisabledReason ? ' disabled' : ''}`}
              onClick={blockDisabledReason ? undefined : () => void pickBlock()}
              disabled={!!blockDisabledReason}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M5 5l14 14" />
              </svg>
              <span>{t('tray.blocked')}</span>
              {blockDisabledReason && <span className="tray-hint">{blockDisabledReason}</span>}
              {blockSelected && (
                <svg className="tk" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4">
                  <path d="M5 12l5 5 9-11" />
                </svg>
              )}
            </button>
            <div className="tray-sep" />

            {/* W15：零节点时的空态——不给「菜单塌成一条」的错觉，保住与主视图同量级的高度 */}
            <AutoSelectControls showStatus config={config} t={autoSelectT} getCurrentConfig={() => configRef.current} accept={async saved => {
              await useAppStore.getState().acceptSelectionConfig(saved);
            }} />
            {groups.length === 0 && <div className="tray-nodes-empty">{t('tray.noNode')}</div>}

            {/* 按分组列出（自建/组网/各订阅），组内可选按延迟排序（use-node-sort-store 持久偏好，
                托盘/首页出口下拉/Nodes 工具栏三处共读，原型 :4475 "persisted + tray-synced"）。
                组头是**展开钮**：默认全折叠，只有含当前出口节点的那组进来时是展开的（openNodesView）。 */}
            {groups.map((g) => {
              const items = sortByLatency
                ? sortServersByLatency(g.servers, (id) => latencies[id])
                : sortServersByName(g.servers);
              const groupOpen = !!openGroups.get(g.id);
              return (
                <Fragment key={g.id}>
                  <button
                    className={`tray-group-h tray-grp-t${groupOpen ? ' open' : ''}`}
                    aria-expanded={groupOpen}
                    onClick={(e) => {
                      const header = e.currentTarget;
                      toggleGroup(g.id);
                      scheduleReveal(groupOpen ? null : () => revealSiblingGroup(header));
                    }}
                  >
                    <svg
                      className="tray-grp-chev"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2"
                    >
                      <path d="M9 6l6 6-6 6" />
                    </svg>
                    <span>{groupLabel(g)}</span>
                    <span className="tray-grp-c">{items.length}</span>
                  </button>
                  {groupOpen && <AutoSelectControls config={config} t={autoSelectT} target={autoSelectTarget(g)}
                    getCurrentConfig={() => configRef.current} accept={useAppStore.getState().acceptSelectionConfig} />}
                  {groupOpen &&
                    items.map((s) => {
                      const on = !directSelected && selectedId === s.id;
                      const lat = normalizeLatency(latencies[s.id]);
                      return (
                        <button
                          key={s.id}
                          className={`tray-i${on ? ' on' : ''}`}
                          aria-current={on || undefined}
                          onClick={() => void switchNode(s.id)}
                        >
                          <span className={`tray-node-dot ${latLevel(lat)}`} aria-hidden />
                          {/* 国旗：与首页出口选单同一渲染器 + 同一数据源（名称派生），三处节点行
                              前置图标从此同一套（见 styles/index.css「三处节点选择器的视觉统一」轴 4）。 */}
                          <FlagImg code={flagCodeForName(s.name)} />
                          <span className="tray-node-name">{s.name}</span>
                          {/* 协议短标签（WG/TS/SS/Hy2，审查 LOW，对齐 上游 PROTOCOL_SHORT）：夹在名与延迟间。 */}
                          <span className="tray-proto">{protoShort(s.protocol)}</span>
                          {(!on || lat !== undefined) && (
                            <span className={`tray-lat ${latLevel(lat)}`}><MeasurementLabel serverId={s.id} displayedServer={s} translate={measurementT} /></span>
                          )}
                          {on && (
                            <svg className="tk" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.4" aria-hidden="true">
                              <path d="M5 12l5 5 9-11" />
                            </svg>
                          )}
                        </button>
                      );
                    })}
                </Fragment>
              );
            })}
            <div className="tray-sep" />
            <button
              className="tray-i"
              onClick={() =>
                void invoke(IPC_CHANNELS.TRAY_SHOW_MAIN).catch((err) =>
                  noticeActionFailure('tray.manageInMain', err),
                )
              }
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M4 6h16M4 12h16M4 18h10" />
              </svg>
              <span>{t('tray.manageInMain')}</span>
            </button>
          </div>
        )}
        </div>
      </div>
    </>
  );
}
