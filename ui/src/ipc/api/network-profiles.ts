import { invoke, listen } from '../ipc-client';
import { IPC_CHANNELS } from '../../domain/ipc-channels';
import type { BuiltinDhcpStatus, ResolvedProbe } from '../../contracts/types/rules';

export type MacWifiPermissionState =
  | 'servicesDisabled' | 'notDetermined' | 'denied' | 'restricted' | 'authorized' | 'readFailed' | 'timedOut';

export type WifiReadIssue = 'readFailed' | 'serviceUnavailable' | 'accessDenied' | 'locationDisabled';

/**
 * 网络场景的只读查询。场景本身的增删改走 `api.config.patch({ networkProfiles })`；
 * 规则挂场景走规则 IPC 的 `networkProfileId` 字段。
 */
export const networkProfileApi = {
  /** 每个场景的可用性与已确认的当前 Wi-Fi 匹配。 */
  resolvedSources(): Promise<ResolvedProbe[]> {
    return invoke(IPC_CHANNELS.NETWORK_PROFILE_RESOLVED_SOURCES);
  },
  wifiChoices(): Promise<{
    connected: string[];
    saved: string[];
    connectedIssue?: WifiReadIssue;
    savedIssue?: WifiReadIssue;
  }> {
    return invoke(IPC_CHANNELS.NETWORK_PROFILE_WIFI_CHOICES);
  },
  requestWifiPermission(checkOnly?: boolean): Promise<{ granted: boolean | null; state?: MacWifiPermissionState }> {
    return invoke(IPC_CHANNELS.NETWORK_PROFILE_REQUEST_WIFI_PERMISSION, { checkOnly });
  },
  openWifiLocationSettings(): Promise<void> {
    return invoke(IPC_CHANNELS.NETWORK_PROFILE_REQUEST_WIFI_PERMISSION, { openSettings: true });
  },
  /** 内置解析器 builtin-netenv-dhcp 在本机是否可用（与生成侧同一判据）。 */
  builtinDhcpStatus(): Promise<BuiltinDhcpStatus> {
    return invoke(IPC_CHANNELS.NETWORK_PROFILE_BUILTIN_DHCP_STATUS);
  },
  /**
   * 命中态变更信号（无载荷）：当前运行代次或 Wi-Fi 匹配发生变化。
   * 收到即重拉 `resolvedSources()`（其 `matched` 是真值）—— 事件是变更信号，不复制快照。
   */
  onMatchChanged(listener: () => void): () => void {
    return listen(IPC_CHANNELS.EVENT_NETWORK_PROFILE_MATCH_CHANGED, () => listener());
  },
};

export const resolvedSources = networkProfileApi.resolvedSources;
export const builtinDhcpStatus = networkProfileApi.builtinDhcpStatus;
