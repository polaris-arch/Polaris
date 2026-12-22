/**
 * 桌面和移动的 Tailscale 节点保存与授权流程。
 *
 * 为何登录前必须先落盘节点：后端把登录产物按 `server.id` 分键存——登录配置写
 * `tailscale-login-<id>.json`（runtime/tailscale_login_core.rs:348），state 目录同样按 id 分
 * （crates/mesh/src/tailscale_login.rs）。拿 `id: ''` 直接发起登录，登录成果会落在空串键下，与日后
 * 任何真实节点 id 永不匹配 = 成果孤儿化；且 config 里从头到尾不会出现 Tailscale 节点。
 *
 * 登录前预订的 attempt 已绑定到渲染端生成的 id，新增节点时后端保留此 id。
 */
import type { ProxyStatus, ServerConfig, TailscaleSettings, TailscaleCredentialMetadata } from '@/contracts/types';
import { hasTsRetainedAuthKey, isDefinitiveTsLoginFrame } from '@/domain/tailscale-conn-state';
import type { TailscaleStatusSnapshot } from '@/contracts/tailscale-status';
import { api } from '@/ipc';
import type { TailscaleProfileSave } from '@/ipc/api/servers';
import { tsNodeHoldByRunningCore } from './ts-logout-flow';

/** 仅用于展示。替换凭据仍单独验证落盘状态，不能用在线提示决定登出。 */
export async function readTsLoginHints(
  ids: string[],
  proxy: ProxyStatus | null,
  snapshot?: TailscaleStatusSnapshot,
): Promise<Record<string, boolean>> {
  if (!proxy) return {};
  if (!snapshot && !proxy.running && !proxy.starting) return api.server.tailscaleStateExists(ids, true);
  const status = snapshot ?? await api.server.tailscaleGetStatus();
  const byId = new Map(status.statuses.map((frame) => [frame.serverId, frame]));
  const hints: Record<string, boolean> = {};
  const inactive: string[] = [];
  for (const id of ids) {
    const frame = byId.get(id);
    const held = tsNodeHoldByRunningCore(proxy, status, id);
    if (held === 'notHeld') inactive.push(id);
    else if (held === 'held' && frame && isDefinitiveTsLoginFrame(frame)) hints[id] = frame.loggedIn;
  }
  return inactive.length ? { ...hints, ...await api.server.tailscaleStateExists(inactive, true) } : hints;
}

/** Only call with a new editable copy: retained secrets and view metadata never enter candidates. */
export function stripTsCredentialMetadata(copy: {
  -readonly [K in keyof (TailscaleSettings & TailscaleCredentialMetadata)]: (TailscaleSettings & TailscaleCredentialMetadata)[K]
}): TailscaleSettings {
  delete copy.retainedAuthKey;
  delete copy.retainedAuthKeyAvailable;
  delete copy.tailscaleCredentialRevision;
  return copy;
}

/** Login can use the normal main proxy on every platform; identity deletion is a separate capability. */
export function supportsTsLoginActions(): boolean {
  return true;
}

/** Account actions use the backend's platform-specific identity retirement gates. */
export function supportsTsAccountActions(_mobileOs?: string): boolean {
  return true;
}

function tsMobileOs(): string | undefined {
  return typeof document === 'undefined' ? undefined : document.documentElement?.dataset?.mobileOs;
}

/** iOS starts the normal connection for account actions and reconnects after a switch. */
export function tsAccountActionsUseNormalMain(): boolean {
  return tsMobileOs() === 'ios';
}

/** Android's backend stops a proxy that holds the node for an account action and leaves it stopped. */
export function tsBackendLeavesProxyStopped(): boolean {
  return tsMobileOs() === 'android';
}

/** Mobile backends retire the old identity themselves; desktop orchestrates logout, save, login. */
export function tsLoginUsesBackendReplacement(replaceIdentity: boolean): boolean {
  const mobileOs = tsMobileOs();
  return replaceIdentity && (mobileOs === 'ios' || mobileOs === 'android');
}

