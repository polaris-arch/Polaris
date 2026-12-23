import { AUTO_SELECT_CAUSES } from '@/contracts/auto-select';
/**
 * 移动端**全局接线层**的门 —— 射程 = 「后端把事实推过来之后，界面读的那些 store 会不会动」。
 *
 * # 被守的缺陷（本批立项时的实测）
 *
 * 接线之前 `MobileApp` 只挂了 `useMobileConfigSync()`。于是：
 *  · `refreshProxyStatus` **全仓只有桌面 `App.tsx` 在调**，移动端零调用点 ⇒ 按下连接、后端真的起了核，
 *    首页永远停在「未连接」；测速按钮（`speedTestCaps.mainCorePool = proxyRunning`）随之恒置灰。
 *  · `tailscaleStatuses` / `tailscaleLoginStates` / `tailscaleAuthUrls` / `useVpnStatusStore.openVpn`
 *    四张表在移动端**没有任何写入方**，而首页与节点屏都在读它们。
 *  · `pendingChanges` 的 pull 与 push 两条腿一条都没挂 ⇒ 外壳那个 `.m-pending-slot` 恒空。
 *  · `setDesktopNotificationsEnabled` 没人调、`notifyDesktop` 在移动入口的静态 import 图上零消费点
 *    ⇒ 设置页那个通知开关写进 config 之后没有任何东西读它。
 *
 * # 哪一半能行为驱动、哪一半只能走源码
 *
 * 本仓 vitest 跑 `environment:'node'`、刻意不装 jsdom ⇒ `useEffect` 在 `renderToStaticMarkup` 下
 * **不执行**（同 `config-sync.test.tsx` 头注那张表）。故：
 *
 * | 半 | 手段 | 判据 |
 * |---|---|---|
 * | effect 体（水合 / 订阅 / 退订 / 轮询） | 喂假 IPC 直接跑 `startMobileAppWiring()` | ①–⑦ |
 * | 「`MobileApp` 真的挂了这条腿」 | 真渲染 + 对 hook 打桩（hook 在**渲染期**被调） | ⑧ |
 * | 对账 / 通知开关（依赖 React 输入的那几条） | 直接调导出的纯函数 | ⑨ |
 * | 「hook / 组件体里**真的**建了那条订阅」 | 对 `react` 的 `useEffect` 打桩记下回调，手动跑一遍再驱动假后端 | ⑪ |
 * | 「桌面那批订阅一条都没漏判」 | 从 `App.tsx` 抓清单，与移动树 + 登记表对差 | ⑫ |
 *
 * 🔴 **⑪ 是 2026-09-06 三条复审同时点名的那条 blocker 的修复**：⑧ 把 hook 整个 mock 成了桩、
 * ①–⑦ 绕过 hook 直接调 —— 两层判据首尾都在，中间「hook 体 → `startMobileAppWiring`」这一跳空着，
 * 把它删掉全门照绿而移动端一条订阅都不挂。⑪ 跑的是 hook / 组件体里真实的 effect。
 */

import { beforeEach, afterEach, describe, expect, it, vi } from 'vitest';
import { IS_TEST_ONLY_MODULE } from '@/contracts/test-only-modules';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

import type { TailscaleStatusEvent, TailscaleStatusSnapshot } from '@/contracts/tailscale-status';
import type { TailscaleLoginProgress } from '@/domain/tailscale-login-progress';
import type { OpenConnectStatusEvent, OpenVpnStatusEvent, VpnStatusSnapshot } from '@/contracts/vpn-status';
import type { InvalidNodeInfo, IpInfoSnapshot, NativeRetirementDebt, ProxyStatus, UserConfig } from '@/contracts/types';
import { ProxyErrorCode } from '@/contracts/types';
import type { UnlockSnapshot } from '@/contracts/unlock-detection';
import type { SubscriptionUpdateProgress } from '@/contracts/subscription-progress';
import type { SubscriptionCreateSnapshot } from '@/contracts/subscription-create-operation';
import type { TaildropTaskSnapshot } from '@/contracts/taildrop';
import type { TFunction } from 'i18next';
import { resolveConfirmText } from '@/domain/confirm-text';
import { measurementFixture, measurementServer } from '@/store/measurement-fixture.test-support';
import { configContentDigest } from '@/lib/staged-config';
import { IPC_CHANNELS } from '@/domain/ipc-channels';
import type { MeasurementSnapshot } from '@/contracts/measurement-display';
import type { ReactElement } from 'react';
import {
  CALL_SITE_FIXTURE,
  callSitesIn,
  isCallSiteLine,
  stripComments,
} from '@/test/call-sites.test-support';

/* ── 假后端 ────────────────────────────────────────────────────────────────── */

/** 每条事件通道的登记簿。退订**必须真的从这里移除** —— ⑦ 靠它区分「退订了」与「只是没发」。 */
type Bus = Map<string, Set<(payload: never) => void>>;
const bus: Bus = new Map();
const offSpy = vi.fn();

function channel<T>(name: string): (listener: (payload: T) => void) => () => void {
  return (listener) => {
    const set = bus.get(name) ?? new Set();
    bus.set(name, set);
    set.add(listener as (payload: never) => void);
    return () => {
      offSpy(name);
      set.delete(listener as (payload: never) => void);
    };
  };
}

function emit<T>(name: string, payload: T): void {
  for (const listener of [...(bus.get(name) ?? [])]) (listener as (p: T) => void)(payload);
}

let proxyStatus: ProxyStatus | null = null;
let measurementSnapshot: MeasurementSnapshot | null = null;
const measurementSnapshotMock = vi.fn(async () => measurementSnapshot);
let pendingRaw: unknown = { added: [], modified: [], removed: [], restartDeferred: false };
let vpnSnapshot: VpnStatusSnapshot = { connected: false, openConnect: [], openVpn: [] };

const getStatusMock = vi.fn(async () => proxyStatus);
const resetBuiltinMock = vi.fn(async (_group: string, tags?: readonly string[]) => ({ ok: true, repairedTags: tags }));
const registerAndroidStatusMock = vi.fn(async (listener: () => void) => channel<void>('androidStatusChanged')(listener));
const registerIosStatusMock = vi.fn(async (listener: () => void) => channel<void>('iosVpnStatusChanged')(listener));
const registerPendingMock = vi.fn(async (listener: (data: unknown) => void) => channel<unknown>('pending')(listener));
const getPendingMock = vi.fn(async () => pendingRaw);
const vpnGetStatusMock = vi.fn(async () => vpnSnapshot);
const tailscaleStateExistsMock = vi.fn(async (_ids: string[]) => ({}) as Record<string, boolean>);
const tailscaleGetStatusMock = vi.fn(async (): Promise<TailscaleStatusSnapshot> => ({ connected: false, statuses: [] }));
const openExternalMock = vi.fn(async (_url: string) => undefined);
const cancelLoginMock = vi.fn(async (_serverId: string, _attemptId: string) => undefined);
/* ζ 批 A8 / A12 两条应用级腿的假后端。list / status 的返回由每条用例摆布。 */
let createListSeed: SubscriptionCreateSnapshot[] = [];
const createListMock = vi.fn(async () => createListSeed);
const createStatusMock = vi.fn(async (id: string) => {
  const hit = createListSeed.find((s) => s.operationId === id);
  if (!hit) throw new Error('not found');
  return hit;
});
let taildropSeed: TaildropTaskSnapshot[] = [];
const taildropTasksMock = vi.fn(async (_serverId?: string) => taildropSeed);
let privacyModeSeed = false;
const getPrivacyModeMock = vi.fn(async () => privacyModeSeed);
const setPrivacyModeMock = vi.fn(async (_value: boolean) => undefined);

const exitProbeMock = vi.fn(async () => ({direct:null,proxy:null,updatedAt:1,revision:1}));
const unlockCheckMock = vi.fn(async () => ({results:{},checkedAt:1,blockedReason:'not-running'}));
const unlockGetMock = vi.fn(async (): Promise<UnlockSnapshot | null> => null);
const ipPeekMock = vi.fn(async (): Promise<IpInfoSnapshot> => ({direct:null,proxy:null,updatedAt:0,revision:0}));
const registerIpMock = vi.fn(async (handler: (snapshot: IpInfoSnapshot) => void) => channel<IpInfoSnapshot>('ipInfo')(handler));

vi.mock('@/ipc/ipc-client', async (load) => {
  const client = await load<typeof import('@/ipc/ipc-client')>();
  return {
    ...client,
    invoke: (cmd: string, args?: Record<string, unknown>) => cmd === IPC_CHANNELS.IP_INFO_GET
      ? args?.peek ? ipPeekMock() : exitProbeMock()
      : client.invoke(cmd, args),
    listenReady: (event: string, handler: (snapshot: IpInfoSnapshot) => void) => event === IPC_CHANNELS.EVENT_IP_INFO_UPDATED
      ? registerIpMock(handler)
      : client.listenReady(event, handler),
  };
});

vi.mock('@/ipc', async () => ({
  unlockApi: {
    run: () => unlockCheckMock(), get: () => unlockGetMock(),
    onProgress: channel('unlockProgress'), onUpdated: channel('unlockUpdated'),
    onInvalidated: channel('unlockInvalidated'),
  },
  api: {
    ipInfo: (await import('@/ipc/api/ip-info')).ipInfoApi,
    ruleResources: { resetBuiltin: (group: string, tags?: readonly string[]) => resetBuiltinMock(group, tags) },
    proxy: {
      getStatus: () => getStatusMock(),
      getPendingChanges: () => getPendingMock(),
      onStarted: channel<void>('started'),
      onStopped: channel<void>('stopped'),
      onAndroidStatusChangedReady: (listener: () => void) => registerAndroidStatusMock(listener),
      onLifecycle: channel<{ phase: string }>('lifecycle'),
      onIosVpnStatusChangedReady: (listener: () => void) => registerIosStatusMock(listener),
      onLifecycleReady: async (fn: () => void) => channel('lifecycle')(fn),
      onStartedReady: async (fn: () => void) => channel('started')(fn),
      onStoppedReady: async (fn: () => void) => channel('stopped')(fn),
      onPendingChanges: (listener: (data: unknown) => void) => registerPendingMock(listener),
      onError: channel<{ errorCode?: string }>('error'),
      onTailscaleStatus: channel<TailscaleStatusEvent>('tsStatus'),
      onTailscaleAuth: channel<{ url: string; serverId?: string; nodeName: string; transient?: boolean }>('tsAuth'),
      onTailscaleLoginProgress: channel<TailscaleLoginProgress>('tsLoginProgress'),
      onMeshLoginFallback: channel<{ engaged: boolean; serverName?: string }>('meshFallback'),
      onAutoNodeSwitched: channel<{ reason: string; newServerName: string; latency: number }>('autoSwitch'),
      onInvalidNodes: channel<InvalidNodeInfo[]>('invalidNodes'),
    },
    vpn: {
      getStatus: () => vpnGetStatusMock(),
      onOpenConnectStatusReady: async (fn: (event: OpenConnectStatusEvent) => void) => channel<OpenConnectStatusEvent>('openConnect')(fn),
      onOpenVpnStatusReady: async (fn: (event: OpenVpnStatusEvent) => void) => channel<OpenVpnStatusEvent>('openVpn')(fn),
    },
    subscription: {
      onUpdateProgress: channel<SubscriptionUpdateProgress>('subProgress'),
      onAutoUpdate: channel<{ success: boolean }>('subAuto'),
      // 真后端的这一条是**异步**登记（返回 Promise<off>）—— 假的也得是，否则「先 await 登记、再 list」
      // 那条顺序在这里量不出来。
      onCreateProgressReady: async (listener: (s: SubscriptionCreateSnapshot) => void) =>
        channel<SubscriptionCreateSnapshot>('createProgress')(listener),
      createList: () => createListMock(),
      createStatus: (id: string) => createStatusMock(id),
    },
    server: {
      tailscaleStateExists: (ids: string[]) => tailscaleStateExistsMock(ids),
      tailscaleGetStatus: () => tailscaleGetStatusMock(),
      tailscaleLoginCancel: (serverId: string, attemptId: string) => cancelLoginMock(serverId, attemptId),
      speedTestResultSnapshot: () => measurementSnapshotMock(),
      onSpeedTestSchedule: channel('speedTestSchedule'),
      onSpeedTestResult: channel<{ runId?: string; serverId: string; latency: number }>('speedTestResult'),
      onSpeedTestProgress: channel('speedTestProgress'),
      onSpeedTestDone: channel('speedTestDone'),
      onTaildropTaskUpdated: async (listener: (snapshot: TaildropTaskSnapshot) => void) => channel<TaildropTaskSnapshot>('taildropTask')(listener),
      taildropTasks: (serverId?: string) => taildropTasksMock(serverId),
    },
    system: { openExternal: (url: string) => openExternalMock(url) },
    app: { setPrivacyShield: async () => false },
    config: {
      onChanged: () => () => undefined,
      // 隐私锁（W-16）：首帧水合 + 进/出两条事件。水合的返回值由每条用例自己摆布
      // （`privacyModeSeed`），故 ⑧ 那组能验「锁着的时候重建 ⇒ 遮罩立刻回来」。
      getPrivacyMode: () => getPrivacyModeMock(),
      setPrivacyMode: (value: boolean) => setPrivacyModeMock(value),
      onEnterPrivacyMode: async (listener: () => void) => channel<void>('enterPrivacy')(listener),
      onExitPrivacyMode: async (listener: () => void) => channel<void>('exitPrivacy')(listener),
    },
  },
}));

