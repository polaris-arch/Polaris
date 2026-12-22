/**
 * 代理错误码 → 用户可见文案的唯一解析点。
 *
 * 跨进程负载中的 `message` 是日志诊断：可能包含 Rust 中文、OS 原文、路径、PID 或核心
 * stderr，不得直接渲染。用户文案只由稳定 `errorCode` 选择 locale；新/未知码在映射表
 * 完成前 fail-safe 到通用本地化失败句。五语完整性与 Rust 码集对账由
 * `contracts/proxy-error-key-coverage.test.ts` 锁定。
 */

import { coreAdmissionMessageKey } from './core-admission';

/** `t(key, fallback?)` 的最小结构。 */
export type ProxyErrorTranslate = (key: string, fallback?: string) => string;

/** `ProxyErrorEvent` 与 `ProxyLifecycleEvent` 的公共子集。 */
export interface ProxyErrorTextInput {
  errorCode?: string;
  /** 仅为 wire 兼容/诊断保留；本模块刻意不读取。 */
  message?: string;
}

/** Rust `runtime/proxy.rs::code` 的全量用户可见映射。 */
export const PROXY_ERROR_TEXT_KEY: Readonly<Record<string, string>> = {
  RUNTIME_APPLY_REJECTED: 'home.pendingHotRejected',
  RUNTIME_SELECTION_REJECTED: 'home.switchError',
  VISION_TRANSPORT_UNSUPPORTED: 'nodes.invalidVisionTransport',
  STARTUP_FAILED: 'errors.startupFailed',
  CORE_LIBRARY_LOAD_FAILED: 'errors.coreLibraryLoadFailed',
  NODE_RESOLVER_UNSUPPORTED: 'errors.nodeResolverUnsupported',
  SPEED_TEST_URL_INVALID: 'errors.speedTestUrlInvalid',
  IOS_SESSION_ACTIVE: 'errors.iosSessionActive',
  IOS_FOREGROUND_REQUIRED: 'prerequisite.foregroundRequired',
  IOS_VPN_PERMISSION_DENIED: 'prerequisite.permissionDenied',
  IOS_RETIREMENT_UNKNOWN: 'errors.iosRetirementUnknown',
  IOS_PREVIOUS_OPERATION_UNCONFIRMED: 'errors.iosPreviousOperationUnconfirmed',
  IOS_STOP_CLEANUP_FAILED: 'errors.iosStopCleanupFailed',
  IOS_LEGACY_RECOVERY_ARMED: 'errors.iosLegacyRecoveryArmed',
  IOS_LEGACY_RECOVERY_EXIT_UNPROVEN: 'errors.iosLegacyRecoveryExitUnproven',
  IOS_LEGACY_RECOVERY_UNAVAILABLE: 'errors.iosLegacyRecoveryUnavailable',
  ANDROID_NATIVE_LEDGER_CAPACITY_CLOSED: 'errors.androidNativeCapacityClosed',
  PROCESS_EXITED: 'home.proxyCrashed',
  AUTO_RESTART_FAILED: 'home.proxyCrashed',
  HELPER_NOT_INSTALLED: 'errors.helperNotInstalledDesc',
  HELPER_UPGRADE_REQUIRED: 'errors.helperUpgradeRequired',
  HELPER_USER_REGISTRATION_FAILED: 'helper.actionError.registrationFailed',
  ROOT_ORPHAN_BLOCKED: 'errors.rootOrphanBlocked',
  SYSTEM_PROXY_FAILED: 'home.proxyMisdirected',
  SYSTEM_DNS_TAKEOVER_FAILED: 'errors.systemDnsTakeoverFailed',
  SYSTEM_DNS_CACHE_FLUSH_FAILED: 'errors.systemDnsCacheFlushFailed',
  EXIT_MISMATCH: 'home.proxyMisdirected',
  CORE_NOT_EXECUTABLE: 'errors.coreNotExecutable',
  LAN_GATEWAY_FORWARDING_UNCONFIRMED: 'errors.lanGatewayForwardingUnconfirmed',
  CORE_BUNDLE_MISMATCH: 'errors.coreBundleMismatch',
  HELPER_CORE_OCCUPIED: 'errors.helperCoreOccupied',
  HELPER_CORE_ABSENT: 'errors.helperCoreAbsent',
  HELPER_CORE_REGISTRATION_UNAVAILABLE: 'errors.helperCoreRegistrationUnavailable',
  HELPER_CORE_INVALID: 'errors.helperCoreInvalid',
  HELPER_CORE_MISMATCH: 'errors.helperCoreMismatch',
  CORE_ADMISSION_EXACT_OBJECT: coreAdmissionMessageKey('UnsupportedExactObject'),
  CORE_ADMISSION_UNSUPPORTED_CAPABILITY: coreAdmissionMessageKey('UnsupportedCapability'),
  CORE_ADMISSION_LOADER_POLICY: coreAdmissionMessageKey('LoaderPolicy'),
  CORE_ADMISSION_BUSY: coreAdmissionMessageKey('Busy'),
  CORE_ADMISSION_UNAVAILABLE: coreAdmissionMessageKey('Unknown'),
  BUILTIN_RULE_RESOURCES_REPAIR_REQUIRED: 'resources.repairBuiltinTitle',
  RULE_RESOURCES_MISSING: 'home.ruleResourcesMissing',
  NETWORK_PROFILE_RULES_PRUNED: 'home.networkProfileRulesPruned',
  OUTBOUND_INTERFACE_UNAVAILABLE: 'errors.outboundInterfaceUnavailable',
  SYSTEM_INTERFACE_REQUIRES_HELPER: 'errors.systemInterfaceRequiresHelper',
  SYSTEM_INTERFACE_UNSUPPORTED: 'errors.systemInterfaceUnsupported',
  MESH_INBOUND_SYSTEM_INTERFACE: 'errors.meshInboundSystemInterface',
  HELPER_GATE_ABORTED: 'errors.helperGateAborted',
  TUN_ROUTE_NOT_CAPTURED: 'errors.tunRouteNotCaptured',
  TUN_ADAPTER_MISSING: 'errors.tunAdapterMissing',
  TUN_ADDRESS_UNAVAILABLE: 'errors.tunAddressUnavailable',
  VPN_PERMISSION_DENIED: 'errors.vpnPermissionDenied',
};

/** 命中稳定码返回译文；未知/缺码返回 `null`，不渲染诊断 `message`。 */
export function proxyErrorReason(
  data: ProxyErrorTextInput,
  t: ProxyErrorTranslate
): string | null {
  const code = data.errorCode;
  if (code !== undefined && Object.prototype.hasOwnProperty.call(PROXY_ERROR_TEXT_KEY, code)) {
    return t(PROXY_ERROR_TEXT_KEY[code]);
  }
  return null;
}

/** toast 等必须有文字的出口：未知/缺码落五语通用失败句。 */
export function proxyErrorText(data: ProxyErrorTextInput, t: ProxyErrorTranslate): string {
  return proxyErrorReason(data, t) ?? t('errors.operationFailed');
}
