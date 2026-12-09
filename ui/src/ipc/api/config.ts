import { invoke, invokeScalar, listen, listenReady, isTauri } from '../ipc-client';
import { IPC_CHANNELS } from '../../domain/ipc-channels';
import type { UserConfig, StagedClassification, SaveOutcome, TakeoverApplyOwner } from '../../contracts/types';
import type { TunExclusionPreview } from '../../contracts/tun-exclusion-preview';
import type { TunnelConflictReport } from '../../contracts/tunnel-conflict-report';
import type { EndpointForceRouteReport } from '../../contracts/endpoint-force-route-report';
import type { MeshRouteReport } from '../../contracts/mesh-route-report';

// ============================================================================
// configApi
// ============================================================================

export const configApi = {
  async get(): Promise<UserConfig> {
    return invoke(IPC_CHANNELS.CONFIG_GET);
  },

  /**
   * 本平台该配置下 TUN 实际排除了哪些网段（跑真 builder 读回，只读无副作用）。
   *
   * 用途是回答"我填的排除到底生没生效" —— 那件事今天在界面上完全看不出来：
   * 两张排除表长得一样，谁进 TUN 却是平台相关的。
   */
  async tunExclusionPreview(): Promise<TunExclusionPreview> {
    return invoke(IPC_CHANNELS.TUN_EXCLUSION_PREVIEW);
  },

  /**
   * 系统 DNS 接管挤掉了哪些非公网解析器（只读运行期观测）。
   *
   * 未接管 / 已还原 / 不接管的平台（win/linux）⇒ 空数组。
   */
  async dnsTakeoverReport(): Promise<{ displacedResolvers: string[] }> {
    return invoke(IPC_CHANNELS.DNS_TAKEOVER_REPORT);
  },

  /**
   * 本机**外来**隧道（独立 Tailscale 客户端 / 公司 VPN / ZeroTier）与 Polaris 争不争同一网段。
   *
   * 返回的是**四态判别联合**，不是一个冲突数组：只有 `status === 'probed'` 那一支带 `conflicts`。
   * 渲染端必须按 `status` 分支 —— 「没探成」（macOS/Windows 无探测实现、命令失败、核没起过）
   * 与「探过了、没冲突」是两件事，混成一句「无冲突」正是本报告要终结的那类谎。
   */
  async tunnelConflictReport(): Promise<TunnelConflictReport> {
    return invoke(IPC_CHANNELS.TUNNEL_CONFLICT_REPORT);
  },

  /**
   * Polaris **自己的**组网节点之间 force-route 段互相吸收的结算（只读）。
   *
   * `zeroCoverageServerIds` 非空 = 那些节点活着、engaged，却一条流量都收不到（段全被更早的
   * 节点抢走）—— 静默失效，渲染端必须点名到节点。
   */
  async endpointForceRouteReport(): Promise<EndpointForceRouteReport> {
    return invoke(IPC_CHANNELS.ENDPOINT_FORCE_ROUTE_REPORT);
  },

  /** 实际运行代的 mesh 层范围诊断；未获文件加载证据时以 unknown 返回。 */
  async meshRouteReport(): Promise<MeshRouteReport> {
    return invoke(IPC_CHANNELS.MESH_ROUTE_REPORT);
  },

  /**
   * 暂存事务的版本化整份保存。生产调用必须同时传 `baseVersion`；即时控件使用 `patch()`。
   * hotOnly submits an edit before it becomes a draft. Native returns needsManual if
   * the candidate requires the explicit save/apply workflow.
   */
  async save(
    config: UserConfig,
    deferRestart: boolean,
    baseVersion: string,
    autoApply?: boolean,
    hotOnly?: boolean
  ): Promise<SaveOutcome> {
    // 参数袋必须是对象字面量：check-ipc-args.mjs 静态核对 required 参数键。
    return invoke(IPC_CHANNELS.CONFIG_SAVE, { config, deferRestart, baseVersion, autoApply, hotOnly });
  },

  /** 即时控件的原子顶层补丁；返回后端落盘并重新投影后的完整配置。 */
  async patch(patch: Partial<UserConfig>): Promise<UserConfig> {
    return invoke(IPC_CHANNELS.CONFIG_PATCH, { patch });
  },

  /** The tray can hot-apply a routing mode or defer it to the main editor. */
  async updateMode(mode: UserConfig['proxyMode']): Promise<SaveOutcome> {
    return invoke(IPC_CHANNELS.CONFIG_UPDATE_MODE, { mode });
  },

  /** 在后端最新配置写事务内切换接管并消费 FakeIP-TUN 一次性标志。 */
  async previewTakeover(mode: NonNullable<UserConfig['proxyModeType']>): Promise<{ owner: TakeoverApplyOwner; pendingApply: boolean }> {
    return invoke(IPC_CHANNELS.CONFIG_SET_TAKEOVER, { mode, preview: true });
  },

  async setTakeover(mode: NonNullable<UserConfig['proxyModeType']>, expectedOwner?: TakeoverApplyOwner, hotOnly?: boolean): Promise<{ config: UserConfig; corrected: boolean; changed?: boolean; owner?: TakeoverApplyOwner; pendingApply?: boolean; autoRebuilt?: boolean; status?: 'saved' | 'needsManual' }> {
    return invoke(IPC_CHANNELS.CONFIG_SET_TAKEOVER, { mode, expectedOwner, hotOnly });
  },

  /** 在后端最新配置上按实体主键原子 upsert/delete；同一数组的并发编辑不会整字段互相覆盖。 */
  async mutateEntities(
    mutations: readonly {
      collection: 'customAppPresets' | 'appRules';
      entityId: string;
      value: unknown | null;
    }[]
  ): Promise<UserConfig> {
    return invoke(IPC_CHANNELS.CONFIG_MUTATE_ENTITIES, { mutations });
  },

  /**
   * 预告：这份候选配置若现在落盘会走哪条腿（只读，不落盘、不碰核）。
   *
   * 用于暂存条目在**保存之前**标注「仅需保存 / 保存后待应用」——「5 项待保存 → 保存 → 2 项待应用」
   * 这个收缩必须在暂存期就有交代，否则用户会认为保存吃掉了另外 3 条。
   */
  async classifyStaged(config: UserConfig): Promise<StagedClassification> {
    return invoke(IPC_CHANNELS.CONFIG_CLASSIFY_STAGED, { config });
  },

  /** 只同步 pending 与节点 id 遮罩；草稿正文仍只在主窗暂存 store。 */
  async setStagedPending(
    pending: boolean,
    nodeIds: readonly string[] = []
  ): Promise<void> {
    return invoke(IPC_CHANNELS.CONFIG_SET_STAGED_PENDING, { pending, nodeIds });
  },

  async setValue(key: string, value: unknown): Promise<void> {
    return invoke(IPC_CHANNELS.CONFIG_SET_VALUE, { key, value });
  },

  /**
   * 配置变更的**无载荷信号**：后端 emit `{}`（`commands/config.rs` 的
   * `broadcast_config_changed_with`），收到即各自重拉，没有任何消费方读 payload。
   *
   * 签名收成零参不是文档性质的：它让「想读 newValue」在类型层就编不过。此前那份
   * `{ key?, oldValue?, newValue? }` 是照搬 Electron 侧的形状，而 `newValue` 经脱敏、
   * 也没走 `config_get` 那侧的 bypassLANList 补齐 —— 直接拿来用是错的（见 `use-config.ts`）。
   */
  /** Resolve only after native registration; callers then take their initial snapshot. */
  onChangedReady(listener: () => void): Promise<() => void> {
    return listenReady(IPC_CHANNELS.EVENT_CONFIG_CHANGED, listener);
  },

  onChanged(listener: () => void): () => void {
    return listen(IPC_CHANNELS.EVENT_CONFIG_CHANGED, listener);
  },

  async getPrivacyMode(): Promise<boolean> {
    // Explicit browser-preview authority, never a fallback for native IPC failure.
    if (!isTauri()) return false;
    return invoke(IPC_CHANNELS.CONFIG_GET_PRIVACY_MODE);
  },

  async setPrivacyMode(value: boolean): Promise<void> {
    // Polaris 原直接传裸 boolean；Tauri 需对象，底层包 { value }。
    return invokeScalar(IPC_CHANNELS.CONFIG_SET_PRIVACY_MODE, value);
  },

  /**
   * 进入隐私模式（锁屏）。后端 `config_set_privacy_mode(true)` 状态跃迁时真 emit
   * （config.rs:355-362：仅 prev≠value 才发）；托盘「立即锁定」/ idle 计时 / 别的窗口均经此收敛主窗遮罩。
   */
  onEnterPrivacyMode(listener: () => void): Promise<() => void> {
    return listenReady(IPC_CHANNELS.EVENT_ENTER_PRIVACY_MODE, listener);
  },

  /** 退出隐私模式。后端 `config_set_privacy_mode(false)` 真 emit（解锁成功后由前端调 setPrivacyMode(false) 触发）。 */
  onExitPrivacyMode(listener: () => void): Promise<() => void> {
    return listenReady(IPC_CHANNELS.EVENT_EXIT_PRIVACY_MODE, listener);
  },
};
// ============================================================================
// privacyApi —— F29：隐私密码。哈希/校验全在后端；渲染端只拿 hasPassword 布尔与 verify 结果。
// ============================================================================

