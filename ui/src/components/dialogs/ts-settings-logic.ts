/**
 * TsSettingsDialog 纯逻辑 —— `TailscaleSettings` ⇄ 表单草稿的成对接线，外加出口下拉的候选构造
 * （tailnet peers → 选项行；见文件末尾 `exitNodeOptions`）。无 DOM/网络/react，可 vitest 直测。
 *
 * 与 `wg-logic.ts` / `ts-login-server.ts` 同型：把「回填」与「提交」两端成对定义在一处，
 * review 时一眼可核；配套 `ts-settings-logic.test.ts` 给下面这条纪律真牙。
 *
 * ⚠️ **本文件不算「编辑器」** —— `contracts/protocol-settings-coverage.test.ts` 那道覆盖门刻意
 * 不把它列进编辑器清单：它要的是**控件**（FieldSpec 表里那一项），不是接线。只在这里加读写、
 * 不在 `TsSettingsDialog` 的 FieldSpec 里加一项，字段仍然是「用户改不了」，门会转红。
 *
 * # 缺省即默认（本文件存在的主要理由）
 *
 * 每个键的**缺席**都有确定语义，回填必须显示那个真实缺省，提交必须**不把默认值写成显式值**：
 * 写 `false` 与「键不存在」对后端等价，但会把当下的默认值复制一份到磁盘上——日后改默认，
 * 存量配置不跟随，磁盘就成了第二个默认值真值源。`ts-login-server.ts:47` 那条注释防的就是这件事
 * （它连 `tailscaleSettings: {}` 都不肯显式写 `allowInternet: true`）。
 *
 * 缺省口径逐条对齐**消费侧谓词**，不在这里另立一套：
 *  - `alwaysRouteSubnets` 缺省 **true**：`meshAlwaysRoutesSubnets`（domain/endpoint-routes.ts:162）与
 *    Rust `mesh_always_routes_subnets` 都是 `unwrap_or(true)`；
 *  - `resolveByName` 缺省 **false**，且后端取的是 `== Some(true)`（builder/dns.rs:1214）；
 *  - `relayServerPort` 缺席 = 未设 → `undefined`（R2：number 空绝不塞 0）。
 *
 * # `allowInternet` 为什么没有控件
 *
 * Tailscale 的「是否允许作外网出口」**两侧谓词都由 `exitNode` 派生**：`domain/endpoint-routes.ts:153`
 * 与 `crates/config-engine/src/builder/endpoint_routes.rs:76` 都是 `!!exitNode`，前者注释写明
 * 「存量 `tailscaleSettings.allowInternet` 字段谓词层忽略（向后兼容、不迁移）」。给它做开关会得到一个
 * **拨了不生效的控件** + 第二个真值源。要改这个语义只能改 `exitNode`。
 */

import type { ServerConfig, TailscaleSettings } from '@/contracts/types';
import type { TailscaleStatusPeer } from '@/contracts/tailscale-status';
import { sortedPeers } from '@/domain/tailscale-conn-state';
import type { FormValues, SelectOption } from './field-spec';
import { splitCsv } from './wg-logic';
import { detourDraftValue } from './detour-options';
import { isValidIpCidr } from '@/domain/rules';
import { isSubnetPrefix } from '@/domain/ip-cidr';
import { controlUrlReject, type ControlUrlReject } from '@/domain/control-url';
import { stripTsCredentialMetadata } from './ts-login-server';

/** 「自定义…」哨兵（与 `TsSettingsDialog` 的 `when` 谓词、`buildTsSettings` 的分支同一常量）。 */
export const EXIT_CUSTOM = '__custom__';

function str(v: unknown): string {
  return typeof v === 'string' ? v : '';
}

/** 存量设置 → 草稿（缺席回显 = 该字段真实缺省，见文件头）。 */
export function initTsDraft(node?: ServerConfig): FormValues {
  const ts = node?.tailscaleSettings;
  return {
    hostname: ts?.hostname ?? '',
    exitNode: ts?.exitNode ?? '',
    exitNodeCustom: '',
    alwaysRouteSubnets: ts?.alwaysRouteSubnets !== false,
    acceptRoutes: !!ts?.acceptRoutes,
    routes: (ts?.routes ?? []).join(', '),
    exitNodeAllowLanAccess: !!ts?.exitNodeAllowLanAccess,
    advertiseRoutes: (ts?.advertiseRoutes ?? []).join(', '),
    acceptDefaultResolvers: !!ts?.acceptDefaultResolvers,
    controlUrl: ts?.controlUrl ?? '',
    advertiseTags: (ts?.advertiseTags ?? []).join(', '),
    ephemeral: !!ts?.ephemeral,
    listenPort: ts?.listenPort,
    relayServerPort: ts?.relayServerPort,
    sshServer: !!ts?.sshServer,
    resolveByName: ts?.resolveByName === true,
    // detour 在 `ServerConfig` **顶层**，不在 `tailscaleSettings` 里 —— 故取 `node` 而非 `ts`，
    // 提交侧也另走 `applyDetour`（`buildTsSettings` 只管 settings 那一层）。
    detour: detourDraftValue(node),
  };
}

