/** 桌面和移动端共用的代理错误提示及启动去重。 */
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { ProxyErrorCode, type ProxyStatus } from './contracts/types';

const { toastErrorMock, toastWarningMock, toastInfoMock, toastSuccessMock, notifyDesktopMock } = vi.hoisted(() => ({
  toastErrorMock: vi.fn(),
  toastWarningMock: vi.fn(),
  toastInfoMock: vi.fn(),
  toastSuccessMock: vi.fn(),
  notifyDesktopMock: vi.fn(),
}));
vi.mock('./lib/error-handler', () => ({
  toast: {
    error: toastErrorMock,
    warning: toastWarningMock,
    success: toastSuccessMock,
    info: toastInfoMock,
  },
}));
vi.mock('./lib/desktop-notify', () => ({
  notifyDesktop: (title: () => string, body: () => string) => notifyDesktopMock(title(), body()),
  setDesktopNotificationsEnabled: vi.fn(),
}));

// 认领闸门用**真实实现**（不 mock）：本组要验的正是「事件腿与认领闸门的合璧」，mock 掉闸门等于
// 把被测的接线换成桩，两边各自绿、合起来仍双报。
//
// 认领态是模块级单例、跨用例存活（宽限尾巴会把后一条用例吞成静默），因此每个用例都要一份干净的。
// 复位**不走生产模块导出的 `reset*()`**：那种钩子进产物、是公开契约、生产零调用点。改成
// `vi.resetModules()` + 动态 import —— 注意 `./domain/proxy-error-routing` 与
// `./lib/proxy-start-claim` **必须一起重取**，只重取后者会让路由模块仍持有旧实例，
// 两边不再是同一个闸门，而本组要验的恰恰是它们的合璧。
let handleProxyErrorEvent: typeof import('./domain/proxy-error-routing')['handleProxyErrorEvent'];
let withProxyStartClaim: typeof import('./lib/proxy-start-claim')['withProxyStartClaim'];

/** 对齐 App.tsx 里 `t(key, fallback)` 的真实用法（第二参恒为字符串兜底）。 */
const t = vi.fn((key: string, fallback?: unknown) =>
  typeof fallback === 'string' ? fallback : key
);
type ConfirmRepair = (close: () => void) => Promise<void>;
const readRepairStatus = async () => (await import('./store/app-store')).useAppStore.getState().refreshProxyStatus();