export const privacyApi = {
  // Rust privacy_set_password(_password: String) / privacy_unlock(_password: String) —— 参数袋 key = `password`
  // （**非** `plain`）。裸 { plain } 缺 required key `password` → missing-key 崩。
  // 已设密码时修改或清除须带当前密码 `current`（P-X），不对返回 PRIVACY_WRONG_PASSWORD。
  setPassword: (plain: string, current?: string): Promise<{ success: boolean }> =>
    invoke(IPC_CHANNELS.PRIVACY_SET_PASSWORD, { password: plain, current }),
  unlock: (plain: string): Promise<{ ok: boolean }> =>
    invoke(IPC_CHANNELS.PRIVACY_UNLOCK, { password: plain }),
  hasPassword: (): Promise<boolean> => invoke(IPC_CHANNELS.PRIVACY_HAS_PASSWORD),
  // 后端按平台判定的解锁方式；写类命令各自重新判定，这里只用于画界面。
  authMethod: (): Promise<{ method: 'system' | 'password' | 'none'; biometry: 'faceId' | 'touchId' | 'windowsHello' | null }> =>
    invoke(IPC_CHANNELS.PRIVACY_AUTH_METHOD),
  // 系统认证（解锁与开关认证共用）；reason 只是提示文字，结果由后端判定。
  authenticate: (reason: string): Promise<{ ok: boolean }> =>
    invoke(IPC_CHANNELS.PRIVACY_AUTHENTICATE, { reason }),
  touch: (atMs: number): Promise<void> => invoke(IPC_CHANNELS.PRIVACY_TOUCH, { atMs }),
  // Android：打开系统安全设置，让用户设锁屏；其它平台后端直接报错。
  openLockSettings: (): Promise<void> => invoke(IPC_CHANNELS.PRIVACY_OPEN_LOCK_SETTINGS),
};