const notifyDesktopMock = vi.fn(async (_t: string, _b: string) => undefined);
const setEnabledMock = vi.fn((_v: boolean | undefined) => undefined);
vi.mock('@/lib/desktop-notify', () => ({
  notifyDesktop: (title: () => string, body: () => string) => notifyDesktopMock(title(), body()),
  setDesktopNotificationsEnabled: (v: boolean | undefined) => setEnabledMock(v),
}));

/** `t()` 桩：把 key 原样返回（断言落在「取了哪个键」上，与语种文案解耦）。 */
vi.mock('react-i18next', () => ({
  initReactI18next: { type: '3rdParty', init: () => {} },
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: 'zh-CN', t: (k: string) => k } }),
}));

/**
 * ⑪ 记下每一次 `useEffect(回调, 依赖)` 的回调：本仓 vitest 无 jsdom，effect 在 `renderToStaticMarkup`
 * 下不执行。记下来再手动跑，才能对 hook / 组件体里真挂的那条订阅下行为判据。透传给真 React，渲染不变。
 */
const effects = vi.hoisted(() => [] as Array<() => void | (() => void)>);
vi.mock('react', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react')>();
  return {
    ...actual,
    useEffect: (effect: () => void | (() => void), deps?: readonly unknown[]) => {
      effects.push(effect);
      return actual.useEffect(effect, deps);
    },
  };
});

/** ⑧ 只对 hook 打桩，`startMobileAppWiring`（①–⑦ 直接跑的那个）保持真身。 */
const wiringHookSpy = vi.fn();
vi.mock('./app-wiring', async (importOriginal) => {
  const actual = await importOriginal<typeof import('./app-wiring')>();
  return { ...actual, useMobileAppWiring: () => wiringHookSpy() };
});

import { renderToStaticMarkup } from 'react-dom/server';
import { resolveToastText, setToastImpl, toast } from '@/lib/error-handler';
import { iosObservedTailscaleByServer, useAppStore } from '@/store/app-store';
import { useLatencyStore } from '@/store/use-latency-store';
import { subscribeMobileSpeedTestProgress } from './use-mobile-speed-test';
import { useSubscriptionProgressStore } from '@/store/use-subscription-progress-store';
import { useTailscaleLoginCacheStore } from '@/store/use-tailscale-login-cache-store';
import { useTailscaleLoginProgressStore } from '@/store/use-tailscale-login-progress-store';
import { useVpnStatusStore } from '@/store/use-vpn-status-store';
import { useSubscriptionCreateOperationStore } from '@/store/subscription-create-operation-store';
import { useTaildropTaskStore } from '@/store/use-taildrop-task-store';
import { useMobileFormStore } from './forms/form-store';
import {
  MOBILE_STATUS_POLL_MS,
  hydrateTailscaleStates,
  reconcileEntityCaches,
  startMobileAppWiring,
} from './app-wiring';
import { MobileApp } from './MobileApp';

const t = (key: string): string => key;

/** 收 toast 的假宿主（门面是模块级单例，注入一次即可）。 */
interface ToastCall {
  channel: 'success' | 'info' | 'warning' | 'error';
  msg: string;
}
let toasts: ToastCall[] = [];
const installTestToasts = (): void =>
  setToastImpl({
    success: (msg) => void toasts.push({ channel: 'success', msg: resolveToastText(msg) }),
    info: (msg) => void toasts.push({ channel: 'info', msg: resolveToastText(msg) }),
    warning: (msg) => void toasts.push({ channel: 'warning', msg: resolveToastText(msg) }),
    error: (msg) =>
      void toasts.push({ channel: 'error', msg: resolveToastText(msg) }),
  });
installTestToasts();

const tsFrame = (over: Partial<TailscaleStatusEvent> = {}): TailscaleStatusEvent =>
  ({
    serverId: 'ts-1',
    loggedIn: true,
    backendState: 'Running',
    expired: false,
    authURL: '',
    tailscaleIPs: [],
    peers: [],
    canShareFiles: false,
    waitingFileCount: 0,
    receivingFileCount: 0,
    unreadFileCount: 0,
    ...over,
  }) as TailscaleStatusEvent;

/** 等到断言成立或超时 —— 首帧水合是异步的（`.then` 一跳）。 */
const settle = (): Promise<void> => new Promise((r) => setTimeout(r, 0));
const ipFrame = (revision: number, loading: boolean, updatedAt = 100): IpInfoSnapshot => ({
  direct: null, proxy: null, revision, updatedAt, loading,
});

beforeEach(() => {
  bus.clear();
  toasts = [];
  proxyStatus = null;
  measurementSnapshot = null;
  measurementSnapshotMock.mockClear();
  pendingRaw = { added: [], modified: [], removed: [], restartDeferred: false };
  vpnSnapshot = { connected: false, openConnect: [], openVpn: [] };
  offSpy.mockClear();
  getStatusMock.mockClear();
  resetBuiltinMock.mockClear();
  registerAndroidStatusMock.mockClear();
  registerIosStatusMock.mockClear();
  registerPendingMock.mockClear();
  getPendingMock.mockClear();
  vpnGetStatusMock.mockClear();
  tailscaleStateExistsMock.mockClear();
  tailscaleGetStatusMock.mockClear();
  openExternalMock.mockClear();
  cancelLoginMock.mockClear();
  notifyDesktopMock.mockClear();
  setEnabledMock.mockClear();
  wiringHookSpy.mockClear();
  useAppStore.getState().reset();
  // Production reset preserves the backend's highest revision; each test instead
  // starts a new synthetic backend lifetime.
  useAppStore.setState({ ipInfoRevision: -1 });
  useVpnStatusStore.getState().replace(false, [], []);
  useSubscriptionProgressStore.setState({ progress: {} });
  useLatencyStore.setState({ latencyMap: {}, testedAt: {}, snapshot: null, projections: {}, currentProjections: {}, readError: false });
  useTailscaleLoginCacheStore.setState({ cache: {} });
  useTailscaleLoginProgressStore.setState({ attempts: {} });
  createListSeed = [];
  createListMock.mockClear();
  createStatusMock.mockClear();
  taildropSeed = [];
  taildropTasksMock.mockClear();
  useSubscriptionCreateOperationStore.setState({ snapshots: {}, trackedOperationIds: [], handledTerminalRevisions: {} });
  useTaildropTaskStore.setState({ tasks: {} });
  useMobileFormStore.setState({ stack: [] });
  exitProbeMock.mockClear();
  unlockCheckMock.mockClear();
  unlockGetMock.mockClear();
  ipPeekMock.mockClear();
  registerIpMock.mockClear();
});