export type TsLoginMode = 'browser' | 'authkey';

/** Routing only: the backend alone checks canonical issuer and target credential CAS. */
export function tsLoginUsesBackendCredentials(existing: ServerConfig | undefined, reuseRetainedAuthKey = false): boolean {
  const revision = existing?.tailscaleSettings?.tailscaleCredentialRevision;
  return reuseRetainedAuthKey || hasTsRetainedAuthKey(existing) || !!revision;
}

/**
 * 「等登录地址」的放弃时限，对齐后端瞬态登录核的超时臂
 * （`src-tauri/src/runtime/tailscale_login_core.rs:54 DEFAULT_LOGIN_TIMEOUT = 300s`）。
 *
 * 到点只代表仍未收到地址，不代表授权失败或核已停止。取消的结果以 awaited 后端回执为准。
 * 移动端只把这条时限用于本面板启动的瞬态核；主核 STATUS/URL 等待不能触发它。
 *
 * 🔴 住在这里而不是各自的表单里：桌面 `TsLoginDialog` 与 `mobile/forms/TsLoginPanel` 都要用它，
 * 两份常量必然在某天分叉，而分叉的表现是「一端说超时了、另一端还在转」。
 */
export const TS_LOGIN_TIMEOUT_MS = 300_000;

/**
 * 瞬态浏览器登录此刻该画哪一档 —— 两端共用。主核活态另见 tsLoginMainCoreView。
 *
 * # 为什么这条也要收进共用 `.ts`
 *
 * 移动端面板此前在这条链的最前面自己加了一档 `loggedIn`：
 * `tailscaleLoginStates[pendingServerId] === true` ⇒ 画「已提交，正在连接…」。那张表答的是
 * **「这个节点历史上登录成过没有」**（初值来自 localStorage 缓存 `loadTailscaleLoginStatesFromCache`，
 * `reset` 时刻意不清），不是「本次登录成没成」。于是对一个**此前登录过**的 Tailscale 节点重新
 * 登录（接入面 / 设置表末尾的「切换账号」，`planTsLoginSubmit` 复用既有节点 ⇒ id 不变），
 * `setPendingServerId(server.id)` 那一刻这一档当场命中，登录地址、复制/打开两颗重试键、
 * 以及超时那一臂**全部不可达**；而没有任何东西会把它翻回 false（瞬态登录核只发
 * `EVENT_TAILSCALE_AUTH_URL`，`EVENT_TAILSCALE_STATUS` 只有主核发，主核里没有这个 endpoint）。
 *
 * ⇒ 「本次登录走到哪一步」的真值只有三个：本次提交拿到的 `pendingServerId`、该 id 下的
 * `authUrl`、以及本地超时臂。历史登录态不参与这条判决（它驱动的是节点屏/首页卡片的角标）。
 * 判据落在这里而不是各自的组件里：桌面 `TsLoginDialog` 与 `mobile/forms/TsLoginPanel` 的四档
 * 顺序必须逐字一致，两份嵌套三元必然在某天分叉，而分叉的表现正是上面那一档。
 */
export type TsLoginBrowserView = 'url' | 'timeout' | 'awaiting' | 'hint';

/**
 * @param pendingServerId 本次提交起的那个登录核对应的节点 id（`null` = 还没提交过）。
 * @param authUrl 该 id 下已到达的登录地址（`null` = 还没到）。
 * @param timedOut 本地等地址超时臂是否已到点。
 */
export function tsLoginBrowserView(
  pendingServerId: string | null,
  authUrl: string | null,
  timedOut: boolean
): TsLoginBrowserView {
  // 地址优先：拿到了就先把地址给用户（自动开浏览器会失败，那两颗重试键是唯一补救）。
  if (authUrl !== null) return 'url';
  if (timedOut) return 'timeout';
  if (pendingServerId !== null) return 'awaiting';
  return 'hint';
}

