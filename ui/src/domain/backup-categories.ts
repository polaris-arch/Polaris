/**
 * 选择性备份 / 恢复的**类别枚举**（跨语言类型镜像 + UI 展示顺序）。
 *
 * 9 类（存量 8 类加 portable meshRouting）：
 *   manualNodes     手动节点   —— servers（无 subscriptionId、非 endpoint 协议）
 *   meshNodes       组网节点   —— servers（无 subscriptionId、endpoint 协议，如 Tailscale/WireGuard）
 *   subscriptions   订阅源     —— subscriptions[] + 其展开节点；两者一体进出（离线也能恢复）
 *   customRules     流量规则   —— trafficRules[] + routeRuleOrder + 规则集资源
 *   dnsRules        DNS 规则   —— dnsRules[] + dnsRuleOrder
 *   dnsResources    DNS 资源   —— dnsServers[] + dnsServerGroups[] + dnsDefaults
 *   两类规则均携带网络场景、规则集及规则资源。
 *   appRules        应用分流   —— appRules[] + customAppPresets[]
 *   meshRouting     组网策略   —— 可移植 policy 意图；不含本机 epoch/ledger
 *   generalSettings 通用设置   —— 其余所有 config 字段（排除法，自动涵盖未来新增设置）
 *
 * Rust 负责数据分类、计数与恢复。预览仅按 importPick 的回执呈现，不从前端配置推断备份内容。
 */

export type BackupCategory =
  | 'manualNodes'
  | 'meshNodes'
  | 'subscriptions'
  | 'customRules'
  | 'dnsRules'
  | 'dnsResources'
  | 'appRules'
  | 'meshRouting'
  | 'generalSettings';

/**
 * 有序类别清单（UI 展示顺序 + 全选基准）。
 *
 * 与 Rust `polaris_store::backup::BACKUP_CATEGORIES` **同序**——顺序即契约，勿随手调整。
 */
export const BACKUP_CATEGORIES: readonly BackupCategory[] = [
  'manualNodes',
  'meshNodes',
  'subscriptions',
  'customRules',
  'dnsRules',
  'dnsResources',
  'appRules',
  'meshRouting',
  'generalSettings',
];

const CATEGORY_LABEL_KEYS: Record<BackupCategory, string> = {
  manualNodes: 'settings.advanced.backup.manualNodes',
  meshNodes: 'settings.advanced.backup.meshNodes',
  subscriptions: 'settings.backup.catSubscriptions',
  customRules: 'settings.backup.catCustomRules',
  dnsRules: 'settings.backup.catDnsRules',
  dnsResources: 'settings.backup.catDnsResources',
  appRules: 'settings.advanced.backup.appRules',
  meshRouting: 'settings.backup.catMeshRouting',
  generalSettings: 'settings.advanced.backup.generalSettings',
};

const TABLE_LABEL_KEYS = {
  networkProfiles: 'rules.networkProfile.title',
  customRuleSets: 'rules.cat.ruleset',
  ruleResources: 'settings.section.ruleResources',
  customAppPresets: 'settings.section.customAppPresets',
};

export type StandaloneTables = Partial<Record<BackupCategory, (keyof typeof TABLE_LABEL_KEYS)[]>>;

/** 无主规则时，预览和确认都写明实际合并的内容。 */
export function backupCategoryLabel(
  t: (key: string) => string,
  category: BackupCategory,
  standalone?: StandaloneTables,
): string {
  const tables = standalone?.[category];
  return tables?.length
    ? tables.map((key) => t(TABLE_LABEL_KEYS[key])).join(' · ')
    : t(CATEGORY_LABEL_KEYS[category]);
}

export type BackupRuleChanges = { adjusted: number; skipped: number };

export function backupRestoreWarning(
  t: (key: string, values?: { categories: string } | BackupRuleChanges) => string,
  selected: Iterable<BackupCategory>,
  standalone?: StandaloneTables,
  changes?: BackupRuleChanges,
): string {
  const categories = [...selected];
  const note = changes && (changes.adjusted || changes.skipped)
    ? t('backupImport.ruleChanges', changes)
    : '';
  if (note && !categories.length) return note;
  const merged = categories.filter((cat) => standalone?.[cat]?.length);
  const warning = !merged.length
    ? t('backupImport.replaceWarn')
    : merged.length === categories.length
      ? t('backupImport.mergeWarn')
      : t('backupImport.mixedWarn', {
          categories: merged.map((cat) => backupCategoryLabel(t, cat, standalone)).join(' · '),
        });
  return note ? `${note} ${warning}` : warning;
}

/**
 * 导出时需提示明文风险的类别：备份是未加密 JSON，这三类含订阅地址（常带 token）、服务器密码、私钥或认证密钥。
 * 桌面与移动端共用，勿各写一份。
 */
export const SENSITIVE_BACKUP_CATEGORIES: readonly BackupCategory[] = [
  'manualNodes',
  'meshNodes',
  'subscriptions',
];

/** 所选类别是否含敏感类别。 */
export function hasSensitiveBackupCategory(selected: Iterable<BackupCategory>): boolean {
  const set = new Set(selected);
  return SENSITIVE_BACKUP_CATEGORIES.some((cat) => set.has(cat));
}

/**
 * 策略规则可引用 DNS Server / Group，因此选择规则时把 DNS 资源纳入同一个依赖闭包。
 * `allowed` 用于导入旧备份：1.0 没有 dnsResources 类时不虚构一个不可见选项。
 */
export function normalizeBackupSelection(
  selected: Iterable<BackupCategory>,
  allowed: readonly BackupCategory[] = BACKUP_CATEGORIES,
): Set<BackupCategory> {
  const next = new Set(selected);
  if (next.has('dnsRules') && allowed.includes('dnsResources')) {
    next.add('dnsResources');
  }
  return next;
}

/** 只有实际恢复 DNS 规则才需要同时恢复其 DNS 服务器，单独合并场景不需要。 */
export function toggleBackupCategory(
  selected: ReadonlySet<BackupCategory>,
  category: BackupCategory,
  allowed: readonly BackupCategory[] = BACKUP_CATEGORIES,
  standalone?: StandaloneTables,
): Set<BackupCategory> {
  const next = new Set(selected);
  if (next.has(category)) {
    next.delete(category);
    if (category === 'dnsResources' && !standalone?.dnsRules) next.delete('dnsRules');
  } else {
    next.add(category);
  }
  return standalone?.dnsRules ? next : normalizeBackupSelection(next, allowed);
}