// ─────────────────────────────────────────────────────────────────────────────
describe('① 首帧水合：冷启动时核可能已经在跑，初值必须自取', () => {
  it('offers one mobile repair after attaching to an existing VPN and closes only its own confirmation', async () => {
    const tags = ['geosite-cn'];
    proxyStatus = { running: false, iosSystemVpn: 'ready', errorCode: ProxyErrorCode.IOS_SESSION_ACTIVE, builtinRuleTags: tags };
    const off = startMobileAppWiring(t);
    try {
      await settle();
      const forms = useMobileFormStore.getState();
      const prompt = forms.stack[0];
      expect(prompt?.kind).toBe('confirm');
      if (prompt?.kind !== 'confirm') throw new Error('Expected a repair confirmation');
      expect(resolveConfirmText(prompt.payload.title, t as TFunction)).toBe('resources.repairBuiltinTitle');
      emit('error', { errorCode: ProxyErrorCode.BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED, builtinRuleTags: tags });
      expect(useMobileFormStore.getState().stack).toHaveLength(1);
      const another = forms.open({ kind: 'res-url' });
      proxyStatus = { running: false, iosSystemVpn: 'ready', builtinRuleTags: [] };
      await prompt.payload.onConfirm();
      expect(resetBuiltinMock).toHaveBeenCalledExactlyOnceWith('all', tags);
      expect(forms.hasInstance(prompt.instanceId)).toBe(false);
      expect(forms.hasInstance(another)).toBe(true);
      expect(toasts).toContainEqual({ channel: 'warning', msg: 'resources.repairBuiltinUnconfirmed' });
      expect(toasts.some((entry) => entry.channel === 'success')).toBe(false);
    } finally {
      off();
    }
  });

  it('水合连接态和 VPN；待应用监听就绪后读取最新差集', async () => {
    proxyStatus = { running: true, pid: 42 } as ProxyStatus;
    pendingRaw = { added: ['obsolete'], modified: [], removed: [], restartDeferred: false };
    vpnSnapshot = { connected: true, openConnect: [], openVpn: [] };
    let finishRegistration!: () => void;
    registerPendingMock.mockImplementationOnce(async (listener) => {
      await new Promise<void>((resolve) => { finishRegistration = resolve; });
      return channel<unknown>('pending')(listener);
    });

    const off = startMobileAppWiring(t);
    expect(getPendingMock).not.toHaveBeenCalled();
    pendingRaw = { added: ['a'], modified: [], removed: [], restartDeferred: false };
    emit('pending', pendingRaw);
    finishRegistration();
    await settle();

    // 正面等值，不是「非 null」：读回来的就是后端那一份。
    expect(useAppStore.getState().proxyStatus?.running).toBe(true);
    expect(useAppStore.getState().proxyStatus?.pid).toBe(42);
    expect(useAppStore.getState().pendingChanges.added).toEqual(['a']);
    expect(getPendingMock).toHaveBeenCalledTimes(1);
    expect(useVpnStatusStore.getState().connected).toBe(true);
    off();
  });

  it.each(['android', 'ios'] as const)('%s 监听登记后补读已变化的系统 VPN，关停只更新连接态', async (mobileOs) => {
    vi.stubGlobal('document', {
      documentElement: { dataset: { mobileOs } },
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    });
    const event = mobileOs === 'ios' ? 'iosVpnStatusChanged' : 'androidStatusChanged';
    const register = mobileOs === 'ios' ? registerIosStatusMock : registerAndroidStatusMock;
    let finishRegistration!: () => void;
    register.mockImplementationOnce(async (listener) => {
      await new Promise<void>((resolve) => { finishRegistration = resolve; });
      return channel<void>(event)(listener);
    });
    const off = startMobileAppWiring(t);
    try {
      expect(getStatusMock).not.toHaveBeenCalled();
      proxyStatus = mobileOs === 'ios' ? { running: false, iosSystemVpn: 'ready' } : { running: false, starting: true };
      emit(event, undefined);
      finishRegistration();
      await settle();
      expect(useAppStore.getState().proxyStatus).toEqual(proxyStatus);

      proxyStatus = { running: true };
      emit('lifecycle', { phase: 'ready' });
      await settle();
      expect(useAppStore.getState().proxyStatus).toEqual(proxyStatus);
      const priorUnlock = useAppStore.getState().unlock;
      const priorPendingReads = getPendingMock.mock.calls.length;

      proxyStatus = { running: false };
      emit(event, undefined);
      await settle();
      expect(useAppStore.getState().proxyStatus).toEqual(proxyStatus);
      expect(useAppStore.getState().unlock).toBe(priorUnlock);
      expect(getPendingMock).toHaveBeenCalledTimes(priorPendingReads);
    } finally {
      off();
      vi.unstubAllGlobals();
    }
    expect(bus.get(event)?.size).toBe(0);
  });

  it('回前台读回重连原因并清掉后台已应用的差集', async () => {
    const listeners = new Map<string, EventListener>();
    const fakeDocument = {
      visibilityState: 'hidden',
      addEventListener: (name: string, listener: EventListener) => listeners.set(name, listener),
      removeEventListener: (name: string, listener: EventListener) => {
        if (listeners.get(name) === listener) listeners.delete(name);
      },
    };
    vi.stubGlobal('document', fakeDocument);
    try {
      pendingRaw = { added: [], modified: ['applied-in-background'], removed: [], restartDeferred: true };
      const off = startMobileAppWiring(t);
      await settle();
      expect(useAppStore.getState().pendingChanges.modified).toEqual(['applied-in-background']);
      const before = getStatusMock.mock.calls.length;
      proxyStatus = { running: true, reconnectRequired: true } as ProxyStatus;
      pendingRaw = { added: [], modified: [], removed: [], restartDeferred: false };
      fakeDocument.visibilityState = 'visible';
      listeners.get('visibilitychange')?.(new Event('visibilitychange'));
      await settle();
      expect(getStatusMock.mock.calls.length).toBeGreaterThan(before);
      expect(useAppStore.getState().proxyStatus?.reconnectRequired).toBe(true);
      expect(useAppStore.getState().pendingChanges).toEqual(pendingRaw);
      off();
      expect(listeners.has('visibilitychange')).toBe(false);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('畸形差集载荷按空集降级、绝不抛（核未运行 / IPC 降级）', async () => {
    pendingRaw = {};
    const off = startMobileAppWiring(t);
    await settle();
    expect(useAppStore.getState().pendingChanges).toEqual({
      added: [],
      modified: [],
      removed: [],
      restartDeferred: false,
    });
    off();
  });
});

// ─────────────────────────────────────────────────────────────────────────────
describe('② 连接态：三条事件腿都把 proxyStatus 重拉到真值', () => {
  it.each(['started', 'stopped', 'lifecycle'] as const)('%s → refreshProxyStatus', async (name) => {
    const off = startMobileAppWiring(t);
    await settle();
    const before = getStatusMock.mock.calls.length;

    // 后端换了真值：事件只是信号，权威源是 getStatus。
    proxyStatus = { running: true, pid: 7 } as ProxyStatus;
    emit(name, name === 'lifecycle' ? { phase: 'ready' } : undefined);
    await settle();

    expect(getStatusMock.mock.calls.length).toBeGreaterThan(before);
    expect(useAppStore.getState().proxyStatus?.pid).toBe(7);
    off();
  });

  it('历史缺陷回放：不接这条腿时，起核之后 store 一动不动', async () => {
    // 反向对照 —— 证明上面那三条量的是接线，不是「store 自己会变」。
    proxyStatus = { running: true, pid: 7 } as ProxyStatus;
    emit('started', undefined);
    await settle();
    expect(useAppStore.getState().proxyStatus).toBeNull();
  });

  it('待应用事件读回真实债，停止后再次读取', async () => {
    const off = startMobileAppWiring(t);
    await settle();

    pendingRaw = { added: ['x'], modified: ['y'], removed: [], restartDeferred: true };
    emit('pending', {});
    await settle();
    expect(useAppStore.getState().pendingChanges.modified).toEqual(['y']);
    expect(useAppStore.getState().pendingChanges.restartDeferred).toBe(true);

    pendingRaw = { added: [], modified: [], removed: [], restartDeferred: false };
    const before = getPendingMock.mock.calls.length;
    emit('stopped', undefined);
    await settle();
    expect(getPendingMock.mock.calls.length).toBeGreaterThan(before);
    expect(useAppStore.getState().pendingChanges.modified).toEqual([]);
    off();
  });

  it('coalesces pending updates and keeps native evidence when old observations arrive after hot apply', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    let finishRead!: (value: unknown) => void;
    getPendingMock.mockImplementationOnce(() => new Promise((resolve) => { finishRead = resolve; }));
    emit('subAuto', { success: true });
    const inFlight = getPendingMock.mock.calls.length;

    const pending = { added: [], modified: [], removed: [], restartDeferred: true };
    const applied = { ...pending, restartDeferred: false };
    pendingRaw = applied;
    emit('pending', applied);
    const native: NativeRetirementDebt = { transactionId: 'native-A', runtimeGeneration: 7, selectionIntentGeneration: 9,
      retirementState: 'UNKNOWN', reason: { code: 'LISTENER_RETIREMENT_FAILED', path: 'inbounds' } };
    emit('pending', { ...pending, nativeRetirements: [native] });
    expect(useAppStore.getState().pendingChanges).toEqual({ ...applied, nativeRetirements: [native] });
    expect(getPendingMock).toHaveBeenCalledTimes(inFlight);
    finishRead({ ...pending, nativeRetirements: [native] });
    await settle();

    expect(useAppStore.getState().pendingChanges).toEqual({ ...applied, nativeRetirements: [native] });
    expect(getPendingMock).toHaveBeenCalledTimes(inFlight + 1);
    emit('pending', pending);
    await settle();
    expect(useAppStore.getState().pendingChanges).toEqual({ ...applied, nativeRetirements: [native] });
    off();
  });

  it('keeps the stop read when the old Core pending read finishes afterward', async () => {
    proxyStatus = { running: true, mainGeneration: 7 } as ProxyStatus;
    const off = startMobileAppWiring(t);
    await settle();
    const pending = { added: ['old'], modified: [], removed: [], restartDeferred: false };
    let finishRead!: (value: unknown) => void;
    getPendingMock.mockImplementationOnce(() => new Promise((resolve) => { finishRead = resolve; }));
    emit('subAuto', { success: true });

    let finishStopRead!: (value: unknown) => void;
    getPendingMock.mockImplementationOnce(() => new Promise((resolve) => { finishStopRead = resolve; }));
    proxyStatus = { running: false, mainGeneration: 8 } as ProxyStatus;
    emit('stopped', undefined);
    await settle();
    expect(finishStopRead).toBeUndefined();
    finishRead(pending);
    await settle();

    expect(useAppStore.getState().proxyStatus?.mainGeneration).toBe(8);
    expect(useAppStore.getState().pendingChanges).toEqual(pendingRaw);
    finishStopRead(pendingRaw);
    await settle();
    emit('pending', pending);
    await settle();
    expect(useAppStore.getState().pendingChanges).toEqual(pendingRaw);
    off();
  });
});

// ─────────────────────────────────────────────────────────────────────────────
/**
 * ②b 隐私态（W-16）—— 遮罩的**唯一**收敛点。
 *
 * 三条腿各修一个具体的洞：
 *  · 首帧水合：事件只推增量。锁着的时候 WebView 被系统回收重建（Android 上是常态），
 *    没有这一拍就会拿到一个**没有遮罩的解锁界面** —— 这把锁要挡的正是这种场景。
 *  · enter：闲置计时把后端的 `PRIVACY_MODE` 翻上去了，前端没人听 ⇒ 遮罩永远不出现。
 *  · exit：解锁成功后没人把遮罩收回去 ⇒ 密码对了界面也不解锁。
 *
 * 每条都带反向对照（不接这条腿时 store 一动不动），与 ② 组「历史缺陷回放」同一套写法。
 */
describe('②b 隐私态：水合 + 进/出两条事件都把 store 收敛到真值', () => {
  it('🔴 首帧水合：后端说「已锁」⇒ store 立刻是锁着的（WebView 重建那一档）', async () => {
    privacyModeSeed = true;
    const off = startMobileAppWiring(t);
    await settle();
    expect(
      useAppStore.getState().privacyMode,
      '重建之后拿到的是一个没有遮罩的解锁界面 —— 这把锁要挡的正是这种场景',
    ).toBe(true);
    off();
    privacyModeSeed = false;
  });

  it('enter / exit 两条事件各把 store 推到对应的那一档', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    expect(useAppStore.getState().privacyMode).toBe(false);
    emit('enterPrivacy', undefined);
    expect(useAppStore.getState().privacyMode, '进隐私态没人听 ⇒ 遮罩永远不出现').toBe(true);
    emit('exitPrivacy', undefined);
    expect(useAppStore.getState().privacyMode, '解锁之后没人收遮罩 ⇒ 密码对了界面也不解锁').toBe(
      false,
    );
    off();
  });

  it('反向对照：不接这条腿时，事件推不动 store（证明上面量的是接线）', () => {
    useAppStore.getState().setPrivacyMode(false);
    emit('enterPrivacy', undefined);
    expect(useAppStore.getState().privacyMode).toBe(false);
  });

  it('退订之后事件推不动（切窗/卸载不该留下一条会翻锁的订阅）', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    off();
    useAppStore.getState().setPrivacyMode(false);
    emit('enterPrivacy', undefined);
    expect(useAppStore.getState().privacyMode).toBe(false);
  });
});

