/** Move the independent DHCP resolver’s reason into mobile-specific terms. */

import { PROBE_REASON_KEYS } from '@/domain/network-profile';

/** 桌面 i18n 键 → 移动端替换键。表外的键原样使用。 */
const MOBILE_REASON_KEYS: Readonly<Record<string, string>> = {
  [PROBE_REASON_KEYS.dhcpNeedsPrivilege!]: 'mobileRules.networkProfile.reasonDhcpNoPermission',
};

/** 模块级函数（引用稳定）：会作为 `useRuleDnsEffect` 的依赖进 `useMemo`。 */
export function mobileReasonKey(reasonKey: string): string {
  return MOBILE_REASON_KEYS[reasonKey] ?? reasonKey;
}