/** 错误只用稳定码分类；message 可能包含 auth key、控制面 URL 或本地路径。 */
export function tsLoginFailureKey(error: unknown): 'ts.loginStartFailed' | 'ts.loginAttemptFailed' | 'errors.androidNativeCapacityClosed' {
  if (typeof error === 'object' && error !== null && 'code' in error && error.code === 'ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED') return 'errors.androidNativeCapacityClosed';
  return typeof error === 'object' && error !== null && 'code' in error && error.code === 'TAILSCALE_LOGIN_FAILED'
    ? 'ts.loginStartFailed'
    : 'ts.loginAttemptFailed';
}

export interface TsLoginSubmitPlan {
  /** 发给 `tailscaleLogin` 的节点（id 恒为真实 id，绝不为空串）。 */
  server: ServerConfig;
  /** 发起登录前需要的落盘动作。 */
  persist: 'add' | 'update' | 'none';
  /**
   * Auth Key 提交的旧会话提示；实际操作重新查询存在性，并由后端检查目标身份写入者。
   * 登出只清目标认证记录，保留 Taildrop 与其他节点的数据。
   */
  requiresLogout: boolean;
}

/** 提交计划的输入。用对象而非位置参数：五个入参里三个是字符串，位置写反了类型系统看不出来。 */
export interface TsLoginSubmitInput {
  /** 既有的 Tailscale 节点（首次接入时缺席）。 */
  existing?: ServerConfig;
  /** 用户填写的节点名称；桌面旧调用方未传时保留原名称或默认名称。 */
  name?: string;
  mode: TsLoginMode;
  authKey: string;
  reuseRetainedAuthKey?: boolean;
  /**
   * 自建控制面地址（headscale 等）。空串 = 官方 controlplane。
   *
   * **必须能在登录弹窗里填**：登录核确实透传它（`crates/mesh/src/tailscale_login.rs`），
   * 但此前只有「TS 设置」弹窗有这个控件，而那个弹窗要求节点**已存在** ——
   * 于是自建控制面用户的第一次登录必然打向官方 controlplane，只能先登错一次再改。
   */
  controlUrl: string;
  /** 该节点当前是否已有登录 state（`tailscaleStateExists`）。无既有节点时传 false。 */
  hasState: boolean;
  /** 注入而非直接调 `crypto.randomUUID`，使单测可断言 id 去向。 */
  mintId: () => string;
}

/** 为组网 TAB 中的新 Tailscale 节点找一个未占用的默认显示名。 */
export function nextTsNodeName(names: readonly string[]): string {
  const used = new Set(names.map((name) => name.trim().toLowerCase()));
  if (!used.has('tailscale')) return 'Tailscale';
  let suffix = 2;
  while (used.has(`tailscale ${suffix}`)) suffix++;
  return `Tailscale ${suffix}`;
}

/**
 * 依「有无既有 TS 节点 + 登录方式 + 控制面地址」算出提交计划。
 */