// ─────────────────────────────────────────────────────────────────────────────
describe('③ Tailscale：原始帧整帧落 store，折叠登录态过判决门', () => {
  it('hydrates an observed iOS Ready edge once and fences changed config and generation', async () => {
    vi.stubGlobal('document', {
      documentElement: { dataset: { mobileOs: 'ios' } },
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
    });
    const config = (controlUrl: string) => ({
      servers: [{ id: 'ts-1', protocol: 'tailscale', tailscaleSettings: { controlUrl } }],
    }) as UserConfig;
    const configA = config('https://a.example.test');
    const configB = config('https://b.example.test');
    const digestA = await configContentDigest(configA);
    const digestB = await configContentDigest(configB);
    const observed = (generation: number, observedConfigDigest: string): TailscaleStatusSnapshot =>
      ({ connected: true, observedMainGeneration: generation, observedConfigDigest, statuses: [tsFrame()] });
    const ready = (mainGeneration: number): ProxyStatus => ({ running: false, iosSystemVpn: 'ready', mainGeneration });
    const currentFrame = () => {
      const state = useAppStore.getState();
      return iosObservedTailscaleByServer(state.iosObservedTailscaleStatuses, state)?.get('ts-1');
    };
    let finish!: (snapshot: TailscaleStatusSnapshot) => void;
    tailscaleGetStatusMock
      .mockResolvedValueOnce(observed(7, digestA))
      .mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }))
      .mockResolvedValueOnce(observed(8, digestB))
      .mockResolvedValueOnce(observed(10, digestA));
    const off = startMobileAppWiring(t);
    try {
      await settle();
      const beforeLogin = useAppStore.getState().tailscaleLoginStates;
      expect(tailscaleGetStatusMock).not.toHaveBeenCalled();
      proxyStatus = ready(7);
      emit('iosVpnStatusChanged', undefined);
      await settle();
      expect(tailscaleGetStatusMock).not.toHaveBeenCalled();
      await useAppStore.getState().acceptSelectionConfig(configA);
      await vi.waitFor(() => expect(currentFrame()?.backendState).toBe('Running'));
      expect(useAppStore.getState().tailscaleStatuses).toEqual({});
      expect(useAppStore.getState().tailscaleLoginStates).toBe(beforeLogin);
      expect(openExternalMock).not.toHaveBeenCalled();
      await useAppStore.getState().acceptSelectionConfig(structuredClone(configA));
      expect(currentFrame()?.backendState).toBe('Running');
      expect(tailscaleGetStatusMock).toHaveBeenCalledTimes(1);

      await useAppStore.getState().acceptSelectionConfig(configB);
      expect(currentFrame()).toBeUndefined();
      expect(tailscaleGetStatusMock).toHaveBeenCalledTimes(1);
      proxyStatus = ready(8);
      emit('iosVpnStatusChanged', undefined);
      await settle();
      await useAppStore.getState().acceptSelectionConfig(configA);
      await useAppStore.getState().acceptSelectionConfig(configB);
      finish(observed(8, digestB));
      await settle();
      expect(useAppStore.getState().iosObservedTailscaleStatuses).toBeNull();
      expect(tailscaleGetStatusMock).toHaveBeenCalledTimes(2);
      proxyStatus = ready(10);
      emit('iosVpnStatusChanged', undefined);
      await settle();
      expect(tailscaleGetStatusMock).toHaveBeenCalledTimes(3);
      expect(useAppStore.getState().iosObservedTailscaleStatuses).toBeNull();
      proxyStatus = { running: true, mainGeneration: 11 };
      emit('iosVpnStatusChanged', undefined);
      await settle();
      expect(currentFrame()).toBeUndefined();
    } finally {
      off();
      vi.unstubAllGlobals();
    }
  });

  it('definitive 帧：整帧写 tailscaleStatuses，且翻转登录态', async () => {
    const off = startMobileAppWiring(t);
    await settle();

    emit('tsStatus', tsFrame({ peers: [{ id: 'p1' }] as never }));
    expect(useAppStore.getState().tailscaleStatuses['ts-1']?.backendState).toBe('Running');
    // `peers` 必须留着：`deriveTsExitWarning` 的两条腿全靠它，丢了就在产品里永不可达。
    expect(useAppStore.getState().tailscaleStatuses['ts-1']?.peers).toHaveLength(1);
    expect(useAppStore.getState().tailscaleLoginStates['ts-1']).toBe(true);
    off();
  });

  it('启动过渡帧（Stopped + loggedIn:false）**不许**把已知的已登录翻成未登录', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    emit('tsStatus', tsFrame());
    expect(useAppStore.getState().tailscaleLoginStates['ts-1']).toBe(true);

    emit('tsStatus', tsFrame({ loggedIn: false, backendState: 'Stopped' }));
    // 原始帧照写（告警要的是控制面这一刻怎么说）……
    expect(useAppStore.getState().tailscaleStatuses['ts-1']?.backendState).toBe('Stopped');
    // ……但登录态保留上一次已知值（写穿进 localStorage 缓存 = 下次冷启动显示「需登录」）。
    expect(useAppStore.getState().tailscaleLoginStates['ts-1']).toBe(true);

    // 正面对照：控制面明说凭据不能用时，判决门放行、登录态确实翻得动。
    emit('tsStatus', tsFrame({ loggedIn: false, backendState: 'NeedsLogin' }));
    expect(useAppStore.getState().tailscaleLoginStates['ts-1']).toBe(false);
    off();
  });

  it('登录 URL：落 store + 开外部浏览器 + 系统通知；同一 URL 不重复触发', async () => {
    const off = startMobileAppWiring(t);
    await settle();

    emit('tsAuth', { url: 'https://login.example/a', serverId: 'ts-1', nodeName: 'n' });
    expect(useAppStore.getState().tailscaleAuthUrls['ts-1']).toBe('https://login.example/a');
    expect(openExternalMock).toHaveBeenCalledTimes(1);
    expect(notifyDesktopMock).toHaveBeenCalledWith('notify.tsLogin.title', 'notify.tsLogin.body');

    emit('tsAuth', { url: 'https://login.example/a', serverId: 'ts-1', nodeName: 'n' });
    expect(openExternalMock).toHaveBeenCalledTimes(1);

    // URL 变了仍要送达（去重的是「同一个 URL」，不是「这个节点」）。
    emit('tsAuth', { url: 'https://login.example/b', serverId: 'ts-1', nodeName: 'n' });
    expect(openExternalMock).toHaveBeenCalledTimes(2);
    off();
  });

  it('窗口进度事件喂当前 attempt：URL 可在面板 store 读到；旧 attempt 和取消后的迟到 URL 均无效', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    const progress = useTailscaleLoginProgressStore.getState();
    progress.begin('ts-1', 'attempt-a');
    emit('tsLoginProgress', { serverId: 'ts-1', attemptId: 'attempt-a', phase: 'awaitingAuth', url: 'https://login.example/a' });
    expect(useTailscaleLoginProgressStore.getState().attempts['ts-1']?.url).toBe('https://login.example/a');
    expect(useAppStore.getState().tailscaleAuthUrls['ts-1']).toBe('https://login.example/a');
    expect(openExternalMock).toHaveBeenCalledTimes(1);

    progress.begin('ts-1', 'attempt-b');
    emit('tsLoginProgress', { serverId: 'ts-1', attemptId: 'attempt-a', phase: 'awaitingAuth', url: 'https://login.example/late-a' });
    expect(useTailscaleLoginProgressStore.getState().attempts['ts-1']?.attemptId).toBe('attempt-b');
    expect(openExternalMock).toHaveBeenCalledTimes(1);
    emit('tsLoginProgress', { serverId: 'ts-1', attemptId: 'attempt-b', phase: 'cancelled', url: null });
    emit('tsLoginProgress', { serverId: 'ts-1', attemptId: 'attempt-b', phase: 'awaitingAuth', url: 'https://login.example/late-b' });
    emit('tsAuth', { url: 'https://login.example/main-late', serverId: 'ts-1', nodeName: 'n' });
    expect(useAppStore.getState().tailscaleAuthUrls['ts-1']).toBeUndefined();
    expect(openExternalMock).toHaveBeenCalledTimes(1);
    off();
  });

  it('translates a delayed login cleanup failure in the language active when it fails', async () => {
    let rejectCancel!: (error: Error) => void;
    cancelLoginMock.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectCancel = reject; }));
    let language = 'zh-CN';
    const off = startMobileAppWiring(key => `${language}:${key}`);
    try {
      await settle();
      useTailscaleLoginProgressStore.getState().begin('ts-1', 'bad-url');
      emit('tsLoginProgress', { serverId: 'ts-1', attemptId: 'bad-url', phase: 'awaitingAuth', url: 'file:///private' });
      expect(toasts).toEqual([]);
      language = 'en-US';
      rejectCancel(new Error('cancel failed'));
      await settle();
      expect(toasts).toContainEqual({ channel: 'warning', msg: 'en-US:ts.loginCancelFailed' });
    } finally {
      off();
    }
  });

  it('无效 URL 拒绝打开；全局 Running 和 AUTH 均不能升级请求，只接受绑定 producer 结果', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    const progress = useTailscaleLoginProgressStore.getState();
    progress.begin('ts-1', 'bad-url');
    emit('tsLoginProgress', { serverId: 'ts-1', attemptId: 'bad-url', phase: 'awaitingAuth', url: 'file:///secret' });
    expect(useTailscaleLoginProgressStore.getState().attempts['ts-1']?.reason).toBe('invalidAuthUrl');
    expect(openExternalMock).not.toHaveBeenCalled();
    expect(cancelLoginMock).toHaveBeenCalledWith('ts-1', 'bad-url');

    progress.begin('ts-1', 'main-core');
    const binding = { serverId: 'ts-1', attemptId: 'main-core', mainGeneration: 8, identityEpoch: 'epoch-A' };
    emit('tsLoginProgress', { ...binding, phase: 'mainCore', url: null });
    emit('tsStatus', tsFrame({ backendState: 'Starting', loggedIn: true, authURL: 'https://login.example/main' }));
    expect(useTailscaleLoginProgressStore.getState().attempts['ts-1']?.phase).toBe('mainCore');
    expect(openExternalMock).not.toHaveBeenCalled();
    emit('tsStatus', tsFrame({ backendState: 'Running', loggedIn: true, authURL: '' }));
    expect(useTailscaleLoginProgressStore.getState().attempts['ts-1']?.phase).toBe('mainCore');
    emit('tsLoginProgress', { ...binding, phase: 'awaitingAuth', url: 'https://login.example/bound' });
    expect(openExternalMock).toHaveBeenCalledTimes(1);
    emit('tsLoginProgress', { ...binding, phase: 'authorized', url: null });
    expect(useTailscaleLoginProgressStore.getState().attempts['ts-1']?.phase).toBe('authorized');
    emit('tsAuth', { url: 'https://login.example/late', serverId: 'ts-1', nodeName: 'n' });
    expect(openExternalMock).toHaveBeenCalledTimes(1);
    off();
  });

  it('无效 URL 的原生取消失败经全局宿主提示安全文案，且不重新开放链接', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    cancelLoginMock.mockRejectedValueOnce(new Error('private native path and token'));
    useTailscaleLoginProgressStore.getState().begin('ts-1', 'cancel-fails');
    emit('tsLoginProgress', { serverId: 'ts-1', attemptId: 'cancel-fails', phase: 'awaitingAuth', url: 'file:///private' });
    await settle();
    expect(cancelLoginMock).toHaveBeenCalledWith('ts-1', 'cancel-fails');
    expect(toasts).toContainEqual({ channel: 'warning', msg: 'ts.loginCancelFailed' });
    expect(toasts.some(({ msg }) => msg.includes('private native path'))).toBe(false);
    expect(openExternalMock).not.toHaveBeenCalled();
    off();
  });

  it('挂载兜底：只查 state 目录，空节点集不打 IPC', async () => {
    useAppStore.getState().setProxyStatus({ running: false });
    hydrateTailscaleStates([]);
    expect(tailscaleStateExistsMock).not.toHaveBeenCalled();

    tailscaleStateExistsMock.mockResolvedValueOnce({ 'ts-9': true });
    hydrateTailscaleStates(['ts-9']);
    await settle();
    expect(useAppStore.getState().tailscaleLoginStates['ts-9']).toBe(true);

    tailscaleStateExistsMock.mockResolvedValueOnce({ 'ts-9': false });
    hydrateTailscaleStates(['ts-9']);
    useAppStore.getState().setProxyStatus({ running: true });
    await settle();
    expect(useAppStore.getState().tailscaleLoginStates['ts-9']).toBe(true);
  });
});

// ─────────────────────────────────────────────────────────────────────────────
describe('④ OpenVPN 状态 → use-vpn-status-store（节点屏隧道健康读的就是它）', () => {
  it('帧到达即写 store', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    emit('openVpn', { serverId: 'ovpn-1', state: 'CONNECTED', stateText: '已连接' });
    expect(useVpnStatusStore.getState().openVpn['ovpn-1']?.state).toBe('CONNECTED');
    off();
  });

  it('停核清空快照（留着旧帧会让「核已停」这一屏还画着上一秒的隧道健康）', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    emit('openVpn', { serverId: 'ovpn-1', state: 'CONNECTED', stateText: '已连接' });
    emit('stopped', undefined);
    await settle();
    expect(useVpnStatusStore.getState().openVpn).toEqual({});
    off();
  });
});

// ─────────────────────────────────────────────────────────────────────────────
/**
 * ④b **无效节点 → `store.invalidNodes`**（批 18 接上；W-23 的形状）。
 *
 * 这条腿在本批之前是「读点在、写入方一个都没有」：节点屏一直读 `invalidNodes` 算
 * `invalidNodeIndex`、把剔除理由渲染成常驻 `.mn-note`，而 `onInvalidNodes` 登记着不接 ⇒
 * 那一格**恒不出现**（不是坏了，是永远不会亮）。
 *
 * 本组是**行为**判据，不是源码级：effect 体是普通函数，喂假 IPC 能真跑。源码级那一半
 * （「登记表里没留僵尸」＋「订阅真的写了 store」）在 ⑫。
 */
