/** 用户动作错误的稳定 code → 当前语种文案。诊断永远不直接渲染。 */
import type { BackupErrorCode, HelperActionErrorCode } from '@/ipc/api-client';
import type { PendingApplyResult } from '@/contracts/types';
import { IpcError } from '@/ipc/ipc-client';
import { INVALID_NODE_REASON_KEY } from './invalid-node-reason';

type Translate = (key: string) => string;

export function helperActionErrorText(
  code: HelperActionErrorCode | null | undefined,
  t: Translate,
): string {
  switch (code) {
    case 'cancelled': return t('helper.actionError.cancelled');
    case 'authorizationIncomplete': return t('helper.actionError.authorizationIncomplete');
    case 'partialCleanup': return t('helper.actionError.partialCleanup');
    case 'proxyRunning': return t('helper.actionError.proxyRunning');
    case 'unsupported': return t('helper.actionError.unsupported');
    case 'bundleMismatch': return t('helper.actionError.bundleMismatch');
    case 'missingAsset': return t('helper.actionError.missingAsset');
    case 'invalidInstallation': return t('helper.actionError.invalidInstallation');
    case 'tokenWriteFailed': return t('helper.actionError.tokenWriteFailed');
    case 'scriptWriteFailed': return t('helper.actionError.scriptWriteFailed');
    case 'authorizationLaunchFailed': return t('helper.actionError.authorizationLaunchFailed');
    case 'upgradeDeferred': return t('helper.actionError.upgradeDeferred');
    case 'installerFailed': return t('helper.actionError.installerFailed');
    case 'registrationFailed': return t('helper.actionError.registrationFailed');
    case 'notReady': return t('helper.actionError.notReady');
    default: return t('helper.actionError.failed');
  }
}

export function backupErrorText(
  code: BackupErrorCode | null | undefined,
  t: Translate,
): string {
  const invalid = (label: string) => `${t(label)} · ${t('backupImport.error.configValidationFailed')}`;
  switch (code) {
    case 'cancelled': return t('backupImport.error.cancelled');
    case 'busy': return t('backupImport.error.busy');
    case 'configLoadFailed': return t('backupImport.error.configLoadFailed');
    case 'serializeFailed': return t('backupImport.error.serializeFailed');
    case 'writeFailed': return t('backupImport.error.writeFailed');
    case 'readFailed': return t('backupImport.error.readFailed');
    case 'fileTooLarge': return t('backupImport.error.fileTooLarge');
    case 'invalidFormat': return t('backupImport.error.invalidFormat');
    case 'invalidArgs': return t('backupImport.error.invalidArgs');
    case 'changedSincePreview': return t('backupImport.error.changedSincePreview');
    case 'sharedDependencyConflict': return t('backupImport.error.sharedDependencyConflict');
    case 'configValidationFailed': return t('backupImport.error.configValidationFailed');
    case 'invalidRuleResources': return invalid('settings.section.ruleResources');
    case 'invalidNetworkProfiles': return invalid('rules.networkProfile.title');
    case 'invalidCustomAppPresets': return invalid('settings.section.customAppPresets');
    case 'invalidBypassLANList': return invalid('settings.section.bypassLanList');
    case 'serverIdentityAmbiguous': return t('backupImport.error.serverIdentityAmbiguous');
    case 'DNS_DEPENDENCY_INVALID': return t('errors.dnsDependencyInvalid');
    case 'saveFailed': return t('backupImport.error.saveFailed');
    case 'meshRoutingRequiresTrustedRestore': return t('backupImport.error.meshRoutingRequiresTrustedRestore');
    case 'meshRoutingInvalidPolicy': return t('backupImport.error.meshRoutingInvalidPolicy');
    default: return t('backupImport.error.unknown');
  }
}

/** 节点切换错误码 → 用户可操作的当前语种说明；后端诊断只进入日志。 */
export function serverSwitchErrorText(
  code: string | null | undefined,
  t: Translate,
): string {
  if (code === 'SERVER_SWITCH_READBACK_FAILED') return t('autoSelect.error.SERVER_SWITCH_READBACK_FAILED');
  if (code === 'serverIdentityAmbiguous') return t('identityRepair.ambiguous');
  if (code === 'OUTBOUND_INTERFACE_UNAVAILABLE') {
    return t('home.outboundInterfaceUnavailable');
  }
  return t('home.switchError');
}

/** Configuration validation failures use stable codes, never arbitrary backend messages. */
export function configSaveErrorText(error: unknown, t: Translate): string {
  const code = typeof error === 'object' && error !== null && 'code' in error ? error.code : undefined;
  return t(code === 'DNS_DEPENDENCY_INVALID' ? 'errors.dnsDependencyInvalid' : 'common.saveFailed');
}

export function builtinRuleRepairErrorText(error: unknown, t: Translate): string {
  if (error instanceof IpcError && error.code === 'RESOURCE_LIFECYCLE_BUSY') {
    return t('resources.repairBuiltinBusy');
  }
  if (error instanceof IpcError && error.code === 'BUILTIN_RULE_REPAIR_SYSTEM_VPN_ACTIVE') {
    return t('resources.repairBuiltinSystemVpnActive');
  }
  return t('resources.resetBuiltinFailed');
}