/** 本机路由允许裸 IP。Core 对外宣告只接受网络前缀，默认路由另由出口节点处理。 */
export function invalidTsCidrs(draft: FormValues): string[] {
  return [
    ...splitCsv(draft.routes).filter((route) => !isValidIpCidr(route)),
    ...splitCsv(draft.advertiseRoutes).filter((route) => !isSubnetPrefix(route)),
  ];
}

/**
 * 草稿态的 control_url 非法判定 —— 合法返 `null`，否则返 reason token
 * （token 经 `INVALID_NODE_REASON_KEY` 换成人话，语义见 `domain/control-url.ts` 头注）。
 *
 * **谓词放这里而不是让弹窗直接调 `controlUrlReject`**：与 [`invalidTsCidrs`] 同形 —— 弹窗只认
 * 「这份草稿哪里不合法」，不该关心字段怎么从 `FormValues` 里取出来。`str` 是本模块私有的取值
 * 归一化（`unknown → string`），外泄它等于把草稿的内部表示漏给调用方。
 */
export function invalidControlUrl(draft: FormValues): ControlUrlReject | null {
  return controlUrlReject(str(draft.controlUrl));
}

/** Capture once when the user confirms clear; a failed save must not re-sign a newer revision. */
export function tsCredentialClearIntent(node: ServerConfig | undefined): ServerConfig['tailscaleCredentialIntent'] {
  const revision = node?.tailscaleSettings?.tailscaleCredentialRevision;
  return typeof revision === 'string' && revision.length > 0
    ? { action: 'clear', expectedCredentialRevision: revision } : undefined;
}

/** Staged editable values omit computed metadata; status still belongs to this exact saved target. */
export function tsCredentialSource(node: ServerConfig | undefined, saved: readonly ServerConfig[]): ServerConfig | undefined {
  if (!node || node.tailscaleSettings?.tailscaleCredentialRevision) return node;
  return saved.find((item) => item.id === node.id && item.protocol === 'tailscale'
    && item.tailscaleSettings?.sourceTag === node.tailscaleSettings?.sourceTag) ?? node;
}

export function tsCredentialSaveErrorKey(error: unknown): string {
  if (error && typeof error === 'object' && 'message' in error) {
    if (error.message === 'credentialRevisionChanged') return 'ts.reasonCredentialChanged';
    if (error.message === 'invalidCredentialIntent') return 'ts.reasonCredentialIntent';
  }
  return 'common.saveFailed';
}

/**
 * 草稿 → `TailscaleSettings`（提交路径）。
 *
 * `base` = 该节点现有的 `tailscaleSettings`，用于**保全未建模字段**（如 `authKey`——它由
 * `TsLoginDialog` 写入，本弹窗只能原样带过，绝不能覆写掉）。
 *
 * # `clearAuthKey`：保全的**唯一例外**，且必须是显式入参
 *
 * 「清除已存 Auth Key」要删的正是上面那条保全规则护着的键，于是它**只能**从这里表达 ——
 * 在别处先写一次 `delete node.tailscaleSettings.authKey` 再调本函数是错的：用户接着改任何一项
 * TS 设置都会再走一次本函数，而那时 `base`（取自 store 里该节点的现值）只要还带着 key，
 * 它就会被 `{...base}` **原样带回来**，清除等于没发生。判据同源，回流才不可能。
 *
 * 缺省 `false` 而不是必传：调用点只有一个，改成必传只会让既有调用与单测被迫写一堆 `false` 噪声；
 * 而「忘了传」在这里是安全侧失效（保全，等于旧行为），不是静默清除凭据。
 */