describe('④b 无效节点 → store.invalidNodes（节点屏那条剔除理由读的就是它）', () => {
  it('帧到达即写 store', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    emit('invalidNodes', [{ id: 's1', tag: 'HK03', reason: 'detour-cascade' }] as InvalidNodeInfo[]);
    expect(useAppStore.getState().invalidNodes.map((n) => n.id)).toEqual(['s1']);
    off();
  });

  it('空帧整表覆盖（节点改好了那一格必须灭，不能留着上一轮的红字）', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    emit('invalidNodes', [{ id: 's1', tag: 'HK03', reason: 'detour-cascade' }] as InvalidNodeInfo[]);
    emit('invalidNodes', [] as InvalidNodeInfo[]);
    expect(useAppStore.getState().invalidNodes).toEqual([]);
    off();
  });

  it('退订之后推不动（负面断言带正面对照）', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    emit('invalidNodes', [{ id: 's1', tag: 'HK03', reason: 'detour-cascade' }] as InvalidNodeInfo[]);
    expect(useAppStore.getState().invalidNodes).toHaveLength(1);
    off();
    emit('invalidNodes', [{ id: 's2', tag: 'JP01', reason: 'control-url-ip' }] as InvalidNodeInfo[]);
    expect(
      useAppStore.getState().invalidNodes.map((n) => n.id),
      '退订之后事件还推得动 —— 切窗/卸载会留下一条仍在写 store 的订阅',
    ).toEqual(['s1']);
  });
});

// ─────────────────────────────────────────────────────────────────────────────
describe('⑤ 订阅进度：后台 scheduler 那条腿没有任何前端调用点可挂，只能走事件', () => {
  it('过程帧写进 store，终态帧删键', async () => {
    const off = startMobileAppWiring(t);
    await settle();

    emit('subProgress', { subscriptionId: 'sub-1', phase: 'fetching' } as SubscriptionUpdateProgress);
    expect(useSubscriptionProgressStore.getState().progress['sub-1']?.phase).toBe('fetching');

    emit('subProgress', { subscriptionId: 'sub-1', phase: 'done' } as SubscriptionUpdateProgress);
    expect(useSubscriptionProgressStore.getState().progress['sub-1']).toBeUndefined();
    off();
  });

  it('自动更新结果 → 拉一次差集（它会改节点集，而 PUSH 与本事件异步并行）', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    const before = getPendingMock.mock.calls.length;
    emit('subAuto', { success: false });
    await settle();
    expect(getPendingMock.mock.calls.length).toBeGreaterThan(before);
    off();
  });
});

// ─────────────────────────────────────────────────────────────────────────────
describe('⑥ 代理错误 → 与桌面同一份路由表（toast + 系统通知 + 刷连接态）', () => {
  it('崩溃腿：刷连接态 + error toast + 系统通知', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    const before = getStatusMock.mock.calls.length;

    emit('error', { errorCode: 'PROCESS_EXITED' });
    await settle();

    expect(getStatusMock.mock.calls.length).toBeGreaterThan(before);
    expect(toasts[toasts.length - 1]?.channel).toBe('error');
    expect(notifyDesktopMock).toHaveBeenCalledWith('notify.proxyError.title', 'notify.proxyError.body');
    off();
  });

  it('出口误导腿：**不**刷连接态（活核不许被标成已停），只报警告', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    const before = getStatusMock.mock.calls.length;

    emit('error', { errorCode: 'EXIT_MISMATCH' });
    await settle();

    expect(getStatusMock.mock.calls.length).toBe(before);
    expect(toasts[toasts.length - 1]?.channel).toBe('warning');
    off();
  });

  it('反向对照：`STARTUP_FAILED` 刻意不路由（发起方自己会报，两处都报 = 弹两遍）', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    toasts = [];
    notifyDesktopMock.mockClear();
    emit('error', { errorCode: 'STARTUP_FAILED' });
    await settle();
    expect(toasts).toEqual([]);
    expect(notifyDesktopMock).not.toHaveBeenCalled();
    off();
  });
});

// ─────────────────────────────────────────────────────────────────────────────
/**
 * ⑥.2 **后端自驱地改变了「流量走哪」，而界面上什么都没变**的两条腿。
 *
 * 两条都是 2026-09-06 复审 major 补接的：桌面 `App.tsx` 有、移动端既没移植也不在头注那张判定表里，
 * 而两条的开关都露在移动端设置页上、后端 emit 无任何 `#[cfg]` 门控 ⇒ 在 Android 上真会发。
 * 不接它们的产品表现，与 W-27 移植的那条 2026-07-20 事故同型：**语义变了、首页零呈现**。
 */
describe('⑥.2 登录期出口让位 / 自动换节点：后端改了出口，用户得知道', () => {
  it('让位生效 → 一条「已临时直连」（此刻流量是明文直连，首页却仍显示走着组网出口）', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    toasts = [];
    emit('meshFallback', { engaged: true });
    expect(toasts).toEqual([{ channel: 'info', msg: 'nodes.meshLoginFallbackTitle' }]);
    off();
  });

  it('同出口就绪切回（带 serverName）→ 一条「已切回」', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    toasts = [];
    emit('meshFallback', { engaged: false, serverName: '东京-1' });
    expect(toasts).toEqual([{ channel: 'success', msg: 'nodes.meshLoginFallbackRestored' }]);
    off();
  });

  it('反向对照：切走出口的静默复位（engaged=false 且无 serverName）**不弹**', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    toasts = [];
    emit('meshFallback', { engaged: false });
    // 弹了就会误报「已切回 XXX」——用户根本没切回去。
    expect(toasts).toEqual([]);
    off();
  });

  for (const cause of AUTO_SELECT_CAUSES) {
    it(`confirmed ${cause} event preserves its cause on the mobile app subscription`, async () => {
      const off = startMobileAppWiring(t);
      await settle(); toasts = [];
      const before = getStatusMock.mock.calls.length;
      emit('autoSwitch', { cause, leg: cause === 'failover' ? 'failover' : 'select', reason: cause === 'failover' ? 'connectivity' : cause, oldServerName: 'previous', newServerName: 'actual', latency: 88 });
      await settle();
      expect(getStatusMock.mock.calls.length).toBeGreaterThan(before);
      expect(toasts).toEqual([{ channel: 'success', msg: `autoSelect.event.${cause}` }]);
      expect(notifyDesktopMock).not.toHaveBeenCalled();
      off();
    });
  }

  it('自动换节点 → 重拉连接态 + 一条 toast（不然首页节点名会静默变成另一个）', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    toasts = [];
    const before = getStatusMock.mock.calls.length;
    emit('autoSwitch', { reason: 'unreachable', newServerName: '新加坡-2', latency: 88 });
    await settle();
    expect(getStatusMock.mock.calls.length, '没重拉连接态 ⇒ 出口名/国旗要等 30s 兜底才收敛').toBeGreaterThan(
      before,
    );
    expect(toasts).toEqual([{ channel: 'success', msg: 'autoSelect.event.unknown' }]);
    // 刻意不发系统通知（同 `onAutoUpdate` 的口径：结果本身是常驻呈现，通知留给「不看就错过」的那类）。
    expect(notifyDesktopMock).not.toHaveBeenCalled();
    off();
  });
});

// ─────────────────────────────────────────────────────────────────────────────
describe('⑦ 生命周期：兜底轮询在、退订之后一切归零', () => {
  afterEach(() => vi.useRealTimers());

  it('30s 连接兜底只重试失败的差集读取，卸载后停止', async () => {
    vi.useFakeTimers();
    proxyStatus = { running: true, mainGeneration: 7 } as ProxyStatus;
    const empty = pendingRaw;
    const off = startMobileAppWiring(t);
    try {
      await vi.advanceTimersByTimeAsync(0);
      const beforeStatus = getStatusMock.mock.calls.length;
      const beforePending = getPendingMock.mock.calls.length;
      const debt = { added: ['saved-node'], modified: [], removed: [], restartDeferred: false };

      pendingRaw = debt;
      getPendingMock.mockRejectedValueOnce(new Error('temporarily unavailable'));
      emit('pending', debt);
      await vi.advanceTimersByTimeAsync(MOBILE_STATUS_POLL_MS - 1);
      expect(getPendingMock).toHaveBeenCalledTimes(beforePending + 1);
      expect(useAppStore.getState().pendingChanges).toEqual(empty);

      await vi.advanceTimersByTimeAsync(1);
      expect(getStatusMock.mock.calls.length).toBeGreaterThan(beforeStatus);
      expect(getPendingMock).toHaveBeenCalledTimes(beforePending + 2);
      expect(useAppStore.getState().pendingChanges).toEqual(debt);
      await vi.advanceTimersByTimeAsync(MOBILE_STATUS_POLL_MS);
      expect(getPendingMock).toHaveBeenCalledTimes(beforePending + 2);

      pendingRaw = empty;
      getPendingMock.mockRejectedValueOnce(new Error('temporarily unavailable'));
      emit('pending', empty);
      await vi.advanceTimersByTimeAsync(0);
      expect(useAppStore.getState().pendingChanges).toEqual(debt);
      await vi.advanceTimersByTimeAsync(MOBILE_STATUS_POLL_MS);
      expect(useAppStore.getState().pendingChanges).toEqual(empty);

      getPendingMock.mockRejectedValueOnce(new Error('temporarily unavailable'));
      emit('pending', debt);
      await vi.advanceTimersByTimeAsync(0);
      expect(registerPendingMock).toHaveBeenCalledTimes(1);
    } finally {
      off();
    }
    const beforeDispose = getPendingMock.mock.calls.length;
    await vi.advanceTimersByTimeAsync(MOBILE_STATUS_POLL_MS);
    expect(getPendingMock).toHaveBeenCalledTimes(beforeDispose);
    expect(bus.get('pending')?.size).toBe(0);
  });

  it('退订前推得动、退订后推不动（负面断言带正面对照）', async () => {
    vi.useFakeTimers();
    const off = startMobileAppWiring(t);
    await vi.advanceTimersByTimeAsync(0);

    // 正面对照：同一条发射路径在退订**之前**确实改变了 store。
    emit('tsStatus', tsFrame({ serverId: 'ts-2' }));
    expect(useAppStore.getState().tailscaleStatuses['ts-2']).toBeDefined();

    off();
    expect(offSpy.mock.calls.length).toBeGreaterThanOrEqual(12);
    for (const [, set] of bus) expect(set.size).toBe(0);

    emit('tsStatus', tsFrame({ serverId: 'ts-3' }));
    expect(useAppStore.getState().tailscaleStatuses['ts-3']).toBeUndefined();

    // 定时器也要停：退订后再走 10 个周期，一次 IPC 都不许打。
    const before = getStatusMock.mock.calls.length;
    await vi.advanceTimersByTimeAsync(MOBILE_STATUS_POLL_MS * 10);
    expect(getStatusMock.mock.calls.length).toBe(before);
  });
});

// ─────────────────────────────────────────────────────────────────────────────
describe('⑧ 接线：MobileApp 真的挂了这条腿（渲染期可观测，不是源码扫描）', () => {
  it('渲染 MobileApp 恰好调一次 useMobileAppWiring', () => {
    expect(wiringHookSpy).not.toHaveBeenCalled();
    renderToStaticMarkup(<MobileApp />);
    expect(wiringHookSpy).toHaveBeenCalledTimes(1);
  });
});

