import type { FieldSpec, FormValues } from './field-spec';
import { parseNumberField } from './field-spec';
import { defaultPortPlaceholder, type NodeProto } from './node-spec';
import type { ProxyModeType } from '@/contracts/types';
import type { ShellPlatform } from '@/components/screens/settings/settings-logic';

/** IKEv2's blank port follows the selected transport. Other node forms keep their existing behavior. */
export function nodeFormPort(proto: NodeProto, input: string, draft: FormValues): number | undefined {
  if (proto !== 'ikev2-client') return parseNumberField(input);
  if (!input.trim()) return Number(defaultPortPlaceholder(proto, draft.ikeTransport));
  const port = parseNumberField(input);
  return port !== undefined && Number.isInteger(port) && port >= 1 && port <= 65535 ? port : undefined;
}

/** Affects availability of the switch only. The draft keeps the saved interface preference. */
export function desktopMeshFields(
  fields: FieldSpec[],
  platform: ShellPlatform | undefined,
  mode: ProxyModeType | undefined,
  savedEnabled: boolean,
  fieldKey: 'reverseMesh' | 'sysIface' = 'reverseMesh'
): FieldSpec[] {
  const unsupported = platform === 'win' && fieldKey === 'reverseMesh';
  if (unsupported && !savedEnabled) return fields.filter((field) => field.k !== fieldKey);
  if (!unsupported && (mode === undefined || mode === 'tun')) return fields;
  const reason = unsupported
    ? 'meshInbound.systemInterfaceSavedWindows'
    : !savedEnabled
      ? 'meshInbound.systemInterfaceTunOnly'
      : mode === 'systemProxy' ? 'meshInbound.systemInterfaceSavedProxy' : 'meshInbound.systemInterfaceSavedManual';
  return fields.map((field) => field.t === 'switch' && field.k === fieldKey && !field.disabled
    ? { ...field, disabled: true, disabledHint: reason }
    : field);
}

/** Use the same platform and protocol availability as the displayed switch. */
export function desktopSystemInterfaceRequested(
  fields: readonly FieldSpec[],
  mode: ProxyModeType | undefined,
  enabled: boolean,
  fieldKey: 'reverseMesh' | 'sysIface' = 'reverseMesh',
): boolean {
  return mode === 'tun' && enabled
    && fields.some(field => field.k === fieldKey && field.t === 'switch' && !field.disabled);
}

export type WgFormGroup = 'basic' | 'routing' | 'advanced';

export const WG_FORM_GROUP_KEYS: Record<WgFormGroup, readonly string[]> = {
  basic: ['address', 'port', 'privateKey', 'localAddress', 'peerPublicKey', 'preSharedKey'],
  routing: ['allowedIPs', 'reverseMesh', 'allowInternet', 'alwaysRouteSubnets'],
  advanced: ['persistentKeepalive', 'mtu', 'workers', 'reserved', 'detour', 'bindInterface', 'onDemand'],
};

/** WireGuard 字段按用户任务分组；字段定义本身仍只有调用方的一份。 */
export function groupWgFields(fields: FieldSpec[]): Record<WgFormGroup, FieldSpec[]> {
  const inGroup = (group: WgFormGroup, key: string) => WG_FORM_GROUP_KEYS[group].includes(key);
  return {
    basic: fields.filter((field) => inGroup('basic', field.k)),
    routing: fields.filter((field) => inGroup('routing', field.k)),
    advanced: fields.filter((field) => inGroup('advanced', field.k)),
  };
}

export type TsFormGroup = 'basic' | 'routing' | 'advanced';

export const TS_FORM_GROUP_KEYS: Record<TsFormGroup, readonly string[]> = {
  basic: ['name', 'hostname', 'exitNode', 'exitNodeCustom'],
  routing: [
    'reverseMesh',
    'alwaysRouteSubnets',
    'acceptRoutes',
    'routes',
    'exitNodeAllowLanAccess',
    'advertiseRoutes',
  ],
  advanced: [
    'detour',
    'controlUrl',
    'advertiseTags',
    'ephemeral',
    'listenPort',
    'relayServerPort',
    'sshServer',
    'resolveByName',
    'acceptDefaultResolvers',
    'bindInterface',
    'onDemand',
  ],
};

/** Tailscale 字段按任务分组；FieldSpec 与保存逻辑仍各自只有一份真值。 */
export function groupTsFields(fields: FieldSpec[]): Record<TsFormGroup, FieldSpec[]> {
  const inGroup = (group: TsFormGroup, key: string) => TS_FORM_GROUP_KEYS[group].includes(key);
  return {
    basic: fields.filter((field) => inGroup('basic', field.k)),
    routing: fields.filter((field) => inGroup('routing', field.k)),
    advanced: fields.filter((field) => inGroup('advanced', field.k)),
  };
}

/**
 * OpenConnect / OpenVPN / MASQUE 组网隧道的本地语法门；内核语义仍由后端最终校验。
 * MASQUE 没有必填分支：Basic 凭据可选（服务端 users 为空时不校验），地址走 NodeDialog 通用校验。
 */
export function meshTunnelDraftError(
  proto: NodeProto,
  draft: FormValues
): { group: 'basic' | 'routing' | 'advanced'; key: 'required' | 'json' } | null {
  const present = (key: string) => typeof draft[key] === 'string' && draft[key].trim() !== '';
  if (proto === 'openconnect' && (!present('user') || !present('pwd') || !present('flavor'))) {
    return { group: 'basic', key: 'required' };
  }
  if (proto === 'openvpn-client' && (!present('user') || !present('pwd') || !present('ovpnCa'))) {
    return { group: 'basic', key: 'required' };
  }
  for (const key of ['extraJson', 'ovpnTlsExtraJson']) {
    const raw = draft[key];
    if (typeof raw !== 'string' || raw.trim() === '') continue;
    try {
      const parsed: unknown = JSON.parse(raw);
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
        return { group: 'advanced', key: 'json' };
      }
    } catch {
      return { group: 'advanced', key: 'json' };
    }
  }
  return null;
}