describe('handleProxyErrorEvent（代理错误分腿）', () => {
  let refreshProxyStatus: () => Promise<void>;

  beforeEach(async () => {
    toastErrorMock.mockClear();
    toastWarningMock.mockClear();
    toastInfoMock.mockClear();
    toastSuccessMock.mockClear();
    vi.restoreAllMocks();
    notifyDesktopMock.mockClear();
    t.mockClear();
    refreshProxyStatus = vi.fn(async () => {});
    vi.resetModules();
    ({ handleProxyErrorEvent } = await import('./domain/proxy-error-routing'));
    ({ withProxyStartClaim } = await import('./lib/proxy-start-claim'));
  });

  it('offers the same built-in repair only once across status and events until the next Connect', async () => {
    const { attachBuiltinRuleRepair, observeBuiltinRuleRepair, rearmBuiltinRuleRepair } = await import('./domain/builtin-rule-repair');
    const notice = {
      errorCode: ProxyErrorCode.BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED,
      builtinRuleTags: ['geoip-cn', 'geosite-cn'],
    };
    observeBuiltinRuleRepair({ ...notice, running: false });
    let open = true;
    const show = vi.fn(() => () => open);
    const off = attachBuiltinRuleRepair(t, show, readRepairStatus);
    expect(show).toHaveBeenCalledOnce();
    handleProxyErrorEvent({ ...notice, builtinRuleTags: ['geosite-cn', 'geoip-cn', 'geoip-cn'] }, { t, refreshProxyStatus });
    expect(show).toHaveBeenCalledOnce();
    expect(toastWarningMock).not.toHaveBeenCalled();
    const next = { ...notice, builtinRuleTags: ['geosite-cn', 'geoip-cn', 'geoip-extra'] };
    const running = { ...next, errorCode: ProxyErrorCode.IOS_SESSION_ACTIVE, running: false };
    observeBuiltinRuleRepair(running);
    expect(show).toHaveBeenCalledOnce();
    open = false;
    handleProxyErrorEvent(next, { t, refreshProxyStatus });
    observeBuiltinRuleRepair(running);
    expect(show).toHaveBeenCalledOnce();
    rearmBuiltinRuleRepair();
    expect(show).toHaveBeenCalledOnce();
    observeBuiltinRuleRepair(running);
    expect(show).toHaveBeenCalledTimes(2);
    off();
  });

  it('waits for Core startup to settle and keeps the same repair open when a later transition wins the race', async () => {
    const { api } = await import('./ipc');
    const { IpcError } = await import('./ipc/ipc-client');
    const { useAppStore } = await import('./store/app-store');
    const { attachBuiltinRuleRepair } = await import('./domain/builtin-rule-repair');
    const builtinRuleTags = ['geosite-private'];
    const running = { running: true, mainGeneration: 7, builtinRuleTags };
    const status = vi.spyOn(api.proxy, 'getStatus')
      .mockResolvedValueOnce({ running: false, starting: true, builtinRuleTags })
      .mockResolvedValueOnce({ ...running, lifecycleBusy: true })
      .mockResolvedValueOnce(running)
      .mockResolvedValueOnce({ ...running, mainGeneration: 8 })
      .mockResolvedValueOnce({ ...running, builtinRuleTags: [], mainGeneration: 8 });
    const reset = vi.spyOn(api.ruleResources, 'resetBuiltin')
      .mockRejectedValueOnce(new IpcError('rule_resources_reset_builtin', 'busy', 'RESOURCE_LIFECYCLE_BUSY'))
      .mockResolvedValueOnce({
        ok: true, repairedTags: builtinRuleTags,
        runtimeApply: { ok: true, status: 'hotApplied', configurationDurable: true, runtimeGeneration: 8 },
      });
    const close = vi.fn();
    const show = vi.fn((_prompt: { onConfirm: ConfirmRepair }) => () => close.mock.calls.length === 0);
    const off = attachBuiltinRuleRepair(t, show, readRepairStatus);
    const refresh = useAppStore.getState().refreshProxyStatus;
    const eventRefresh = vi.fn(refresh);
    handleProxyErrorEvent({ errorCode: 'BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED', builtinRuleTags },
      { t, refreshProxyStatus: eventRefresh });
    expect(show).not.toHaveBeenCalled();
    await eventRefresh.mock.results[0].value;
    expect(show).not.toHaveBeenCalled();
    await refresh();
    expect(show).not.toHaveBeenCalled();
    await refresh();
    expect(show).toHaveBeenCalledOnce();
    expect(reset).not.toHaveBeenCalled();

    const { onConfirm } = show.mock.calls[0][0];
    await onConfirm(close);
    expect(close).not.toHaveBeenCalled();
    expect(toastErrorMock).toHaveBeenCalledExactlyOnceWith('resources.repairBuiltinBusy');
    expect(toastSuccessMock).not.toHaveBeenCalled();
    expect(status).toHaveBeenCalledTimes(3);
    handleProxyErrorEvent({ errorCode: 'BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED', builtinRuleTags },
      { t, refreshProxyStatus: eventRefresh });
    await eventRefresh.mock.results[1].value;
    expect(reset).toHaveBeenCalledOnce();
    expect(show).toHaveBeenCalledOnce();
    await onConfirm(close);
    expect(reset.mock.calls).toEqual([['all', builtinRuleTags], ['all', builtinRuleTags]]);
    expect(toastSuccessMock).toHaveBeenCalledExactlyOnceWith('resources.resetBuiltinDone');
    expect(close).toHaveBeenCalledOnce();
    expect(show).toHaveBeenCalledOnce();
    off();
  });

  it('repairs damage added before confirmation and reoffers any new damage after the reset', async () => {
    const { api } = await import('./ipc');
    const { attachBuiltinRuleRepair, observeBuiltinRuleRepair } = await import('./domain/builtin-rule-repair');
    let open = false;
    const show = vi.fn((_prompt: { onConfirm: ConfirmRepair }) => {
      open = true;
      return () => open;
    });
    const off = attachBuiltinRuleRepair(t, show, readRepairStatus);
    const result = { ok: true, repairedTags: ['geoip-cn', 'geosite-cn'] };
    let finish!: (receipt: typeof result) => void;
    const reset = vi.spyOn(api.ruleResources, 'resetBuiltin')
      .mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    const read = vi.spyOn(api.proxy, 'getStatus').mockResolvedValueOnce({ running: false, builtinRuleTags: ['geoip-extra'] });
    observeBuiltinRuleRepair({ running: false, builtinRuleTags: ['geosite-cn'] });
    observeBuiltinRuleRepair({ running: false, builtinRuleTags: ['geosite-cn', 'geoip-cn'] });
    expect(show).toHaveBeenCalledOnce();
    const confirmed = show.mock.calls[0][0].onConfirm(() => { open = false; });
    expect(reset).toHaveBeenCalledExactlyOnceWith('all', result.repairedTags);
    expect(show).toHaveBeenCalledOnce();
    finish(result);
    await confirmed;
    expect(read).toHaveBeenCalledOnce();
    expect(toastSuccessMock).not.toHaveBeenCalled();
    expect(toastWarningMock).toHaveBeenCalledExactlyOnceWith('resources.repairBuiltinUnconfirmed');
    expect(show).toHaveBeenCalledTimes(2);
    open = false;
    observeBuiltinRuleRepair({ running: false, builtinRuleTags: ['geoip-extra'] });
    expect(show).toHaveBeenCalledTimes(2);
    off();
  });

  it.each([
    { label: 'offline clear', running: false, eventGeneration: 0, outcome: 'offline' },
    { label: 'a restart between stop and start', running: false, eventGeneration: 4, lifecycleBusy: true, outcome: 'unconfirmed' },
    { label: 'online clear', running: true, eventGeneration: 4, outcome: 'online' },
    { label: 'stale pre-reset damage', running: true, eventGeneration: 4, oldDamage: true, outcome: 'online' },
    { label: 'damage in the reset readback', running: true, eventGeneration: 4, readDamage: true, outcome: 'unconfirmed' },
    { label: 'newer event clear', running: true, eventGeneration: 4, newerEvent: true, outcome: 'online' },
    { label: 'newer event damage', running: true, eventGeneration: 4, newerEvent: true, eventDamage: true, outcome: 'unconfirmed' },
    { label: 'a replaced Core', running: true, eventGeneration: 5, newerEvent: true, outcome: 'unconfirmed' },
  ])('reconciles status reads settling during repair for $label', async ({
    running, eventGeneration, oldDamage, readDamage, newerEvent, eventDamage, lifecycleBusy, outcome,
  }) => {
    const { api } = await import('./ipc');
    const { useAppStore } = await import('./store/app-store');
    const { attachBuiltinRuleRepair, observeBuiltinRuleRepair } = await import('./domain/builtin-rule-repair');
    const builtinRuleTags = ['geosite-cn'];
    const refresh = useAppStore.getState().refreshProxyStatus;
    const eventRefresh = vi.fn(refresh);
    const status: ProxyStatus = {
      running, lifecycleBusy, mainGeneration: eventGeneration === 0 ? 0 : 4,
      builtinRuleTags: readDamage ? ['geoip-extra'] : [],
    };
    const eventStatus: ProxyStatus = {
      running, mainGeneration: eventGeneration,
      builtinRuleTags: oldDamage ? builtinRuleTags : eventDamage ? ['geoip-extra'] : [],
    };
    const emitStatusEvent = () => handleProxyErrorEvent({
      errorCode: 'BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED', builtinRuleTags: eventStatus.builtinRuleTags,
    }, { t, refreshProxyStatus: eventRefresh });
    const read = vi.spyOn(api.proxy, 'getStatus');
    if (newerEvent) {
      read.mockImplementationOnce(async () => {
        emitStatusEvent();
        await eventRefresh.mock.results[0].value;
        return status;
      }).mockResolvedValueOnce(eventStatus);
    } else {
      let finishEvent!: (value: ProxyStatus) => void;
      read.mockReturnValueOnce(new Promise((resolve) => { finishEvent = resolve; }))
        .mockImplementationOnce(async () => {
          finishEvent(eventStatus);
          await eventRefresh.mock.results[0].value;
          return status;
        });
    }
    vi.spyOn(api.ruleResources, 'resetBuiltin').mockImplementationOnce(async () => {
      if (!newerEvent && !oldDamage) emitStatusEvent();
      return {
        ok: true, repairedTags: builtinRuleTags,
        runtimeApply: running
          ? { ok: true, status: 'hotApplied', configurationDurable: true, runtimeGeneration: status.mainGeneration }
          : null,
      };
    });
    const close = vi.fn();
    const show = vi.fn((_prompt: { onConfirm: ConfirmRepair }) => () => close.mock.calls.length === 0);
    const off = attachBuiltinRuleRepair(t, show, refresh);
    observeBuiltinRuleRepair({ ...status, lifecycleBusy: false, builtinRuleTags });
    if (oldDamage) void eventRefresh();
    await show.mock.calls[0][0].onConfirm(close);
    expect(read).toHaveBeenCalledTimes(2);
    expect(close).toHaveBeenCalledOnce();
    expect(useAppStore.getState().proxyStatus).toEqual(newerEvent ? eventStatus : status);
    expect(toastSuccessMock.mock.calls).toEqual(outcome === 'online' ? [['resources.resetBuiltinDone']] : []);
    expect(toastWarningMock.mock.calls).toEqual(outcome === 'unconfirmed' ? [['resources.repairBuiltinUnconfirmed']] : []);
    off();
  });

  it.each([
    { label: 'durable current revision', status: 'hotApplied', durable: true, generation: 4, repaired: true },
    { label: 'save only', status: 'applied', durable: true, generation: 4, repaired: false },
    { label: 'durability pending', status: 'hotDurabilityPending', durable: false, generation: 4, repaired: false },
    { label: 'older core', status: 'hotApplied', durable: true, generation: 3, repaired: false },
  ] as const)('uses the exact reset and reports $label truthfully', async ({ status, durable, generation, repaired }) => {
    const { api } = await import('./ipc');
    const { attachBuiltinRuleRepair, observeBuiltinRuleRepair } = await import('./domain/builtin-rule-repair');
    const builtinRuleTags = ['geosite-cn'];
    const reset = vi.spyOn(api.ruleResources, 'resetBuiltin').mockResolvedValue({
      ok: true, repairedTags: builtinRuleTags,
      runtimeApply: { ok: true, status, configurationDurable: durable, runtimeGeneration: generation },
    });
    vi.spyOn(api.proxy, 'getStatus').mockResolvedValue({ running: true, mainGeneration: 4, builtinRuleTags: [] });
    const show = vi.fn((_prompt: { onConfirm: ConfirmRepair }) => () => true);
    const off = attachBuiltinRuleRepair(t, show, readRepairStatus);
    observeBuiltinRuleRepair({ running: true, mainGeneration: 4, builtinRuleTags });
    expect(reset).not.toHaveBeenCalled();
    await show.mock.calls[0][0].onConfirm(() => {});
    expect(reset).toHaveBeenCalledExactlyOnceWith('all', builtinRuleTags);
    expect(toastSuccessMock.mock.calls).toEqual(repaired ? [['resources.resetBuiltinDone']] : []);
    expect(toastWarningMock.mock.calls).toEqual(repaired ? [] : [['resources.repairBuiltinUnconfirmed']]);
    off();
  });

  it.each([
    [undefined, 'resources.resetBuiltinFailed'],
    ['invalid-receipt', 'resources.resetBuiltinFailed'],
    ['BUILTIN_RULE_REPAIR_SYSTEM_VPN_ACTIVE', 'resources.repairBuiltinSystemVpnActive'],
  ])('waits for confirmed built-in tags and allows retry after reset failure (%s)', async (code, message) => {
    const { api } = await import('./ipc');
    const { IpcError } = await import('./ipc/ipc-client');
    const { attachBuiltinRuleRepair, observeBuiltinRuleRepair, rearmBuiltinRuleRepair } = await import('./domain/builtin-rule-repair');
    let open = true;
    const show = vi.fn((_prompt: { onConfirm: ConfirmRepair }) => () => open);
    const off = attachBuiltinRuleRepair(t, show, readRepairStatus);
    const errorCode = 'BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED';
    handleProxyErrorEvent({ errorCode }, { t, refreshProxyStatus });
    expect(refreshProxyStatus).toHaveBeenCalledOnce();
    expect(show).not.toHaveBeenCalled();
    const tags = ['geoip-cn'];
    const reset = vi.spyOn(api.ruleResources, 'resetBuiltin');
    if (code === 'invalid-receipt') reset.mockResolvedValueOnce({ ok: false });
    else reset.mockRejectedValueOnce(new IpcError('rule_resources_reset_builtin', 'private diagnostics', code));
    reset.mockResolvedValueOnce({ ok: true, repairedTags: tags });
    const status = vi.spyOn(api.proxy, 'getStatus').mockResolvedValue({ running: false, builtinRuleTags: [] });
    observeBuiltinRuleRepair({ running: false, builtinRuleTags: tags });
    await show.mock.calls[0][0].onConfirm(() => { open = false; });
    expect(toastErrorMock).toHaveBeenCalledExactlyOnceWith(message);
    expect(toastSuccessMock).not.toHaveBeenCalled();
    expect(toastWarningMock).not.toHaveBeenCalled();
    expect(status).not.toHaveBeenCalled();
    observeBuiltinRuleRepair({ running: false, builtinRuleTags: tags });
    expect(show).toHaveBeenCalledOnce();
    rearmBuiltinRuleRepair();
    observeBuiltinRuleRepair({ running: false, builtinRuleTags: tags });
    await show.mock.calls[1][0].onConfirm(() => {});
    expect(reset).toHaveBeenCalledTimes(2);
    expect(toastSuccessMock).not.toHaveBeenCalled();
    expect(toastWarningMock).not.toHaveBeenCalled();
    off();
  });

  it('capacity emits one short localized toast, with start-claim deduplication and no raw text', async () => {
    handleProxyErrorEvent({ errorCode: 'ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED', message: 'private diagnostics' }, { t, refreshProxyStatus });
    expect(refreshProxyStatus).toHaveBeenCalledOnce();
    expect(toastErrorMock).toHaveBeenCalledWith('errors.androidNativeCapacityClosed');
    expect(notifyDesktopMock).not.toHaveBeenCalled();
    toastErrorMock.mockClear();
    await withProxyStartClaim(async () => {
      handleProxyErrorEvent({ errorCode: 'ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED' }, { t, refreshProxyStatus });
      expect(toastErrorMock).not.toHaveBeenCalled();
    });
  });

  it('shows one localized error for a rejected background Apply without changing connection state', () => {
    handleProxyErrorEvent({ errorCode: 'RUNTIME_APPLY_REJECTED', message: 'private diagnostics' }, { t, refreshProxyStatus });
    expect(toastErrorMock.mock.calls).toEqual([['home.pendingHotRejected']]);
    expect(refreshProxyStatus).not.toHaveBeenCalled();
    expect(notifyDesktopMock).not.toHaveBeenCalled();
  });

  it.each(['PROCESS_EXITED', 'AUTO_RESTART_FAILED'])(
    '崩溃腿 %s → 刷连接态 + 断开 toast + 桌面通知',
    (errorCode) => {
      handleProxyErrorEvent({ errorCode }, { t, refreshProxyStatus });
      expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
      expect(toastErrorMock).toHaveBeenCalledWith('home.proxyCrashed');
      expect(toastWarningMock).not.toHaveBeenCalled();
      expect(notifyDesktopMock).toHaveBeenCalledTimes(1);
    }
  );

  // ── 本组的核心不变式：**i18n 键压过后端 message，不是反过来** ────────────────────
  //
  // 后端 `emit_proxy_error(message, error_code)` 两参皆非可选，`message` 是 Rust 侧写死的中文串。
  // 此前六处都写成 `data.message || t(key)` ⇒ `||` 右边永远短路不到，那些 key 是死键，
  // ru/fa 用户在最高频的错误路径上看到中文。下面几条带 message 的用例就是那条回归的哨兵：
  // 只要有人把优先级换回去，断言拿到的就会是中文串而不是键名。
  it.each(['SYSTEM_PROXY_FAILED', 'EXIT_MISMATCH'])(
    '出口误导腿 %s → warning toast 用 i18n 键（**压过**后端中文 message）+ 桌面通知，不刷连接态',
    (errorCode) => {
      handleProxyErrorEvent(
        { errorCode, message: '核在跑但实际出口 ≠ 选中节点' },
        { t, refreshProxyStatus }
      );
      expect(refreshProxyStatus).not.toHaveBeenCalled();
      expect(toastErrorMock).not.toHaveBeenCalled();
      expect(toastWarningMock).toHaveBeenCalledTimes(1);
      expect(toastWarningMock).toHaveBeenCalledWith('home.proxyMisdirected');
      // 后端那句中文一个字都不该出现在 toast 里。
      expect(toastWarningMock.mock.calls[0][0]).not.toContain('核在跑');
      expect(toastWarningMock.mock.calls[0][0]).not.toContain('已断开');
      expect(notifyDesktopMock).toHaveBeenCalledTimes(1);
    }
  );

  it('能力降级腿 RULE_RESOURCES_MISSING → warning toast 用 i18n 键（压过 message）+ 桌面通知', () => {
    handleProxyErrorEvent(
      { errorCode: 'RULE_RESOURCES_MISSING', message: '规则资源 geosite-cn 缺少本地副本' },
      { t, refreshProxyStatus }
    );
    expect(refreshProxyStatus).not.toHaveBeenCalled();
    expect(toastErrorMock).not.toHaveBeenCalled();
    expect(toastWarningMock).toHaveBeenCalledTimes(1);
    expect(toastWarningMock).toHaveBeenCalledWith('home.ruleResourcesMissing');
    expect(toastWarningMock.mock.calls[0][0]).not.toContain('geosite-cn');
    expect(toastWarningMock.mock.calls[0][0]).not.toContain('已断开');
    expect(notifyDesktopMock).toHaveBeenCalledTimes(1);
  });

  // 无 message 时同样落到**本码自己的**键（含可操作指引），不得复用出口误导腿那条
  // ——两者用户下一步动作不同，串了等于把「去规则资源页下载」这条指引冲掉。
  it('RULE_RESOURCES_MISSING 无 message → 仍是本码专属键 + 专属通知 key', () => {
    handleProxyErrorEvent({ errorCode: 'RULE_RESOURCES_MISSING' }, { t, refreshProxyStatus });
    expect(toastWarningMock).toHaveBeenCalledWith('home.ruleResourcesMissing');
    expect(notifyDesktopMock).toHaveBeenCalledWith(
      'notify.ruleResourcesMissing.title',
      'notify.ruleResourcesMissing.body'
    );
  });

  it('reports a runtime DNS warning even during a claimed Start', async () => {
    await withProxyStartClaim(async () => {
      handleProxyErrorEvent(
        { errorCode: 'SYSTEM_DNS_TAKEOVER_FAILED', message: '系统 DNS 接管未确认' },
        { t, refreshProxyStatus }
      );
    });
    expect(refreshProxyStatus).not.toHaveBeenCalled();
    expect(toastErrorMock).not.toHaveBeenCalled();
    expect(toastWarningMock).toHaveBeenCalledWith('errors.systemDnsTakeoverFailed');
    expect(notifyDesktopMock).toHaveBeenCalledWith(
      'notify.systemDnsTakeoverFailed.title',
      'errors.systemDnsTakeoverFailed'
    );
  });

  it('reports an unattended DNS startup failure once without a separate status read', () => {
    handleProxyErrorEvent(
      { errorCode: 'SYSTEM_DNS_TAKEOVER_FAILED', startFailed: true, message: 'startup cleanup unconfirmed' },
      { t, refreshProxyStatus }
    );
    expect(refreshProxyStatus).not.toHaveBeenCalled();
    expect(toastWarningMock).not.toHaveBeenCalled();
    expect(toastErrorMock).toHaveBeenCalledExactlyOnceWith('errors.systemDnsTakeoverFailed');
    expect(notifyDesktopMock).toHaveBeenCalledExactlyOnceWith(
      'notify.systemDnsTakeoverFailed.title',
      'errors.systemDnsTakeoverFailed'
    );
  });

  it('lets the initiating Start show its DNS error even if the event arrives after rejection', async () => {
    const error = new Error('DNS startup failed');
    await expect(withProxyStartClaim(async () => { throw error; })).rejects.toBe(error);
    handleProxyErrorEvent({ errorCode: 'SYSTEM_DNS_TAKEOVER_FAILED', startFailed: true }, { t, refreshProxyStatus });
    expect(refreshProxyStatus).not.toHaveBeenCalled();
    expect(toastWarningMock).not.toHaveBeenCalled();
    expect(toastErrorMock).not.toHaveBeenCalled();
    expect(notifyDesktopMock).not.toHaveBeenCalled();
  });

  it('SYSTEM_DNS_CACHE_FLUSH_FAILED → 保留运行态，仅显示缓存刷新警告', () => {
    handleProxyErrorEvent(
      { errorCode: 'SYSTEM_DNS_CACHE_FLUSH_FAILED', message: 'resolvectl flush-caches failed' },
      { t, refreshProxyStatus }
    );
    expect(refreshProxyStatus).not.toHaveBeenCalled();
    expect(toastErrorMock).not.toHaveBeenCalled();
    expect(toastWarningMock).toHaveBeenCalledTimes(1);
    expect(toastWarningMock).toHaveBeenCalledWith('errors.systemDnsCacheFlushFailed');
    expect(notifyDesktopMock).not.toHaveBeenCalled();
  });

  it('STARTUP_FAILED → 不重复报（发起方自己 toast，此处零弹）', () => {
    handleProxyErrorEvent({ errorCode: 'STARTUP_FAILED' }, { t, refreshProxyStatus });
    expect(refreshProxyStatus).not.toHaveBeenCalled();
    expect(toastErrorMock).not.toHaveBeenCalled();
    expect(toastWarningMock).not.toHaveBeenCalled();
    expect(notifyDesktopMock).not.toHaveBeenCalled();
  });

  // ── TUN 提权门两码 ─────────────────────────────────────────────────────────
  //
  // 这两条腿此前**整条落空**（函数末尾无 else，后端发了码前端直接丢）。发起方常常没人在 await：
  // 托盘切档位 / 启动自动连接 / switchMode 去抖重启都不经 Home 连接按钮 —— 真机反馈「点了没反应」。

  it('HELPER_GATE_ABORTED（用户取消）→ 刷连接态 + 中性 info，不报错、不发桌面通知', () => {
    handleProxyErrorEvent({ errorCode: 'HELPER_GATE_ABORTED' }, { t, refreshProxyStatus });
    // 核未起（终态）→ 必须刷，否则 UI 停在假「已连接」。
    expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    expect(toastInfoMock).toHaveBeenCalledWith('errors.helperGateAborted');
    // 用户自己点的取消不是错误：红 toast 会把「我不想装」渲染成「出错了」。
    expect(toastErrorMock).not.toHaveBeenCalled();
    expect(toastWarningMock).not.toHaveBeenCalled();
    // 自己点的取消再推一条系统通知 = 噪音。
    expect(notifyDesktopMock).not.toHaveBeenCalled();
  });

  it('HELPER_NOT_INSTALLED（装不上）→ 刷连接态 + error toast 用 i18n 键（压过 message）+ 桌面通知', () => {
    handleProxyErrorEvent(
      { errorCode: 'HELPER_NOT_INSTALLED', message: 'helper 尚未安装' },
      { t, refreshProxyStatus }
    );
    expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    expect(toastErrorMock).toHaveBeenCalledWith('errors.helperNotInstalledDesc');
    expect(toastInfoMock).not.toHaveBeenCalled();
    // 窗口常已收进托盘（托盘切档位触发），应用内 toast 送不到 → 桌面通知是唯一送达路径。
    expect(notifyDesktopMock).toHaveBeenCalledWith(
      'notify.helperNotInstalled.title',
      'notify.helperNotInstalled.body'
    );
  });

  // 两码**不得合并**：用户下一步动作相反（去装 vs 什么都不做）。合并会把可操作指引冲掉，
  // 或反过来对刚拒绝过的用户再催一遍。
  it('两码各用各的兜底文案与 toast 等级（不串腿）', () => {
    handleProxyErrorEvent({ errorCode: 'HELPER_NOT_INSTALLED' }, { t, refreshProxyStatus });
    const notInstalled = toastErrorMock.mock.calls[0][0];
    toastErrorMock.mockClear();
    handleProxyErrorEvent({ errorCode: 'HELPER_GATE_ABORTED' }, { t, refreshProxyStatus });
    expect(toastInfoMock.mock.calls[0][0]).not.toBe(notInstalled);
    expect(toastErrorMock).not.toHaveBeenCalled();
  });

  // ── root 孤儿阻断腿（此前**完全不路由**，本码在托盘/自动连接等无人 await 的入口是静默丢弃） ──

  it('ROOT_ORPHAN_BLOCKED → 刷连接态 + 本地化 error toast + 桌面通知', () => {
    handleProxyErrorEvent(
      { errorCode: 'ROOT_ORPHAN_BLOCKED', message: '上次遗留的 sing-box 核（pid [12345]）以管理员权限运行且无法清理，它占用着内核缓存文件，任何模式都无法启动。请安装/修复 Helper 后重试，或手动执行：sudo kill -9 12345' },
      { t, refreshProxyStatus }
    );
    // 核未起（终态）→ 必须刷，否则 UI 停在假「已连接」。
    expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    // 可变 pid/命令仅留诊断日志；用户可见出口只认稳定码的五语键。
    expect(toastErrorMock).toHaveBeenCalledWith('errors.rootOrphanBlocked');
    expect(notifyDesktopMock).toHaveBeenCalledWith(
      'notify.rootOrphanBlocked.title',
      'notify.rootOrphanBlocked.body'
    );
  });

  // ── 随包内核不可执行腿（此前事件腿**没有分支**：无人 await 的入口撞上它是静默丢弃） ──

  it('CORE_NOT_EXECUTABLE → 刷连接态 + 本地化 error toast + 桌面通知（诊断 message 不上屏）', () => {
    handleProxyErrorEvent(
      { errorCode: 'CORE_NOT_EXECUTABLE', message: '内核文件没有可执行权限: /opt/app/resources/linux/sing-box' },
      { t, refreshProxyStatus }
    );
    // 核未起（终态）→ 必须刷，否则 UI 停在假「已连接」。
    expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    expect(toastErrorMock).toHaveBeenCalledTimes(1);
    expect(toastErrorMock).toHaveBeenCalledWith('errors.coreNotExecutable');
    expect(notifyDesktopMock).toHaveBeenCalledTimes(1);
    expect(notifyDesktopMock).toHaveBeenCalledWith(
      'notify.coreNotExecutable.title',
      'notify.coreNotExecutable.body'
    );
  });

  // ── 提权助手内核不配套腿：起核前被拒绝，或起核后被自证停掉（后一种没有任何 await 腿在等） ──

  it('HELPER_CORE_MISMATCH → 刷连接态 + 本地化 error toast + 桌面通知（诊断 message 不上屏）', () => {
    handleProxyErrorEvent(
      {
        errorCode: 'HELPER_CORE_MISMATCH',
        message: '无法确认提权助手将要运行的内核就是本应用配套的内核，已拒绝以 TUN 模式启动：helper 装核失败',
      },
      { t, refreshProxyStatus }
    );
    // 核不在跑（终态）→ 必须刷，否则 UI 停在假「已连接」。
    expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    expect(toastErrorMock.mock.calls).toEqual([['errors.helperCoreMismatch']]);
    expect(notifyDesktopMock.mock.calls).toEqual([
      ['notify.helperCoreMismatch.title', 'notify.helperCoreMismatch.body'],
    ]);
  });

  it('reports an unconfirmed LAN gateway prerequisite using localized copy', () => {
    const errorCode = ProxyErrorCode.LAN_GATEWAY_FORWARDING_UNCONFIRMED;
    handleProxyErrorEvent({ errorCode, message: '/private/proc/raw error' }, { t, refreshProxyStatus });
    expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    expect(toastErrorMock.mock.calls).toEqual([['errors.lanGatewayForwardingUnconfirmed']]);
    expect(notifyDesktopMock).not.toHaveBeenCalled();
  });

  it.each([
    ['HELPER_CORE_OCCUPIED', 'helperCoreOccupied'],
    ['CORE_BUNDLE_MISMATCH', 'coreBundleMismatch'],
    ['HELPER_CORE_ABSENT', 'helperCoreAbsent'],
    ['HELPER_CORE_INVALID', 'helperCoreInvalid'],
  ])('%s reports a localized content error without native diagnostics', (errorCode, key) => {
    handleProxyErrorEvent({ errorCode, message: '/private/native/path diagnostic' }, { t, refreshProxyStatus });
    expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    expect(toastErrorMock.mock.calls).toEqual([[`errors.${key}`]]);
    expect(notifyDesktopMock.mock.calls).toEqual([[`notify.${key}.title`, `notify.${key}.body`]]);
  });

  it.each([
    ['CORE_ADMISSION_EXACT_OBJECT', 'helper.coreAdmission.unsupportedExactObject'],
    ['CORE_ADMISSION_UNSUPPORTED_CAPABILITY', 'helper.coreAdmission.unsupportedCapability'],
    ['CORE_ADMISSION_LOADER_POLICY', 'helper.coreAdmission.unavailable'],
    ['CORE_ADMISSION_BUSY', 'helper.coreAdmission.busy'],
    ['CORE_ADMISSION_UNAVAILABLE', 'helper.coreAdmission.unavailable'],
    ['HELPER_CORE_REGISTRATION_UNAVAILABLE', 'errors.helperCoreRegistrationUnavailable'],
    ['HELPER_UPGRADE_REQUIRED', 'errors.helperUpgradeRequired'],
    ['HELPER_USER_REGISTRATION_FAILED', 'helper.actionError.registrationFailed'],
  ])('%s reports its localized failure when no Home action is waiting', (errorCode, body) => {
    handleProxyErrorEvent({ errorCode, message: '/private/native/path diagnostic' }, { t, refreshProxyStatus });
    expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    expect(toastErrorMock.mock.calls).toEqual([[body]]);
    expect(notifyDesktopMock.mock.calls).toEqual([['notify.proxyError.title', body]]);
  });

  // ── 与发起方（Home 连接按钮）的去重：认领闸门 ─────────────────────────────
  //
  // 这三码（HELPER 两码 + ROOT_ORPHAN_BLOCKED）是后端**双出口**（emit 事件 + 让 api.proxy.start
  // reject）。发起方在场时两条腿都报 ⇒ 同一次失败弹两遍（NOT_INSTALLED 更是 toast + 桌面通知 +
  // 「去安装」模态三重），违反本文件 §STARTUP_FAILED 的既有约定。但事件腿**不能**整条忽略——
  // 没人 await 的入口（托盘/自动连接/去抖重启）会因此静默。下面两组分别钉住这两个相反方向的失效。

  describe('认领期内（Home 连接按钮已发起）→ 提示让位给 await 腿', () => {
    /** 模拟「本窗口发起的起核失败」：认领包裹内 reject，落定后事件才到达（最坏顺序）。 */
    async function claimFailedStart(): Promise<void> {
      await withProxyStartClaim(() => Promise.reject(new Error('helper 门失败'))).catch(() => {});
    }

    it('HELPER_GATE_ABORTED：事件腿零提示（否则与 Home 的 info toast 双报）', async () => {
      await claimFailedStart();
      handleProxyErrorEvent({ errorCode: 'HELPER_GATE_ABORTED' }, { t, refreshProxyStatus });
      expect(toastInfoMock).not.toHaveBeenCalled();
      expect(toastErrorMock).not.toHaveBeenCalled();
      expect(notifyDesktopMock).not.toHaveBeenCalled();
    });

    it('HELPER_NOT_INSTALLED：事件腿零提示且不发桌面通知（否则 toast+通知+模态三重）', async () => {
      await claimFailedStart();
      handleProxyErrorEvent({ errorCode: 'HELPER_NOT_INSTALLED' }, { t, refreshProxyStatus });
      expect(toastErrorMock).not.toHaveBeenCalled();
      expect(toastInfoMock).not.toHaveBeenCalled();
      // 用户正盯着连接按钮，系统通知在此刻纯属噪音。
      expect(notifyDesktopMock).not.toHaveBeenCalled();
    });

    it.each([
      'HELPER_GATE_ABORTED',
      'HELPER_NOT_INSTALLED',
      'ROOT_ORPHAN_BLOCKED',
      'CORE_NOT_EXECUTABLE',
      'HELPER_CORE_OCCUPIED', 'CORE_BUNDLE_MISMATCH', 'HELPER_CORE_ABSENT', 'HELPER_CORE_INVALID',
      'HELPER_CORE_MISMATCH',
    ])(
      '%s：认领期内仍必须刷连接态（await 腿并不刷，漏刷则 UI 停在假「已连接」）',
      async (errorCode) => {
        await claimFailedStart();
        handleProxyErrorEvent({ errorCode }, { t, refreshProxyStatus });
        expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
      }
    );

    it('ROOT_ORPHAN_BLOCKED：事件腿零提示且不发桌面通知（否则与 await 腿双报）', async () => {
      await claimFailedStart();
      handleProxyErrorEvent({ errorCode: 'ROOT_ORPHAN_BLOCKED' }, { t, refreshProxyStatus });
      expect(toastErrorMock).not.toHaveBeenCalled();
      expect(notifyDesktopMock).not.toHaveBeenCalled();
    });

    // 发起方（Home 连接按钮）的 await 腿自己报 `errors.coreNotExecutable`；事件腿此刻再报就是
    // 同一次失败两条提示。两种到达顺序都要让位：事件先于 reject 到（认领在飞）与晚于 reject 到（宽限尾巴）。
    it('CORE_NOT_EXECUTABLE：事件晚于 reject 到达 → 事件腿零提示且不发桌面通知', async () => {
      await claimFailedStart();
      handleProxyErrorEvent({ errorCode: 'CORE_NOT_EXECUTABLE' }, { t, refreshProxyStatus });
      expect(toastErrorMock).not.toHaveBeenCalled();
      expect(notifyDesktopMock).not.toHaveBeenCalled();
    });

    it.each(['HELPER_CORE_MISMATCH', 'HELPER_CORE_REGISTRATION_UNAVAILABLE', 'HELPER_UPGRADE_REQUIRED'])(
      '%s：认领期内事件腿静默，保留连接状态刷新', async (errorCode) => {
      await claimFailedStart();
      handleProxyErrorEvent({ errorCode }, { t, refreshProxyStatus });
      expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
      expect(toastErrorMock).not.toHaveBeenCalled();
      expect(notifyDesktopMock).not.toHaveBeenCalled();
    });

    it('CORE_NOT_EXECUTABLE：事件先于 reject 到达（起核仍在飞）→ 事件腿零提示，仍刷连接态', async () => {
      await withProxyStartClaim(async () => {
        handleProxyErrorEvent({ errorCode: 'CORE_NOT_EXECUTABLE' }, { t, refreshProxyStatus });
        throw new Error('core not executable');
      }).catch(() => {});
      expect(toastErrorMock).not.toHaveBeenCalled();
      expect(notifyDesktopMock).not.toHaveBeenCalled();
      expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    });

    // 认领的射程仅限上面点名的那几码。若把认领判定提到函数顶部（或扩到其它码），
    // 一次连接按钮点击就会顺带吞掉这 2s 内任何来源的崩溃/出口误导告警 —— 凭空制造静默。
    it('认领不外溢：认领期内的崩溃腿照常报（PROCESS_EXITED）', async () => {
      await claimFailedStart();
      handleProxyErrorEvent({ errorCode: 'PROCESS_EXITED' }, { t, refreshProxyStatus });
      expect(toastErrorMock).toHaveBeenCalledWith('home.proxyCrashed');
      expect(notifyDesktopMock).toHaveBeenCalledTimes(1);
    });

    it('认领不外溢：认领期内的出口误导腿照常报（EXIT_MISMATCH）', async () => {
      await claimFailedStart();
      handleProxyErrorEvent({ errorCode: 'EXIT_MISMATCH' }, { t, refreshProxyStatus });
      expect(toastWarningMock).toHaveBeenCalledTimes(1);
      expect(notifyDesktopMock).toHaveBeenCalledTimes(1);
    });
  });

  describe('无人认领（托盘 / 启动自动连接 / switchMode 去抖重启）→ 事件腿照常报', () => {
    // 这一组是「修过头」的反向哨兵：认领若恒真（或抑制写死），这三条就会红。
    it('HELPER_GATE_ABORTED：仍出 info toast，不得静默', () => {
      handleProxyErrorEvent({ errorCode: 'HELPER_GATE_ABORTED' }, { t, refreshProxyStatus });
      expect(toastInfoMock).toHaveBeenCalledWith('errors.helperGateAborted');
      expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
    });

    it('HELPER_NOT_INSTALLED：仍出 error toast + 桌面通知，不得静默', () => {
      handleProxyErrorEvent({ errorCode: 'HELPER_NOT_INSTALLED' }, { t, refreshProxyStatus });
      expect(toastErrorMock).toHaveBeenCalledTimes(1);
      expect(notifyDesktopMock).toHaveBeenCalledWith(
        'notify.helperNotInstalled.title',
        'notify.helperNotInstalled.body'
      );
    });

    // 本条正是本次要修的缺陷本身：此前这里没有分腿，托盘/自动连接撞上残留 root 孤儿时用户
    // 什么都看不到（真机反馈的直接成因）。
    it('ROOT_ORPHAN_BLOCKED：仍出 error toast + 桌面通知，不得静默', () => {
      handleProxyErrorEvent(
        { errorCode: 'ROOT_ORPHAN_BLOCKED', message: '残留进程（pid [999]）占用缓存文件' },
        { t, refreshProxyStatus }
      );
      expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
      expect(toastErrorMock).toHaveBeenCalledWith('errors.rootOrphanBlocked');
      expect(notifyDesktopMock).toHaveBeenCalledWith(
        'notify.rootOrphanBlocked.title',
        'notify.rootOrphanBlocked.body'
      );
    });

    // 托盘 / 启动自动连接 / 去抖重启发起的起核没有 Home 那条 await 腿 ⇒ 这里是唯一的送达路径，
    // 且恰好一条（toast 与桌面通知各一次，文案是本码专属键，不是通用的「启动失败」）。
    it('CORE_NOT_EXECUTABLE：仍出恰好一条 error toast + 桌面通知，不得静默', () => {
      handleProxyErrorEvent({ errorCode: 'CORE_NOT_EXECUTABLE' }, { t, refreshProxyStatus });
      expect(refreshProxyStatus).toHaveBeenCalledTimes(1);
      expect(toastErrorMock.mock.calls).toEqual([['errors.coreNotExecutable']]);
      expect(notifyDesktopMock.mock.calls).toEqual([
        ['notify.coreNotExecutable.title', 'notify.coreNotExecutable.body'],
      ]);
    });

    it('认领过期后恢复上报（认领不得长期挂住，否则后续托盘失败被永久吞掉）', async () => {
      vi.useFakeTimers();
      try {
        await withProxyStartClaim(async () => {});
        vi.advanceTimersByTime(2001);
        handleProxyErrorEvent({ errorCode: 'HELPER_NOT_INSTALLED' }, { t, refreshProxyStatus });
      } finally {
        vi.useRealTimers();
      }
      expect(toastErrorMock).toHaveBeenCalledTimes(1);
      expect(notifyDesktopMock).toHaveBeenCalledTimes(1);
    });
  });
});