// ─────────────────────────────────────────────────────────────────────────────
describe('⑨ 配置对账：删掉的实体，其派生缓存跟着走', () => {
  const config = (serverIds: string[], subIds: string[]): UserConfig =>
    ({
      servers: serverIds.map((id) => ({ id, name: id })),
      subscriptions: subIds.map((id) => ({ id, name: id })),
    }) as unknown as UserConfig;

  beforeEach(() => {
    useAppStore.setState({
      tailscaleLoginStates: { keep: true, gone: false },
      tailscaleAuthUrls: { keep: 'u', gone: 'u' },
    });
    useLatencyStore.setState({ latencyMap: { keep: 1, gone: 2 }, testedAt: { keep: 1, gone: 2 } });
    useSubscriptionProgressStore.setState({
      progress: {
        's-keep': { subscriptionId: 's-keep', phase: 'failed' } as SubscriptionUpdateProgress,
        's-gone': { subscriptionId: 's-gone', phase: 'failed' } as SubscriptionUpdateProgress,
      },
    });
  });

  it('config 到达后逐个 store 驱逐（长会话里这些表只增不减就是泄漏）', () => {
    reconcileEntityCaches(config(['keep'], ['s-keep']));
    expect(Object.keys(useAppStore.getState().tailscaleLoginStates)).toEqual(['keep']);
    expect(Object.keys(useLatencyStore.getState().latencyMap)).toEqual(['keep']);
    expect(Object.keys(useSubscriptionProgressStore.getState().progress)).toEqual(['s-keep']);
  });

  it('反向对照：`config === null` 是「尚未水合」，**一个键都不许清**', () => {
    reconcileEntityCaches(null);
    // 清了的话，冷启动秒显用的持久登录缓存会被误删（那份缓存是代理关着时唯一的登录态来源）。
    expect(Object.keys(useAppStore.getState().tailscaleLoginStates).sort()).toEqual(['gone', 'keep']);
    expect(Object.keys(useSubscriptionProgressStore.getState().progress).sort()).toEqual([
      's-gone',
      's-keep',
    ]);
  });
});

// ─────────────────────────────────────────────────────────────────────────────
/**
 * ⑪ **挂载面门** —— 「hook / 组件体里**真的**建了那条订阅」。
 *
 * 2026-09-06 三条复审同时点名的 blocker：本批**唯一**的承重接缝
 * （`useMobileAppWiring` 体内那条 `useEffect(() => startMobileAppWiring(...), [])`）一道门都没有 ——
 * ⑧ 把 hook 整个 `vi.mock` 成 spy，①–⑦ 直接调 `startMobileAppWiring(t)`，跟 hook 挂没挂无关。
 * 实测（复审的 M-A）：把那条 effect 换成空 effect，全门照绿，而生产上移动端一条 app 级订阅都不挂。
 * `MobileToaster` 那一侧同形（复审 M-B）。
 *
 * 判法：渲染真 hook / 真组件，把 `useEffect` 记下的回调手动跑一遍，再驱动同一个假后端看 store 动没动；
 * 跑完 cleanup 再发一帧，store 必须不动（订阅建了不退是另一种泄漏）。
 */
describe('⑪ 挂载面：hook / 组件体里的 effect 真的建起那条订阅', () => {
  /** 渲染一次，跑掉这次渲染记下的全部 effect，返回它们交回的 cleanup。 */
  const runEffects = (element: ReactElement, cleanups: Array<() => void> = []): Array<() => void> => {
    effects.length = 0;
    renderToStaticMarkup(element);
    for (const effect of effects.splice(0)) {
      const cleanup = effect();
      if (typeof cleanup === 'function') cleanups.push(cleanup);
    }
    return cleanups;
  };

  it('`useMobileAppWiring` 的 effect 挂上 app 级订阅与通知开关，并把退订交回去', async () => {
    const { useMobileAppWiring } = await vi.importActual<typeof import('./app-wiring')>('./app-wiring');
    function Probe(): null {
      useMobileAppWiring();
      return null;
    }
    // React runs effects only in a browser; this node suite runs them manually.
    const windowStub: Pick<Window, '__polarisReadPrivacyPolicyReady'> = {};
    const cleanups: Array<() => void> = [];
    vi.stubGlobal('window', windowStub);
    try {
      runEffects(<Probe />, cleanups);
      await settle();
      expect(windowStub.__polarisReadPrivacyPolicyReady).toEqual(expect.any(Function));
      expect(setEnabledMock, '通知总开关没人同步 —— 设置页那个开关写进 config 后没有消费方').toHaveBeenCalled();

      proxyStatus = { running: true, pid: 7 } as ProxyStatus;
      emit('started', undefined);
      await settle();
      expect(
        useAppStore.getState().proxyStatus?.pid,
        'hook 的 effect 没有挂上 `startMobileAppWiring` —— 按下连接、后端真起了核，首页恒「未连接」',
      ).toBe(7);

      for (const cleanup of cleanups.splice(0)) cleanup();
      expect(windowStub.__polarisReadPrivacyPolicyReady).toBeUndefined();
      proxyStatus = { running: true, pid: 8 } as ProxyStatus;
      emit('started', undefined);
      await settle();
      expect(useAppStore.getState().proxyStatus?.pid, 'effect 没有把退订闭包交回去').toBe(7);
    } finally {
      try {
        for (const cleanup of cleanups) cleanup();
      } finally {
        vi.unstubAllGlobals();
      }
    }
  });

  it('`MobileToaster` 的 effect 把 toast 门面接到宿主上，并把恢复腿交回去', async () => {
    const { MobileToaster } = await import('./MobileToaster');
    try {
      toast.info('before-host');
      expect(toasts.map((x) => x.msg)).toEqual(['before-host']);
      const cleanups = runEffects(<MobileToaster />);
      expect(cleanups.length, '宿主的 effect 没有交回恢复腿').toBeGreaterThan(0);
      toast.info('after-host');
      expect(
        toasts.map((x) => x.msg),
        '宿主组件不再注入门面 —— `toast.*` 仍落在原来的实现上，移动端那批反馈全部退回 console',
      ).toEqual(['before-host']);
      for (const cleanup of cleanups) cleanup();
    } finally {
      installTestToasts();
    }
  });

  it('🔴 `MobileApp` 无条件挂着 `<MobileFormHost />`：栈上有一层时它真的画出来（批 2 的总承重接缝）', () => {
    useMobileFormStore.setState({
      stack: [
        {
          kind: 'confirm',
          instanceId: 'probe',
          payload: { title: 'probe-title', message: 'probe-message', onConfirm: () => {} },
        },
      ],
    });
    Object.assign(useMobileFormStore.getInitialState(), useMobileFormStore.getState());
    try {
      expect(
        renderToStaticMarkup(<MobileApp />),
        '表单宿主没挂（或被一个条件守住了）—— 批 2 的全部表单点下去零反应',
      ).toContain('probe-message');
    } finally {
      useMobileFormStore.setState({ stack: [] });
      Object.assign(useMobileFormStore.getInitialState(), useMobileFormStore.getState());
    }
  });
});

// ─────────────────────────────────────────────────────────────────────────────
/**
 * ⑫ **桌面订阅覆盖面对差** —— `app-wiring.ts` 头注那张「桌面 ~25 条 effect 逐条判定」表由门维护。
 *
 * 2026-09-06 复审 major：那张表自称覆盖桌面全部 ~25 条，实测**漏了两条**
 * （`onMeshLoginFallback` / `onAutoNodeSwitched`）—— 既没移植，也不在表里，而两条的开关都露在
 * 移动端设置页上、后端 emit 无 `#[cfg]` 门控。漏的原因不是判错，是**没人把两张清单对过差**。
 *
 * 判据：从桌面 `App.tsx` 抓出全部订阅形态的调用，逐个问「移动树里有没有调用点」。
 * 有 ⇒ 已接（不必登记）；没有 ⇒ **必须**在下面这张表里带理由登记。两边求并集必须恰等于桌面那一份，
 * 少一个（新订阅没判）与多一个（登记表里留了僵尸）都红。
 *
 * # 2026-09-06 第二次扩面：**订阅形态之外的 app 级腿**
 *
 * 上一版的取材面只有 `api.<域>.on<X>(` 与 `subscribe<X>(` 两种形态，而 `app-wiring.ts` 头注那张
 * 「桌面 ~25 条 effect 逐条判定」表里有**四条根本不长这个样子**：`useSystemProxyLivePolling()` /
 * `initTooltips()` / `useIdlePrivacyLock()` / 界面语言水合。它们在表里被人判过，
 * 但**没有任何门在数它们** —— 桌面再加一条这种形态的 app 级腿，⑫ 一声不吭。
 *
 * 补上的第二个取材面是**结构性**的、不是又一张措辞白名单：
 * 「`App.tsx` 从**仓内**（`@/…` / 相对路径）import 进来、并且**真的调用了**的每一个符号」。
 * 它按构造覆盖任何形态 —— hook、`init*`、`subscribe*`、`hydrate*`、自造门面全在内，
 * 而 React 内建（从 `'react'` import）与纯类型 import 天然在外。
 *
 * # 射程自曝
 *
 *  · 订阅面认两种形态：`api.<域>.on<X>(` 与 `subscribe<X>(`。桌面若把订阅**内联**成
 *    `window.__TAURI__.event.listen(...)` 这种不经门面的写法，订阅面看不见 —— 但只要它是
 *    从仓内 import 进来调用的，第二个面就抓得到。两个面都抓不到的只剩「在 `App.tsx` 里就地
 *    定义、就地调用、不经任何 import」这一种。
 *  · 「移动树里有调用点」用的是 `@/test/call-sites.test-support` 的共用谓词（声明行不算）。它证明源码里写了这次订阅，
 *    「订阅真的建起来了」由 ⑪ 与 ①–⑦ 分别守。
 *  · 本门**不问**「移动端读的那格状态有没有人写」—— 一条被登记成「不接」的订阅，只要没人注意到
 *    有屏在读它写的那格，本门照绿。`onInvalidNodes` 就曾这样
 *    在本门的登记表里躺了一版（理由还写着「没人读」这句假话），2026-09-13（批 18）接上，
 *    登记随之删掉，正面事实断言见本组最后那条 it。
 */
