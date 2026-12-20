/** 普通节点与组网表单共用的前置代理候选和引用写回。 */
import type { ServerConfig } from '@/contracts/types';
import type { SelectOption } from './field-spec';
import { landsInEndpoints } from '@/domain/endpoint-routes';

/* 只有空值表示不串联。节点 ID 可为 'direct'，须与导入值精确匹配。 */
export const DETOUR_NONE = '';

/* 前置目标限出站节点。存量端点引用只用于回显，用户可更换或取消。 */
export function endpointDetourOptions(
  servers: readonly ServerConfig[],
  selfId: string | undefined,
  noneLabel: string,
  current?: string
): SelectOption[] {
  const options: SelectOption[] = [[DETOUR_NONE, noneLabel]];
  for (const server of servers) {
    if (server.id === selfId) continue;
    const isEndpoint = landsInEndpoints(server.protocol)
      || (server.protocol === 'custom' && server.customSettings?.isEndpoint === true);
    if (!isEndpoint) options.push([server.id, server.name]);
    else if (server.id === current) options.push([server.id, server.name, true]);
  }
  return options;
}

/** 存量 `ServerConfig.detour` → 下拉初值（缺席 = 不串联）。 */
export function detourDraftValue(server?: ServerConfig): string {
  return server?.detour ?? DETOUR_NONE;
}

/* 取消串联时删除从原节点继承的引用，避免保留旧代理。 */
export function applyDetour<T extends ServerConfig | Omit<ServerConfig, 'id'>>(
  server: T,
  value: unknown
): T {
  if (typeof value === 'string' && value !== DETOUR_NONE) server.detour = value;
  else delete server.detour;
  return server;
}
