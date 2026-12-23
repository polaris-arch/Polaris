import type {
  MeshRouteCandidate,
  MeshRouteReport,
  MeshRouteResolution,
} from '@/contracts/mesh-route-report';
import type { ServerConfig } from '@/contracts/types';
import type { TailscaleStatusEvent } from '@/contracts/tailscale-status';
import { isAccountBasedProtocol } from './endpoint-routes';

export interface MeshRouteEvidenceRow {
  candidate: MeshRouteCandidate;
  resolution: MeshRouteResolution | null;
}

/** Preserve the producer's candidate order. A missing result is unknown, never zero coverage. */
export function meshRouteEvidenceRows(report: MeshRouteReport): MeshRouteEvidenceRow[] {
  const byId = new Map(report.results.map((result) => [result.serverId, result]));
  return report.snapshot.candidates.map((candidate) => ({
    candidate,
    resolution: byId.get(candidate.serverId) ?? null,
  }));
}

/** 行标识。命名不带段前缀 —— 同一个 id（`routes`）在两段里语义不同由**所在段**表达，不靠键名重复说一遍。 */
export type MeshInfoRowId =
  // 运行期段（仅 Tailscale）
  | 'intranetIp'
  | 'activeExit'
  | 'peers'
  // 配置段
  | 'localAddress'
  | 'routes'
  | 'exitNode'
  | 'acceptRoutes';

/** 一行信息。`values` 为空 = **有数据源但此刻无值**（渲染成该行的占位文案），不是「没有数据源」。 */
export interface MeshInfoRow {
  id: MeshInfoRowId;
  values: string[];
}

/**
 * 运行期行 —— **只有 Tailscale 提供这些字段**。
 *
 * `status` 缺席（没拉到 / 该节点不在快照里）→ 返回空数组，调用方整段不画。
 */
export function meshRuntimeRows(
  server: Pick<ServerConfig, 'protocol'>,
  status: TailscaleStatusEvent | undefined,
): MeshInfoRow[] {
  if (!isAccountBasedProtocol(server.protocol) || !status) return [];
  const rows: MeshInfoRow[] = [
    // 内网 IP：tailnet 下发（100.x / fd7a:…），**没有任何配置项与之对应** —— 这正是「配置里看不到」的那一格。
    { id: 'intranetIp', values: status.tailscaleIPs },
    // 生效出口：peers 里 `exitNode=true` 的那台。与配置段的「出口节点」并排看，一眼分辨填的有没有生效。
    { id: 'activeExit', values: pickActiveExit(status) },
  ];
  // 对端在线数。`peers` 空 = 这一帧根本没带对端信息（未登录 / 刚起核），画「0/0」会被读成「一台都没在线」，
  // 那是两回事 —— 故整行不画。
  if (status.peers.length > 0) {
    const online = status.peers.filter((p) => p.online).length;
    rows.push({ id: 'peers', values: [`${online}/${status.peers.length}`] });
  }
  return rows;
}

/** 当前生效的出口对端（`exitNode=true`）→ `主机名 · IP`；没有则空数组（渲染成「无」）。 */
function pickActiveExit(status: TailscaleStatusEvent): string[] {
  const active = status.peers.find((p) => p.exitNode);
  if (!active) return [];
  return [active.ip ? `${active.hostName} · ${active.ip}` : active.hostName];
}

/**
 * 行标签的 i18n 键。穷举 Record —— 新增行 id 而漏配标签会被类型检查挡下。
 *
 * **刻意不带中文兜底**（本仓另一惯例 `t('k', '默认')` 在此不适用）：这是一张查表，兜底文案只能写成
 * 表里的裸字面量，那既会被 `i18n/i18n-coverage.test.ts` 的 G1 判为裸 CJK（`REF_KIND_DEFAULT` 那类
 * 存量正挂在债务表上），又会与 `locales/zh-CN.json` 里的真值各自漂移。五份 locale 已同批补齐，
 * 缺键会被 `locale-parity.test.ts` 抓住 —— 兜底在这里只是第二份会过期的真值。
 */
const ROW_LABEL: Record<MeshInfoRowId, string> = {
  intranetIp: 'nodes.meshInfoIntranetIp',
  activeExit: 'nodes.meshInfoActiveExit',
  peers: 'nodes.meshInfoPeers',
  localAddress: 'nodes.meshInfoLocalAddress',
  routes: 'nodes.meshInfoRoutes',
  exitNode: 'nodes.meshInfoExitNode',
  acceptRoutes: 'nodes.meshInfoAcceptRoutes',
};

/**
 * `values` 为空时那一格显示什么。同样穷举，理由同上。
 *
 * 两处不是「占位」而是**正文**：
 *  - `acceptRoutes` 恒空 values（它只在开着时入列）⇒ `meshInfoOn`（「已开启」）就是它唯一的值；
 *  - `peers` 由构造保证非空（0 对端时整行不画）⇒ 该条永不被取用，留着只为让 Record 穷举生效。
 */
const ROW_EMPTY_TEXT: Record<MeshInfoRowId, string> = {
  // An empty status frame says nothing about addresses allocated by the control server.
  intranetIp: 'nodes.meshInfoIpUnavailable',
  activeExit: 'nodes.meshInfoNone',
  peers: 'nodes.meshInfoNone',
  localAddress: 'nodes.meshInfoNone',
  routes: 'nodes.meshInfoNone',
  exitNode: 'nodes.meshInfoNone',
  acceptRoutes: 'nodes.meshInfoOn',
};

export function meshInfoRowText(row: MeshInfoRow, t: (key: string) => string) {
  return {
    label: t(ROW_LABEL[row.id]),
    value: row.values.length > 0 ? row.values.join(', ') : t(ROW_EMPTY_TEXT[row.id]),
  };
}