describe('⑫ 桌面那批 app 级订阅：要么移植了，要么在表里登记了不移植的理由', () => {
  const MOBILE_DIR = fileURLToPath(new URL('.', import.meta.url));
  const UI_SRC = fileURLToPath(new URL('..', import.meta.url));

  const walk = (dir: string, out: string[] = []): string[] => {
    for (const entry of readdirSync(dir).sort()) {
      const full = join(dir, entry);
      if (statSync(full).isDirectory()) walk(full, out);
      // 🔴 `IS_TEST_ONLY_MODULE`，不是就地的 `/\.(test|spec)\./`（2026-09-06 实测的一次**假绿**）：
      // 四屏对差登记表 `*.test-support.ts` 里写着 `subscribeSubscriptionProgressEvents()` 这样的**锚文本**，
      // 旧口径把它当成了移动树里的一个调用点 —— 于是把 `app-wiring.ts` 那条订阅整行删掉，
      // ⑩ 与 ⑫ 照样全绿。判据被别人的判据喂饱，和被自己的注释喂饱是同一种病。
      else if (/\.tsx?$/.test(full) && !IS_TEST_ONLY_MODULE.test(full)) out.push(full);
    }
    return out;
  };
  const MOBILE_SOURCES = new Map(
    walk(MOBILE_DIR).map((f) => [relative(UI_SRC, f), stripComments(readFileSync(f, 'utf8'))]),
  );

  const APP_TSX = stripComments(readFileSync(join(UI_SRC, 'App.tsx'), 'utf8'));

  /** 桌面 `App.tsx` 上的订阅形态：聚合门面的 `on<X>(` 与具名的 `subscribe<X>(`。 */
  const desktopSubscriptions = (source: string): string[] => {
    const names = new Set<string>();
    for (const m of source.matchAll(/\bapi\s*\.\s*[a-zA-Z]+\s*\.\s*(on[A-Z]\w*)\s*\(/g)) names.add(m[1]);
    for (const m of source.matchAll(/(?<![\w$.])(subscribe[A-Z]\w*)\s*\(/g)) names.add(m[1]);
    return [...names].sort();
  };

  /**
   * 第二个取材面：`App.tsx` 从**仓内**（`@/…` / 相对路径）import 进来、并且真的调用了的符号。
   * 按构造覆盖 hook / `init*` / `hydrate*` / 自造门面等一切形态；React 内建与纯类型 import 天然在外
   * （前者不是从仓内 import，后者带 `import type`）。
   */
  const desktopAppLegs = (source: string): string[] => {
    const imported = new Set<string>();
    for (const m of source.matchAll(/import\s+(type\s+)?\{([^}]*)\}\s+from\s+'([^']+)'/g)) {
      if (m[1] || !/^[@.]/.test(m[3])) continue;
      for (const part of m[2].split(',')) {
        const name = part.trim().split(/\s+as\s+/).pop()!.trim();
        if (/^[A-Za-z_$][\w$]*$/.test(name)) imported.add(name);
      }
    }
    for (const m of source.matchAll(/import\s+([A-Za-z_$][\w$]*)\s+from\s+'([^']+)'/g)) {
      if (/^[@.]/.test(m[2])) imported.add(m[1]);
    }
    return [...imported]
      .filter((name) => new RegExp(`(?<![\\w$.])${name}\\s*\\(`).test(source))
      .sort();
  };

  /**
   * **不移植**的登记表：`[名字, 理由]`。理由必须点名「为什么移动端接了也没有消费者 / 没有对象」，
   * 不许写「本批不做」——那是排期，不是判定。
   */
  const NOT_PORTED: ReadonlyArray<readonly [string, string]> = [
    ['onSystemProxyResidual', '移动端接管方式恒为 TUN，系统代理这个对象在 Android 上不存在'],
    ['onNetworkAvailabilityChangedReady', '此事件只发给桌面主窗口，移动端沿用系统网络指示'],
    ['subscribeSpeedTestProgressToast', '移动端通过runId会话store与行内进度消费同样事件；不重复显示桌面的sticky toast'],
    // ── 2026-09-06 第二次扩面抓出来的七条：它们不长成订阅的样子，此前整条掉在取材面外 ──
    ['useSystemProxyLivePolling', '移动端接管方式恒为 TUN（`MobileHomeScreen.MOBILE_TAKEOVER`），systemProxy 档在 Android 上连入站都不发；那条轮询每轮 exec `networksetup`/`gsettings`/`reg`，在这里既无对象也无消费者'],
    ['useIdlePrivacyLock', '隐私锁在移动端不存在：`privacyMode` 在 Android 上三个生产端（托盘「立即锁定」/ idle 计时 / 本窗解锁）一个都不在移动入口上。设置页 `privacyLockAbsent` 那句是它的用户可见面'],
    ['initTooltips', '引擎是 `data-tip` 的 hover 委托，触屏没有 hover。移动端按 IA §4.12 把桌面的 `data-tip` 一律落成常驻行，全树零 `data-tip` ⇒ 挂上它连一个委托目标都没有'],
    ['openTrackedSubscriptionCreateRecovery', '它往**桌面** `dialog-store` 的栈里压一个 `sub-create-task` 弹窗，移动端没有那个宿主。同一条判据（按 kind + operationId 去重、只为本机追踪的操作开）落在移动端自己的栈上：`forms/form-store.ts#openMobileSubscriptionCreateRecovery`，开的是 `SubCreateTaskPanel`（2026-09-25 ζ 批 A8）'],
  ];

  const DESKTOP_SUBSCRIPTIONS = desktopSubscriptions(APP_TSX);
  const DESKTOP_LEGS = desktopAppLegs(APP_TSX);
  const DESKTOP = [...new Set([...DESKTOP_SUBSCRIPTIONS, ...DESKTOP_LEGS])].sort();
  const ported = DESKTOP.filter((name) => callSitesIn(MOBILE_SOURCES, name).length > 0);
  const registered = NOT_PORTED.map(([name]) => name);

  it('⓪ 谓词自检（合成样本）：共用调用点谓词不认声明行与注释，两个桌面取材谓词分得清「订阅 / app 级腿」与别的调用', () => {
    for (const [name, line, expected] of CALL_SITE_FIXTURE) {
      expect(isCallSiteLine(name, line), `${name} @ ${line}`).toBe(expected);
    }
    expect(stripComments('/* refreshProxyStatus() */\nconst x = 1;')).not.toContain('refreshProxyStatus');
    const synthetic = new Map([
      ['mobile/synthetic.ts', 'export function onlyDeclared(x: number): number {\n  return x;\n}\n'],
    ]);
    expect(callSitesIn(synthetic, 'onlyDeclared')).toEqual([]);
    const withCall = new Map([...synthetic, ['mobile/caller.ts', 'void onlyDeclared(1);\n']]);
    expect(callSitesIn(withCall, 'onlyDeclared')).toEqual(['mobile/caller.ts:1']);
    // 仓内 import 且调用的认得出；React 内建（非仓内）与纯类型 import 不认。
    expect(desktopAppLegs("import { initTooltips } from '@/lib/tooltip-engine';\ninitTooltips();")).toEqual([
      'initTooltips',
    ]);
    expect(desktopAppLegs("import { useEffect } from 'react';\nuseEffect(() => {});")).toEqual([]);
    expect(desktopAppLegs("import type { UserConfig } from '@/contracts/types';\nUserConfig();")).toEqual([]);
    expect(desktopAppLegs("import { neverCalled } from '@/lib/x';\nconst a = neverCalled;")).toEqual([]);
    // 两种订阅形态都认得出，且不误吞普通调用。
    expect(desktopSubscriptions('const off = api.proxy.onStarted(() => {});')).toEqual(['onStarted']);
    expect(desktopSubscriptions('useEffect(() => subscribeLatencyEvents(), []);')).toEqual([
      'subscribeLatencyEvents',
    ]);
    expect(desktopSubscriptions('void api.proxy.getStatus();')).toEqual([]);
  });

  it('每一条桌面订阅要么在移动树里有调用点，要么在登记表里带理由', () => {
    const unjudged = DESKTOP.filter((n) => !ported.includes(n) && !registered.includes(n));
    expect(
      unjudged,
      '桌面这些 app 级订阅在移动端**既没接、也没登记**。逐条判：接上它，或补一行到 NOT_PORTED\n' +
        '（2026-09-06 就是这么漏掉 onMeshLoginFallback / onAutoNodeSwitched 两条的）：\n' +
        unjudged.join('\n'),
    ).toEqual([]);
  });

  it('登记表里不留僵尸：登记为「不接」的，移动树里就不许有调用点', () => {
    const contradicting = registered.filter((n) => ported.includes(n));
    expect(
      contradicting,
      '这些名字登记着「不接」，移动树里却有调用点 —— 要么接上了忘了删登记，要么名字撞车了：\n' +
        contradicting.join('\n'),
    ).toEqual([]);
    const stale = registered.filter((n) => !DESKTOP.includes(n));
    expect(stale, `桌面上已经没有这些订阅了，登记表该删：\n${stale.join('\n')}`).toEqual([]);
  });
});

// ─────────────────────────────────────────────────────────────────────────────
/**
 * ⑬ ζ 批两条「曾经登记为不接」的应用级腿（2026-09-25）：订阅创建操作水合 + 恢复面（A8）、
 * Taildrop 发件任务事件（A12）。
 *
 * 两条原来的理由形状相同 ——「唯一的消费者是一张短命面板，面板活着时自持进度」。代价是：
 *  · A8：进程被回收 / WebView 重建之后，那次创建仍在后端跑（或已跑完），而移动端找不回来；
 *  · A12：发件进行中进度不会自己跳，面板关掉再打开也只是再拉一次当时的快照。
 * 每条都带反向对照（不跑接线时同一帧推不动 store / 不开恢复面），与 ② 组同一套写法。
 */
describe('⑬ 订阅创建恢复面 + Taildrop 发件进度：应用级订阅真的挂上、真的往 store 写', () => {
  const createSnap = (over: Partial<SubscriptionCreateSnapshot> = {}): SubscriptionCreateSnapshot => ({
    operationId: 'op-1',
    revision: 1,
    phase: 'fetching',
    terminal: false,
    ...over,
  });
  const taskSnap = (over: Partial<TaildropTaskSnapshot> = {}): TaildropTaskSnapshot =>
    ({
      taskId: 'task-1',
      serverId: 'ts-1',
      peerStableId: 'peer',
      phase: 'sending',
      files: [],
      sentBytes: 10,
      totalBytes: 100,
      revision: 1,
      updatedAtMs: 1,
      ...over,
    }) as TaildropTaskSnapshot;
  const recoveryOps = (): string[] =>
    useMobileFormStore
      .getState()
      .stack.flatMap((e) => (e.kind === 'sub-create-task' ? [e.operationId] : []));

  it('A8 冷启动水合：本机追踪着的在跑操作 ⇒ 开一层恢复面；list 里只有历史终态的 ⇒ 不开', async () => {
    useSubscriptionCreateOperationStore.setState({ trackedOperationIds: ['op-1'] });
    createListSeed = [
      createSnap(),
      // 别的渲染器 / 更早的历史：后端有界 list 会带回来，但它不是本机发起的 ⇒ 不许重播。
      createSnap({ operationId: 'op-old', phase: 'succeeded', terminal: true, revision: 9 }),
    ];
    const off = startMobileAppWiring(t);
    await settle();
    await settle();
    expect(recoveryOps(), '进程被回收后那次创建还在后端跑，移动端却找不回来').toEqual(['op-1']);
    expect(useSubscriptionCreateOperationStore.getState().snapshots['op-1']?.phase).toBe('fetching');
    off();
  });

  it('A8 事件帧落 store（恢复面读的就是它），退订之后推不动', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    await settle();
    emit('createProgress', createSnap({ revision: 2, phase: 'parsing' }));
    expect(useSubscriptionCreateOperationStore.getState().snapshots['op-1']?.phase).toBe('parsing');
    off();
    emit('createProgress', createSnap({ revision: 3, phase: 'committing' }));
    expect(useSubscriptionCreateOperationStore.getState().snapshots['op-1']?.phase).toBe('parsing');
  });

  it('A8 反向对照：不跑接线时，同样的追踪 + list 一层恢复面都不开、事件也推不动', async () => {
    useSubscriptionCreateOperationStore.setState({ trackedOperationIds: ['op-1'] });
    createListSeed = [createSnap()];
    emit('createProgress', createSnap({ revision: 2, phase: 'parsing' }));
    await settle();
    expect(recoveryOps()).toEqual([]);
    expect(useSubscriptionCreateOperationStore.getState().snapshots['op-1']).toBeUndefined();
  });

  it('A12 发件任务：先挂事件再水合；事件逐帧推进同一条任务', async () => {
    taildropSeed = [taskSnap()];
    const off = startMobileAppWiring(t);
    await settle();
    expect(taildropTasksMock, '冷启动 / WebView 重建后没有水合 ⇒ 面板打开前在跑的任务看不见').toHaveBeenCalled();
    expect(useTaildropTaskStore.getState().tasks['task-1']?.sentBytes).toBe(10);
    emit('taildropTask', taskSnap({ revision: 2, sentBytes: 60, updatedAtMs: 2 }));
    expect(
      useTaildropTaskStore.getState().tasks['task-1']?.sentBytes,
      '发件进行中进度不会自己跳 —— 这正是 A12 的缺陷形状',
    ).toBe(60);
    off();
    emit('taildropTask', taskSnap({ revision: 3, sentBytes: 90, updatedAtMs: 3 }));
    expect(useTaildropTaskStore.getState().tasks['task-1']?.sentBytes).toBe(60);
  });

  it('A12 反向对照：不跑接线时，事件推不动 store（证明上面量的是接线）', () => {
    emit('taildropTask', taskSnap({ revision: 2, sentBytes: 60 }));
    expect(useTaildropTaskStore.getState().tasks['task-1']).toBeUndefined();
  });
});

