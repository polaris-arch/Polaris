/** 普通节点与组网表单共用的前置代理候选和引用写回。 */
import type { ServerConfig } from '@/contracts/types';
import type { SelectOption } from './field-spec';
import { landsInEndpoints } from '@/domain/endpoint-routes';

/* 只有空值表示不串联。节点 ID 可为 'direct'，须与导入值精确匹配。 */
export const DETOUR_NONE = '';

/* 与 Rust validate_detour_graph 一致，排除自身和不能作为前置代理的端点。 */
export function endpointDetourOptions(
  servers: readonly ServerConfig[],
  selfId: string | undefined,
  noneLabel: string
): SelectOption[] {
  return [
    [DETOUR_NONE, noneLabel] as SelectOption,
    ...servers
      .filter((s) => s.id !== selfId && !landsInEndpoints(s.protocol))
      .map((s) => [s.id, s.name] as SelectOption),
  ];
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