export function planTsLoginSubmit(input: TsLoginSubmitInput): TsLoginSubmitPlan {
  const { existing, name, mode, authKey, controlUrl, hasState, mintId } = input;
  // 绝不 mutate existing（它是 app-store.servers 里的 live 引用）——克隆基础对象 + 克隆 tailscaleSettings，
  // 提交失败不得把 authKey 写脏内存态。
  const server: ServerConfig = existing
    ? { ...existing, tailscaleSettings: stripTsCredentialMetadata({ ...(existing.tailscaleSettings ?? {}) }) }
    : ({
        id: mintId(),
        name: name?.trim() || 'Tailscale',
        protocol: 'tailscale',
        // tailscale 是账号制协议，后端 sanitize 豁免 address/port 校验（crates/store/src/sanitize.rs:250）。
        address: '',
        port: 0,
        // 空设置即默认：allowInternet / alwaysRouteSubnets 缺省均为 true（contracts/types/protocol-settings.ts:179,182），
        // 显式重写一遍只会制造第二个默认值真值源。
        tailscaleSettings: {},
      } as ServerConfig);
  if (existing && name !== undefined) server.name = name.trim();

  if (mode === 'authkey' && !input.reuseRetainedAuthKey) {
    server.tailscaleSettings = {
      ...(server.tailscaleSettings ?? {}),
      authKey: authKey.trim(),
    };
  } else {
    delete server.tailscaleSettings?.authKey;
  }

  // controlUrl 与登录方式无关（两种方式都要打向同一个控制面），故不放在 authkey 分支里。
  // 缺省即删键：空串写进配置只会让「用官方控制面」这件事在磁盘上多一个等价噪声键。
  const trimmedControl = controlUrl.trim();
  const nextSettings = { ...(server.tailscaleSettings ?? {}) };
  if (trimmedControl) nextSettings.controlUrl = trimmedControl;
  else delete nextSettings.controlUrl;
  server.tailscaleSettings = nextSettings;

  const requiresLogout = mode === 'authkey' && hasState;

  if (!existing) return { server, persist: 'add', requiresLogout };
  // 已有节点：只有**真的变了**才写盘。browser 模式不改任何字段时不碰配置 → 免掉一次无谓的
  // CONFIG_CHANGED 广播（后端据此重启代理）。
  const keyChanged =
    server.tailscaleSettings?.authKey !== existing.tailscaleSettings?.authKey;
  const controlChanged =
    server.tailscaleSettings?.controlUrl !== existing.tailscaleSettings?.controlUrl;
  return {
    server,
    persist: keyChanged || controlChanged || server.name !== existing.name ? 'update' : 'none',
    requiresLogout,
  };
}

export interface TsLoginExecution {
  /** Mobile switch: the backend owns Stop/retirement/save (and, on iOS, Start) as one request. */
  backendReplacement?: boolean;
  /** Explicit credential actions use the same backend transaction on all platforms. */
  backendCredentials?: boolean;
  isActive: () => boolean;
  prepare: () => Promise<void>;
  onPrepared?: () => void;
  verifyState?: () => Promise<boolean>;
  logout: () => Promise<unknown>;
  save: () => Promise<TailscaleProfileSave | void>;
  onSaved: () => void;
  refresh: () => Promise<unknown>;
  start: () => Promise<{ started: boolean; reason?: string }>;
  cancel: () => Promise<void>;
}

const LOGIN_FAILED_REASONS = ['mainCoreChanged', 'mainCoreInUse', 'staleLoginCoreAlive', 'cancelled', 'nativeRetirementUnknown',
  'profileBindingUnknown', 'stateRevisionChanged', 'candidateConfigurationChanged',
  'configurationPending', 'unsavedConfiguration',
  'retainedAuthKeyUnavailable', 'retainedAuthKeyAuthorityChanged', 'credentialRevisionChanged',
  'invalidCredentialIntent', 'credentialCommitUnknown',
  'coreUnavailable', 'configurationCheckFailed', 'configWriteFailed', 'processStartFailed', 'processExited',
  'statusSubscriptionFailed', 'statusStreamEnded', 'invalidAuthUrl', 'authorizationTimedOut', 'tooManyLogins'];

/** Only this code's exact finite reason literals are safe to consume from error.message. */
export function tsLoginErrorReason(error: unknown): string | undefined {
  if (!error || typeof error !== 'object' || !('code' in error)) return undefined;
  if (error.code === 'TAILSCALE_LOGIN_FAILED' && 'message' in error && typeof error.message === 'string'
    && LOGIN_FAILED_REASONS.includes(error.message)) return error.message;
  if (typeof error.code === 'string' && ['ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED', 'TAILSCALE_IDENTITY_RETIREMENT_REQUIRED',
    'IOS_FOREGROUND_REQUIRED', 'IOS_VPN_PERMISSION_DENIED', 'IOS_READY_UNKNOWN', 'IOS_START_CANCELLED',
    'readyUnknown', 'unsavedConfiguration', 'configurationPending', 'superseded', 'targetNotInMain'].includes(error.code)) return error.code;
  if (error.code === 'TAILSCALE_LOGOUT_MAIN_CORE') return 'mainCoreInUse';
  if (error.code === 'TAILSCALE_LOGOUT_STALE_LOGIN_CORE') return 'staleLoginCoreAlive';
  return undefined;
}