export function buildTsSettings(
  base: TailscaleSettings | undefined,
  draft: FormValues,
  clearAuthKey = false
): TailscaleSettings {
  const next: TailscaleSettings = { ...(base ?? {}) };
  stripTsCredentialMetadata(next);
  const legacy = next as TailscaleSettings & {
    reverseMesh?: unknown;
    system_interface?: unknown;
    system_interface_name?: unknown;
  };
  delete legacy.reverseMesh;
  delete legacy.system_interface;
  delete legacy.system_interface_name;
  // 删键而不是写空串：空串同样会被 `hasTsAuthKey` 判成「没有」，但它会在磁盘上留下一个
  // `"authKey": ""`——日后任何一次「这个键在不在」的判断都得多带一层空串语义。
  if (clearAuthKey) delete next.authKey;
  next.hostname = str(draft.hostname).trim() || undefined;
  const exit =
    draft.exitNode === EXIT_CUSTOM ? str(draft.exitNodeCustom).trim() : str(draft.exitNode);
  next.exitNode = exit || undefined;
  next.alwaysRouteSubnets = draft.alwaysRouteSubnets !== false;
  const routes = splitCsv(draft.routes);
  // 上游 `tailscale-form.tsx:127` 同款派生：填了 routes 却不 acceptRoutes，tsnet 根本不接收这些
  // advertised 子网 ⇒ 路由白配。开关的 hint 已写明「填写下方网段时自动开启」，不是静默改写。
  next.acceptRoutes = !!draft.acceptRoutes || routes.length > 0;
  next.exitNodeAllowLanAccess = !!draft.exitNodeAllowLanAccess;
  const adv = splitCsv(draft.advertiseRoutes);
  next.advertiseRoutes = adv.length ? adv : undefined;
  next.controlUrl = str(draft.controlUrl).trim() || undefined;
  const tags = splitCsv(draft.advertiseTags);
  next.advertiseTags = tags.length ? tags : undefined;
  next.ephemeral = !!draft.ephemeral;
  next.sshServer = !!draft.sshServer;

  // ── 以下各项：缺省即默认，用户没开就**删键**而不是写 false/0/[]（见文件头）。
  // 上面那批既有字段沿用原写法（无条件写显式值），本轮不动：改它们会改到既有节点的落盘形状，
  // 属独立一批，且值与默认等价、无行为差。
  if (routes.length) next.routes = routes;
  else delete next.routes;
  if (draft.resolveByName === true) next.resolveByName = true;
  else delete next.resolveByName;
  // acceptDefaultResolvers 只在 resolveByName 为真的分支里被后端读到（builder/dns.rs:1069）。
  // 关掉按名解析后不留残值，免得磁盘上躺着一个永不生效的 true。
  if (draft.resolveByName === true && draft.acceptDefaultResolvers === true)
    next.acceptDefaultResolvers = true;
  else delete next.acceptDefaultResolvers;
  // 两个端口字段共用 `portOrUndefined` 的判据，落盘写法同上一段：合法才写，否则删键。
  const listen = portOrUndefined(draft.listenPort);
  if (listen !== undefined) next.listenPort = listen;
  else delete next.listenPort;
  const relay = portOrUndefined(draft.relayServerPort);
  if (relay !== undefined) next.relayServerPort = relay;
  else delete next.relayServerPort;
  return next;
}

/**
 * u16 端口的提交口径：合法（整数 1..=65535）返回该值，否则 `undefined`（= 调用方删键）。
 *
 * 抽成一处而不是每个字段各写一遍：越界的代价与「这个字段没生效」不是一个量级 —— `Option<u16>`
 * 装不下的值会让**整份 UserConfig 反序列化失败**（同 `server_config.rs:208` 记的那类整机不可用）。
 * 两个端口字段各写一份判据，迟早漂掉其中一份，而漂掉的那份没有任何 UI 反馈。
 *
 * 后端两处都是 `if p > 0` 才下发（`builder/endpoints.rs`）⇒ `0` 与空在两侧同为「未设」。
 */
function portOrUndefined(v: unknown): number | undefined {
  return typeof v === 'number' && Number.isInteger(v) && v >= 1 && v <= 65535 ? v : undefined;
}

// ════════════════════════════════════════════════════════════════════════════
// 出口节点下拉的候选构造
// ════════════════════════════════════════════════════════════════════════════

/**
 * 行文案（i18n 已译入，**由组件传入**）—— 本模块因此保持纯：无 react / 无 i18next 运行时依赖，
 * 也不会往这个文件里落裸中文（`i18n-coverage` 的 G1 对未登记文件要求零裸 CJK）。
 */
export interface ExitNodeLabels {
  none: string;
  custom: string;
  inUse: string;
}

/** 在线状态与是否可作出口无关。灰显只表示这行不可选。 */
function peerLabel(peer: TailscaleStatusPeer, labels: ExitNodeLabels): string {
  const parts = [peer.hostName, peer.ip].filter(Boolean);
  if (peer.exitNode) parts.push(labels.inUse);
  return parts.join(' · ');
}

/**
 * 新选择按组网 IP 寻址，同名设备上线或离线时，草稿仍指向原设备。
 * 已保存的主机名在唯一时原样回显，重名时独立显示，不替用户指定其中一台。
 */
export function exitNodeOptions(
  peers: readonly TailscaleStatusPeer[],
  savedExit: string,
  labels: ExitNodeLabels
): SelectOption[] {
  const saved = savedExit === EXIT_CUSTOM ? '' : savedExit;
  const addresses = new Map<string, string | null>();
  for (const peer of peers) {
    const ip = addresses.get(peer.hostName);
    addresses.set(peer.hostName, ip === undefined || ip === peer.ip ? peer.ip : null);
  }
  const seen = new Set<string>();
  const rows: SelectOption[] = [];
  for (const p of sortedPeers(peers, (peer) => peer.exitNodeOption)) {
    const name = addresses.get(p.hostName) === null ? '' : p.hostName;
    const value = name && name === saved ? name : p.ip || name;
    if (!value || seen.has(value)) continue;
    seen.add(value);
    const disabled = !p.exitNodeOption && value !== saved;
    rows.push([value, peerLabel(p, labels), disabled, p.online, p.exitNodeOption ? 'exit' : 'nonExit']);
  }
  if (saved && !seen.has(saved)) {
    rows.push(addresses.get(saved) === null ? [saved, saved, true] : [saved, saved]);
  }
  return [['', labels.none], ...rows, [EXIT_CUSTOM, labels.custom]];
}