export function tunRollbackKey(reasons?: PendingApplyResult['reasons']): string | undefined {
  const reset = reasons?.some(r => r.path === 'inbounds' && r.code === 'TUN_SESSIONS_RESET');
  if (reasons?.some(r => r.path === 'inbounds' && r.code === 'TUN_RESTORATION_INCOMPLETE')) {
    return reset ? 'home.pendingTunRestoreAndReset' : 'home.pendingTunRestore';
  }
  return reset ? 'home.pendingTunReset' : undefined;
}

export function runtimeApplyRejectionReasonKey(reasons?: PendingApplyResult['reasons']): string | undefined {
  if (reasons?.some(reason => reason.code === 'androidTailscaleAdmissionQuarantined' && reason.path === 'endpoints.tailscale')) return 'home.pendingAndroidTailscaleReconnect';
  if (reasons?.some(reason => reason.code === 'VISION_TRANSPORT_UNSUPPORTED' && reason.path === 'outbounds.vision.transport')) return 'nodes.invalidVisionTransport';
  if (reasons?.some(reason => reason.code === 'LAN_GATEWAY_FORWARDING_UNCONFIRMED'
    && reason.path === 'inbounds.tun.gateway.forwarding')) return 'errors.lanGatewayForwardingUnconfirmed';
  return tunRollbackKey(reasons);
}

const CONFIG_REJECTED_FIELD = new Map([
  ['INVALID_ROUTE_TARGET', 'route.targetServerId'],
  ['RULE_RESOURCES_MISSING', 'route.rule_set'],
  ['NETWORK_PROFILE_RULES_PRUNED', 'networkProfiles'],
  ['SOURCE_PREPARATION_FAILED', 'route.rule_set'],
  ['INVALID_SELECTOR_INTENT', 'outbounds'],
  ['STALE_SELECTION', 'outbounds'],
  ['INVALID_DEPENDENCY_GRAPH', 'inbounds'],
  ['CERTIFICATE_PREFLIGHT_FAILED', 'certificate_providers'],
  ['ENDPOINT_PREFLIGHT_FAILED', 'endpoints'],
]);

const RUNTIME_PREPARATION_FAILURES = new Set([
  'PREPARATION_FAILED',
  'PREPARATION_PANIC',
  'PREPARATION_DEADLINE_EXCEEDED',
  'PREPARATION_CANCELED',
]);

/** Append a recognized local explanation without displaying IPC text or dynamic paths. */
export function configRejectionText(
  summaryKey: 'errors.configEditRejected' | 'home.pendingSavedApplyRejected',
  reasons: PendingApplyResult['reasons'],
  t: (key: string, vars?: Record<string, string>) => string,
): string {
  const summary = t(summaryKey);
  const detail = (key: string, vars?: Record<string, string>) => `${summary}\n${t(key, vars)}`;
  const fieldDetail = (path: string) => detail('node.customProbe.unsupportedWithPath', { path });
  const saved = summaryKey === 'home.pendingSavedApplyRejected';
  const specific = runtimeApplyRejectionReasonKey(reasons);
  // The node editor's Vision copy says the original settings were retained.
  if (specific === 'nodes.invalidVisionTransport' && saved) return fieldDetail('outbounds.vision.transport');
  if (specific) return detail(specific);
  for (const reason of reasons ?? []) {
    if (reason.code === 'NODE_RESOLVER_UNSUPPORTED' && reason.path === 'dnsConfig.nodeResolverPool') {
      return detail('errors.nodeResolverUnsupported');
    }
    if (reason.code === 'OUTBOUND_INTERFACE_UNAVAILABLE' && reason.path === 'outbounds.bind_interface') {
      return detail('errors.outboundInterfaceUnavailable');
    }
    if (reason.path === 'outbounds' && Object.prototype.hasOwnProperty.call(INVALID_NODE_REASON_KEY, reason.code)) {
      const key = INVALID_NODE_REASON_KEY[reason.code];
      return saved && key === 'nodes.invalidVisionTransport' ? fieldDetail('outbounds') : detail(key);
    }
    const field = CONFIG_REJECTED_FIELD.get(reason.code);
    if (field !== undefined && reason.path === field) return fieldDetail(field);
    if (reason.code === 'PLAN_PRECONDITION_CHANGED' && reason.path === 'runtime.apply') {
      return detail('home.pendingHotConflict');
    }
    if (reason.path === 'runtime.prepare' && RUNTIME_PREPARATION_FAILURES.has(reason.code)) {
      return detail('home.pendingApplyPreparationFailed');
    }
    if (reason.code === 'RESOURCE_LIMIT_EXCEEDED' && reason.path === 'route.tailnet_source') {
      return detail('home.pendingTailnetRouteLimit');
    }
  }
  return summary;
}

/** Read only structured codes; native diagnostics may contain private node details. */
export function serverSwitchErrorCode(error: unknown): string | undefined {
  return error && typeof error === 'object' && 'code' in error && typeof error.code === 'string' ? error.code : undefined;
}