export async function persistTsLoginServer(server: ServerConfig, persist: 'add' | 'update' | 'none', provisionalAttemptId?: string) {
  if (persist === 'add') return api.server.addTailscaleLoginProfile(server, provisionalAttemptId);
  if (persist === 'update') await api.server.update(server, provisionalAttemptId);
}

/** Fence an in-flight Prepare before asking the last acknowledged Add to discard. */
export async function cancelTsLoginWithPreparedFallback<Request extends { attemptId: string }>(
  active: Request | null,
  prepared: Request | null,
  cancel: (request: Request) => Promise<boolean>,
): Promise<boolean> {
  if (active && !await cancel(active)) return false;
  return !prepared || active?.attemptId === prepared.attemptId || cancel(prepared);
}

type TsLoginOutcome = { phase: 'handedOff' | 'deferred' | 'cancelled' | 'failed'; reason?: string; refreshFailed?: boolean };

/** Empty-credential login saves first; backend-owned actions refresh once after their request settles. */
export async function executeTsLogin(input: TsLoginExecution): Promise<TsLoginOutcome> {
  const backendOwned = input.backendReplacement || input.backendCredentials;
  let handedOff = false;
  let invoked = false;
  let stage = 'authorizationRequestFailed';
  let outcome: TsLoginOutcome = { phase: 'cancelled' };
  const run = async (): Promise<typeof outcome> => {
    try {
      await input.prepare();
      if (!input.isActive()) return { phase: 'cancelled' };
      input.onPrepared?.();
      if (!backendOwned && input.verifyState) {
        stage = 'stateQueryFailed';
        const exists = await input.verifyState();
        if (!input.isActive()) return { phase: 'cancelled' };
        if (exists) {
          stage = 'logoutFailed';
          await input.logout();
          if (!input.isActive()) return { phase: 'cancelled' };
        }
      }
      if (!backendOwned) {
        stage = 'saveFailed';
        const disposition = await input.save();
        if (disposition?.status === 'deferred') {
          // This attempt already has a producer. Leave its progress and
          // cancellation to the existing request rather than starting again.
          handedOff = true;
          return { phase: 'deferred', reason: disposition.reason };
        }
        input.onSaved();
        if (!input.isActive()) return { phase: 'cancelled' };
        stage = 'configurationRefreshFailed';
        await input.refresh();
        if (!input.isActive()) return { phase: 'cancelled' };
        if (disposition?.status === 'runtimePending') return { phase: 'failed', reason: 'readyUnknown' };
      }
      stage = 'authorizationRequestFailed';
      invoked = true;
      const result = await input.start();
      handedOff = result.started || result.reason === 'inMainCore';
      if (!input.isActive()) return { phase: 'cancelled' };
      return { phase: handedOff ? 'handedOff' : 'cancelled' };
    } catch (error) {
      const reason = tsLoginErrorReason(error) ?? stage;
      // The profile save uses this code for another edit awaiting application.
      return { phase: 'failed', reason: stage === 'saveFailed' && reason === 'configurationPending'
        ? 'blockedByPending' : reason };
    }
  };
  try {
    outcome = await run();
  } finally {
    if (backendOwned && invoked) {
      try { await input.refresh(); }
      catch {
        outcome = outcome.phase === 'handedOff'
          ? { phase: 'failed', reason: 'configurationRefreshFailed', refreshFailed: true }
          : { ...outcome, refreshFailed: true };
      }
    }
    if (!handedOff) await input.cancel().catch(() => {});
  }
  return outcome;
}