describe('连接后检测由 Rust 排程，应用级事件跨页接收', () => {
  it('后台 warm RTT 在切屏后由同身份账本落全局 store，卸载后确实退订', async () => {
    vi.useFakeTimers();
    const config = { servers: ['n-hk', 'n-jp', 'n-sg'].map(measurementServer), subscriptions: [] } as unknown as UserConfig;
    useAppStore.setState({ config, proxyStatus: { running: true, mainGeneration: 7, startTime: 10 } });
    const digest = await configContentDigest(config);
    const ledger = (values: Record<string, number>, revision: string) => ({
      ...measurementFixture(config, values, revision), frontendConfigDigest: digest,
    });
    measurementSnapshot = ledger({ 'n-hk': 38 }, '1');
    const off = subscribeMobileSpeedTestProgress();
    try {
      // Initial and result-event reads have the same 200ms debounce; event numbers
      // themselves are never measurement evidence.
      emit('speedTestResult', { serverId: 'n-hk', latency: 999 });
      expect(useLatencyStore.getState().latencyMap['n-hk']).toBeUndefined();
      await vi.advanceTimersByTimeAsync(200);
      await vi.waitFor(() => expect(useLatencyStore.getState().latencyMap['n-hk']).toBe(38));
      // Switching Home → Nodes leaves the app-level feed mounted.
      measurementSnapshot = ledger({ 'n-hk': 38, 'n-jp': 73 }, '2');
      emit('speedTestResult', { serverId: 'n-jp', latency: 999 });
      await vi.advanceTimersByTimeAsync(200);
      await vi.waitFor(() => expect(useLatencyStore.getState().latencyMap).toMatchObject({ 'n-hk': 38, 'n-jp': 73 }));
      off();
      const reads = measurementSnapshotMock.mock.calls.length;
      measurementSnapshot = ledger({ 'n-sg': 91 }, '3');
      emit('speedTestResult', { serverId: 'n-sg', latency: 91 });
      await vi.advanceTimersByTimeAsync(5200);
      expect(measurementSnapshotMock.mock.calls.length).toBe(reads);
      expect(useLatencyStore.getState().latencyMap['n-sg']).toBeUndefined();
      expect(offSpy).toHaveBeenCalledWith('speedTestResult');
      expect(offSpy).toHaveBeenCalledWith('speedTestSchedule');
    } finally {
      off();
      vi.useRealTimers();
    }
  });

  it('失效后显示检测中，progress 与终态落库；连接变化不额外 force', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    useAppStore.getState().setProxyStatus({ running: true, startTime: 100 });
    emit('unlockInvalidated', { running: true, exitBlocked: false });
    expect(useAppStore.getState().unlock.running).toBe(true);
    emit('ipInfo', { direct: null, proxy: null, updatedAt: 101, revision: 1, loading: true });
    expect(useAppStore.getState().ipInfo?.loading).toBe(true);
    emit('unlockProgress', { serviceId: 'netflix', result: { status: 'ok' } });
    expect(useAppStore.getState().unlock.results.netflix?.status).toBe('ok');
    emit('unlockUpdated', { results: { netflix: { status: 'ok' } }, checkedAt: 102, egress: null });
    emit('ipInfo', { direct: null, proxy: null, updatedAt: 103, revision: 2, loading: false });
    expect(useAppStore.getState().unlock.running).toBe(false);
    expect(useAppStore.getState().unlock.checkedAt).toBe(102);
    expect(useAppStore.getState().ipInfo?.updatedAt).toBe(103);
    useAppStore.getState().setProxyStatus({ running: true, startTime: 100, uptime: 2 });
    useAppStore.getState().setProxyStatus({ running: false });
    useAppStore.getState().setProxyStatus({ running: true, startTime: 200 });
    expect(exitProbeMock).not.toHaveBeenCalled();
    expect(unlockCheckMock).not.toHaveBeenCalled();
    emit('unlockInvalidated', { running: false, exitBlocked: false });
    expect(useAppStore.getState().unlock.checkedAt).toBeNull();
    off();
    emit('ipInfo', { direct: null, proxy: null, updatedAt: 200, revision: 3, loading: false });
    expect(useAppStore.getState().ipInfo?.updatedAt).toBe(103);
  });

  it('接管会话的解锁结果按身份归属：取证中保留，换身份或断开才清掉', async () => {
    vi.stubGlobal('document', {
      documentElement: { dataset: { mobileOs: 'ios' } },
      addEventListener: () => {}, removeEventListener: () => {},
    });
    const session = (iosSystemVpn: ProxyStatus['iosSystemVpn'], epoch?: string): ProxyStatus => ({
      running: false, mainGeneration: 7, iosSystemVpn,
      ...(epoch ? { iosMeasurement: { serverId: 'a', epoch, pool: true } } : {}),
    });
    const show = (status: ProxyStatus) => useAppStore.getState().setProxyStatus(status);
    const held = () => useAppStore.getState().observedUnlock?.checkedAt ?? null;
    const settled = (epoch: string) => emit('unlockUpdated', {
      results: { netflix: { status: 'ok' } }, checkedAt: 300, egress: null, iosMeasurementEpoch: epoch,
    });
    const off = startMobileAppWiring(t);
    try {
      await settle();
      const main = useAppStore.getState().unlock;
      for (const end of [session('ready', 'second'), session('closing'), { running: false } as ProxyStatus]) {
        show(session('ready', 'first'));
        settled('first');
        expect(held()).toBe(300);
        for (const kept of [session('ready'), session('unavailable'), session('ready', 'first')]) {
          show(kept);
          expect(held()).toBe(300);
        }
        show(end);
        expect(held()).toBeNull();
      }
      expect(useAppStore.getState().unlock).toEqual(main);
    } finally {
      off();
      vi.unstubAllGlobals();
    }
  });

  it.each(['progress', 'updated', 'invalidated', 'stopped'] as const)(
    '迟到的 unlock:get 冷水合不能覆盖 %s 实时事件', async (kind) => {
      let resolveGet!: (snapshot: UnlockSnapshot | null) => void;
      unlockGetMock.mockImplementationOnce(() => new Promise((resolve) => { resolveGet = resolve; }));
      const off = startMobileAppWiring(t);
      if (kind === 'progress') {
        emit('unlockProgress', { serviceId: 'netflix', result: { status: 'ok' } });
      } else if (kind === 'updated') {
        emit('unlockUpdated', { results: { netflix: { status: 'ok' } }, checkedAt: 200, egress: null });
      } else if (kind === 'invalidated') {
        emit('unlockInvalidated', { running: false, exitBlocked: false });
      } else {
        useAppStore.getState().setUnlock({ running: true, checkedAt: 200 });
        emit('stopped', undefined);
        expect(useAppStore.getState().unlock).toMatchObject({ running: false, checkedAt: null });
      }
      const before = useAppStore.getState().unlock;
      resolveGet({ results: { netflix: { status: 'blocked' } }, checkedAt: 100, egress: null });
      await settle();
      expect(useAppStore.getState().unlock).toEqual(before);
      off();
    },
  );

  it('旧 IP peek 即使带更新的时间戳也不能覆盖停止事件', async () => {
    let resolvePeek!: (snapshot: IpInfoSnapshot) => void;
    ipPeekMock.mockImplementationOnce(() => new Promise((resolve) => { resolvePeek = resolve; }));
    const off = startMobileAppWiring(t);
    await settle();
    const stopped: IpInfoSnapshot = { direct: null, proxy: null, updatedAt: 100, revision: 2, loading: false };
    emit('ipInfo', stopped);
    resolvePeek({ direct: null, proxy: null, updatedAt: 101, revision: 1, loading: true });
    await settle();
    expect(useAppStore.getState().ipInfo).toEqual(stopped);
    off();
  });

  it('等出口 IP 事件登记完成再水合，接住登记期间产生的结果', async () => {
    let register!: () => void;
    registerIpMock.mockImplementationOnce((handler) => new Promise((resolve) => {
      register = () => resolve(channel<IpInfoSnapshot>('ipInfo')(handler));
    }));
    let current = ipFrame(1, true);
    ipPeekMock.mockImplementationOnce(async () => current);
    const off = startMobileAppWiring(t);
    try {
      await settle();
      expect(ipPeekMock).not.toHaveBeenCalled();
      current = ipFrame(2, false);
      emit('ipInfo', current);
      expect(useAppStore.getState().ipInfo).toBeNull();
      register();
      await settle();
      expect(useAppStore.getState().ipInfo).toEqual(current);
    } finally {
      off();
    }
  });

  it('同毫秒事件按后端版本前进；清空后仍拒绝旧帧和同版回填', async () => {
    const off = startMobileAppWiring(t);
    await settle();
    emit('ipInfo', ipFrame(2, true, 100));
    emit('ipInfo', ipFrame(3, false, 100));
    const settled = useAppStore.getState().ipInfo;
    emit('ipInfo', ipFrame(2, true, 900));
    emit('ipInfo', ipFrame(3, true, 901));
    expect(useAppStore.getState().ipInfo).toBe(settled);
    expect(useAppStore.getState().ipInfoRevision).toBe(3);

    useAppStore.getState().reset();
    expect(useAppStore.getState().ipInfo).toBeNull();
    expect(useAppStore.getState().ipInfoRevision).toBe(3);
    emit('ipInfo', ipFrame(2, true, 902));
    emit('ipInfo', ipFrame(3, false, 903));
    expect(useAppStore.getState().ipInfo).toBeNull();

    emit('ipInfo', ipFrame(4, false, 100)); // stop
    emit('ipInfo', ipFrame(5, true, 100)); // restart pending, same wall-clock millisecond
    emit('ipInfo', ipFrame(4, false, 904)); // late stop delivery
    expect(useAppStore.getState().ipInfo).toEqual(ipFrame(5, true, 100));
    off();
  });

  it('手动检测的迟到返回不能覆盖其间收到的自动检测事件', async () => {
    let resolveManual!: (snapshot: IpInfoSnapshot) => void;
    const manual = new Promise<IpInfoSnapshot>((resolve) => { resolveManual = resolve; })
      .then((snapshot) => useAppStore.getState().setIpInfo(snapshot));
    const off = startMobileAppWiring(t);
    await settle();
    emit('ipInfo', ipFrame(8, false, 100));
    resolveManual(ipFrame(7, true, 900));
    await manual;
    expect(useAppStore.getState().ipInfo).toEqual(ipFrame(8, false, 100));
    off();
  });

  it('初始 revision 0 可接收，畸形版本不会污染水位', () => {
    useAppStore.getState().setIpInfo(ipFrame(0, false));
    expect(useAppStore.getState().ipInfoRevision).toBe(0);
    for (const revision of [undefined, -1, 0.5, Number.MAX_SAFE_INTEGER + 1, NaN]) {
      useAppStore.getState().setIpInfo({
        ...ipFrame(1, true), revision,
      } as unknown as IpInfoSnapshot);
      expect(useAppStore.getState().ipInfo).toEqual(ipFrame(0, false));
      expect(useAppStore.getState().ipInfoRevision).toBe(0);
    }
    useAppStore.getState().setIpInfo(ipFrame(1, true));
    expect(useAppStore.getState().ipInfoRevision).toBe(1);
  });
});

describe('mobile interactive VPN challenge routing', () => {
  it('opens both protocols per endpoint without duplicating repeated status and disposes both streams', () => {
    const stop = startMobileAppWiring(t);
    const oc = { serverId: 'oc', state: 'AUTH', stateText: '', authChallenge: { id: 'c', kind: 'form', fields: [] } };
    const ov = { serverId: 'ov', state: 'AUTH', stateText: '', challenge: { id: 'v', kind: 'secret', echo: false, deadline: 0 } };
    emit('openConnect', oc); emit('openVpn', ov); emit('openConnect', oc);
    expect(useMobileFormStore.getState().stack.filter(s => s.kind === 'vpn-auth')).toHaveLength(2);
    expect(useVpnStatusStore.getState().openConnect.oc?.authChallenge?.id).toBe('c');
    stop();
    emit('openConnect', { ...oc, serverId: 'late' });
    expect(useVpnStatusStore.getState().openConnect.late).toBeUndefined();
  });
});
