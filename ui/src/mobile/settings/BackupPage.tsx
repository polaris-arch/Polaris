/**
 * 设置 → 备份（移动端）。桌面对照：`components/screens/settings/SettingsBackup.tsx`。
 *
 * 类目选择整块原样保留（9 类 + 全选，`domain/backup-categories` 是同一份真值源）。
 *
 * # 导出/导入两条腿（W-18 起是**真的接上了**，不再是禁用 + 理由）
 *
 * 上一版这里写着「两个系统面板都在、缺口在 Rust 侧 `into_path()`，故按钮禁用 + 写清为什么」。
 * 那句话今天已经**过期**：`commands/picked_file.rs` 给了 content URI 感知的读写，
 * `misc/backup.rs` 的导出/导入两条腿都改成按目标形态分派 —— Android SAF 交回的
 * `FilePath::Url(content://…)` 不再被 `into_path().ok()` 吃成「用户取消了」。
 * 两颗操作已接通；说明聚焦导出选择、导入预览与恢复的边界。
 *
 * 两个系统面板仍然是**两个不同的对象**、都不是分享面板：导出走
 * `Intent.ACTION_CREATE_DOCUMENT`（tauri-plugin-dialog 的 `DialogPlugin.kt:204 saveFileDialog`）＝
 * 文件保存器；导入走 `Intent.ACTION_GET_CONTENT`（`:57 showFilePicker`）＝文件选择器。
 *
 * # 导入预览与覆盖确认
 *
 * 桌面把 `importPick → 逐类目预览勾选 → importApply` 放进 `BackupImportDialog`。移动端把预览
 * 就地展开成本页下半截的一个组；「恢复所选」再经移动表单宿主的确认面板，确认后才 apply。
 * **不做「一步到位直接 apply」**：整类替换是破坏性的，看不见要替换什么就按下去，与桌面同一个
 * 动作在两端的风险等级会不一样。
 *
 * # 失败/成功都必须看得见
 *
 * 两条腿的失败走 `commit(行 id, promise, 取文)`，错误紧贴按钮；一次性成功回执走
 * `MobileToaster` 的短 toast，不常驻占设置行。导入成功时预览会一并收起。
 */

import { useEffect, useId, useMemo, useRef, useState, type ReactElement } from 'react';
import { useTranslation } from 'react-i18next';
import { BackupSensitiveWarning } from '@/shared/BackupSensitiveWarning';
import { revealElement } from '@/components/reveal';
import {
  BACKUP_CATEGORIES,
  backupCategoryLabel,
  backupRestoreWarning,
  hasSensitiveBackupCategory,
  toggleBackupCategory,
  type BackupCategory,
  type BackupRuleChanges,
  type StandaloneTables,
} from '@/domain/backup-categories';
import { backupErrorText } from '@/domain/action-error-text';
import { api } from '@/ipc';
import type { BackupErrorCode } from '@/ipc/api-client';
import type { TFunction } from 'i18next';
import { toast } from '@/lib/error-handler';
import { closeMobileForm, openMobileForm, useMobileFormStore } from '../forms/form-store';
import { MobileButton, MobileSwitch, SettingsGroup, SettingsRow } from './SettingsChrome';
import { type CommitWrite } from './write-feedback';

/** Carry a typed backup result code to the row formatter, never a display string. */
class BackupOperationError extends Error {
  constructor(readonly code: BackupErrorCode | undefined) {
    super();
  }
}

function backupFailureText(t: TFunction, error: unknown, fallback: string): string {
  return error instanceof BackupOperationError && error.code !== undefined
    ? backupErrorText(error.code, (key) => t(key))
    : t(fallback);
}

/** 导出/导入两颗按钮所在的行 id —— `commit` 的失败回显按它定位。 */
const ACTIONS_ROW = 'backup-actions';
/** 导入预览里「恢复所选 / 放弃」那一行的 id。 */
const IMPORT_ROW = 'backup-import-actions';
const PREVIEW_VALUE_STYLE = { overflowWrap: 'anywhere' } as const;

/** `importPick` 的回执里本页要用到的那几格。 */
interface PendingImport {
  readonly filePath: string;
  readonly previewDigest: string;
  readonly fileName: string | null;
  readonly available: readonly BackupCategory[];
  readonly blockedCategories: readonly BackupCategory[];
  readonly standaloneTables?: StandaloneTables;
  readonly ruleChanges?: BackupRuleChanges;
  readonly meshRoutingOwnerServerIds: readonly string[];
  readonly counts: Partial<Record<BackupCategory, number>>;
  readonly unavailableInterfaceBindings: Partial<Record<BackupCategory, number>>;
}

function displayName(filePath: string, providerName?: string): string | null {
  if (/^content:\/\//i.test(filePath)) return providerName?.trim() || null;
  const segments = filePath.split(/[\\/]/).filter(Boolean);
  return segments.length > 0 ? segments[segments.length - 1]! : filePath;
}

export function BackupPage({ commit }: { commit: CommitWrite }): ReactElement {
  const { t } = useTranslation();
  const labelPrefix = useId();
  const isIOS = typeof document !== 'undefined' && document.documentElement.dataset.mobileOs === 'ios';
  const [selected, setSelected] = useState<Set<BackupCategory>>(() => new Set(BACKUP_CATEGORIES));
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<PendingImport | null>(null);
  const [importPick, setImportPick] = useState<Set<BackupCategory>>(() => new Set());
  const previewRef = useRef({ pending, importPick });
  previewRef.current = { pending, importPick };
  const confirmIdRef = useRef<string | null>(null);
  const restoreTrigger = useRef<HTMLButtonElement>(null);

  const allOn = selected.size === BACKUP_CATEGORIES.length;
  const selectedArr = useMemo(() => Array.from(selected), [selected]);

  /** 勾选的类里，有多少条网卡绑定在本机不存在（导入后会被回退为自动/继承）。 */
  const pendingUnavailableBindings = useMemo(() => {
    if (pending === null) return 0;
    return Array.from(importPick).reduce(
      (sum, cat) => sum + (pending.unavailableInterfaceBindings[cat] ?? 0),
      0,
    );
  }, [pending, importPick]);

  function doExport(): void {
    setBusy(true);
    commit(
      ACTIONS_ROW,
      (async () => {
        try {
          const res = await api.backup.export(selectedArr.length > 0 ? selectedArr : undefined);
          // 用户在系统保存器里按了取消不是失败 —— 什么都不说。
          // （W-18 之前，Android 上「选好了位置」也会走到这一支，那才是要修的静默。）
          if (res.errorCode === 'cancelled') return;
          if (!res.success) throw new BackupOperationError(res.errorCode);
          toast.success(t('settings.advanced.backup.exportSuccess'));
        } finally {
          setBusy(false);
        }
      })(),
      (err) => backupFailureText(t, err, 'settings.advanced.backup.exportFail'),
    );
  }

  function doImportPick(): void {
    setBusy(true);
    commit(
      ACTIONS_ROW,
      (async () => {
        try {
          const res = await api.backup.importPick();
          if (res.canceled) return;
          if (res.errorCode !== undefined || res.filePath === undefined || res.previewDigest === undefined) {
            throw new BackupOperationError(res.errorCode);
          }
          const available = res.available ?? [];
          const blockedCategories = res.blockedCategories ?? [];
          setPending({
            filePath: res.filePath,
            previewDigest: res.previewDigest,
            fileName: displayName(res.filePath, res.displayName),
            available,
            standaloneTables: res.standaloneTables,
            ruleChanges: res.ruleChanges,
            blockedCategories,
            meshRoutingOwnerServerIds: res.meshRoutingOwnerServerIds ?? [],
            counts: res.counts ?? {},
            unavailableInterfaceBindings: res.unavailableInterfaceBindings ?? {},
          });
          const selectable = available.filter((cat) => !blockedCategories.includes(cat));
          setImportPick(new Set(selectable));
        } finally {
          setBusy(false);
        }
      })(),
      (err) => backupFailureText(t, err, 'backupImport.errParse'),
    );
  }

  function doImportApply(source: PendingImport, categories: readonly BackupCategory[]): void {
    setBusy(true);
    commit(
      IMPORT_ROW,
      (async () => {
        try {
          const res = await api.backup.importApply(source.filePath, [...categories], source.previewDigest);
          if (!res.success) throw new BackupOperationError(res.errorCode);
          const fallback = res.unavailableInterfaceBindings ?? 0;
          setPending(null);
          toast.success(
            fallback > 0
              ? t('backupImport.interfaceFallbackDone', { n: fallback })
              : t('mobileSettings.backup.importDone'),
          );
        } finally {
          setBusy(false);
        }
      })(),
      (err) => backupFailureText(t, err, 'backupImport.errApply'),
    );
  }

  function confirmImport(source: PendingImport): void {
    if (busy) return;
    if (confirmIdRef.current !== null && useMobileFormStore.getState().hasInstance(confirmIdRef.current)) return;
    const categories = BACKUP_CATEGORIES.filter((cat) => importPick.has(cat));
    if (categories.length === 0) return;
    let submitted = false;
    const trigger = restoreTrigger.current;
    const confirmId = openMobileForm({
      kind: 'confirm',
      payload: {
        title: (t) => t('backupImport.confirmTitle'),
        message: (t) => `${backupRestoreWarning(t, categories, source.standaloneTables)} ${t('backupImport.confirmScope', {
          categories: categories.map((cat) => backupCategoryLabel(t, cat, source.standaloneTables)).join(' · '),
        })}`,
        confirmLabel: (t) => t('backupImport.restoreSelected'),
        danger: true,
        onCancel: () => {
          confirmIdRef.current = null;
          // Restore the visible backup action if rotation clipped it while confirmation covered the page.
          requestAnimationFrame(() => {
            if (trigger?.isConnected && trigger === document.activeElement) revealElement(trigger);
          });
        },
        onConfirm: () => {
          if (submitted || !useMobileFormStore.getState().hasInstance(confirmId)) return;
          const current = previewRef.current;
          closeMobileForm(confirmId);
          confirmIdRef.current = null;
          if (current.pending !== source || current.importPick.size !== categories.length ||
              categories.some((cat) => !current.importPick.has(cat))) return;
          submitted = true;
          doImportApply(source, categories);
        },
      },
    });
    confirmIdRef.current = confirmId;
  }

  return (
    <>
      <SettingsGroup>
        <SettingsRow
          first
          id="backup-select-all"
          label={t('settings.advanced.backup.selectAll')}
          labelId={`${labelPrefix}-select-all`}
          control={
            <MobileSwitch
              role="checkbox"
              checked={selected.size > 0 && !allOn ? 'mixed' : allOn}
              ariaLabel={t('settings.advanced.backup.selectAll')}
              ariaLabelledBy={`${labelPrefix}-select-all`}
              onChange={() => setSelected(allOn ? new Set() : new Set(BACKUP_CATEGORIES))}
            />
          }
        />
        <div className="m-item-grid m-backup-categories">
          {BACKUP_CATEGORIES.map((cat) => (
            <SettingsRow
              key={cat}
              id={`backup-${cat}`}
              label={backupCategoryLabel(t, cat)}
              labelId={`${labelPrefix}-export-${cat}`}
              control={
                <MobileSwitch
                  checked={selected.has(cat)}
                  ariaLabel={backupCategoryLabel(t, cat)}
                  ariaLabelledBy={`${labelPrefix}-export-${cat}`}
                  onChange={() => setSelected((prev) => toggleBackupCategory(prev, cat))}
                />
              }
            />
          ))}
        </div>
        {/* 两颗按钮住在一条 `SettingsRow` 里而不是一个裸 `<div>`：`commit` 的行内红字是**按行 id**
            渲染的，留在裸 div 里等于「记了错但没人显示」—— 那正是裁定 #14 要消掉的形态。 */}
        <SettingsRow
          stacked
          id={ACTIONS_ROW}
          label={t('settings.nav.backup')}
          descDetails={t('settings.backup.actionsHelp')}
          control={
            <div style={{ display: 'grid', gap: '8px', width: '100%' }}>
              {hasSensitiveBackupCategory(selected) && <BackupSensitiveWarning />}
              <div style={{ display: 'flex', gap: '8px' }}>
                <MobileButton disabled={busy || selectedArr.length === 0} onClick={doExport}>
                  {t('settings.backup.exportSelected')}
                </MobileButton>
                <MobileButton disabled={busy} onClick={doImportPick}>
                  {t('settings.backup.import')}
                </MobileButton>
              </div>
            </div>
          }
        />
      </SettingsGroup>

      {pending !== null && (
        <SettingsGroup header={t('backupImport.title')}>
          <SettingsRow
            first
            id="backup-import-file"
            label={<span style={PREVIEW_VALUE_STYLE}>{pending.fileName === null
              ? t('backupImport.selectedFile')
              : t('backupImport.fileLabel', { name: pending.fileName })}</span>}
            desc={backupRestoreWarning(t, importPick, pending.standaloneTables, pending.ruleChanges)}
            hint={
              pendingUnavailableBindings > 0
                ? t('backupImport.interfaceFallbackWarn', { n: pendingUnavailableBindings })
                : undefined
            }
          />
          <div className="m-item-grid m-backup-categories">
            {BACKUP_CATEGORIES.filter((cat) => pending.available.includes(cat)).map((cat) => (
              <SettingsRow
                key={cat}
                id={`backup-import-${cat}`}
                label={backupCategoryLabel(t, cat, pending.standaloneTables)}
                labelId={`${labelPrefix}-import-${cat}`}
                hint={cat === 'meshRouting' && pending.meshRoutingOwnerServerIds.length > 0
                  ? <span style={PREVIEW_VALUE_STYLE}>
                      {t('backupImport.meshRoutingOwners', { ids: pending.meshRoutingOwnerServerIds.join(', ') })}
                    </span>
                  : undefined}
                control={
                  <>
                    <span style={{ fontFamily: 'var(--mono)', color: 'hsl(var(--fg-dim))' }}>
                      {pending.counts[cat] ?? '—'}
                    </span>
                    <MobileSwitch
                      checked={importPick.has(cat)}
                      disabled={pending.blockedCategories.includes(cat)}
                      disabledReason={cat === 'meshRouting' && pending.blockedCategories.includes(cat)
                        ? t('backupImport.meshRoutingBlocked')
                        : undefined}
                      ariaLabel={backupCategoryLabel(t, cat, pending.standaloneTables)}
                      ariaLabelledBy={`${labelPrefix}-import-${cat}`}
                      onChange={() =>
                        setImportPick((prev) =>
                          toggleBackupCategory(prev, cat, pending.available, pending.standaloneTables),
                        )
                      }
                    />
                  </>
                }
              />
            ))}
          </div>
          <SettingsRow
            stacked
            id={IMPORT_ROW}
            label={t('backupImport.categories')}
            control={
              <div style={{ display: 'flex', gap: '8px' }}>
                <MobileButton
                  tone="primary"
                  disabled={busy || importPick.size === 0}
                  buttonRef={restoreTrigger}
                  onClick={() => confirmImport(pending)}
                >
                  {t('backupImport.restoreSelected')}
                </MobileButton>
                <MobileButton disabled={busy} onClick={() => setPending(null)}>
                  {t('common.cancel')}
                </MobileButton>
              </div>
            }
          />
        </SettingsGroup>
      )}

      {!isIOS && <SystemBackupGroup commit={commit} />}
    </>
  );
}

/**
 * 「系统备份」开关（Android Auto Backup 的运行期闸门，2026-09-25 决策：默认关、用户可开）。
 *
 * # 为什么放在备份页、不放通用页
 *
 * 用户找「备份」会来这一页；它和上面的导出是**两件不同的事**（导出 = 用户自己选位置存一个文件；
 * 系统备份 = Android 把整个应用数据交给 Google 账号 / 换机迁移），并排放、各自说清，比拆到两处更不易混。
 *
 * # 真值只在 Kotlin，不进 user config
 *
 * 开关文件住 `noBackupFilesDir`（`PolarisBackupAgent`，备份时 Rust 不在、只有它在读）。这里**不**另存一份
 * 到配置：user config 自己就会随备份走，恢复到新设备后那份副本会说「开」，而本机真值是「关」——
 * 界面与实际行为分叉，偏偏分叉在凭据会不会出设备这件事上。故读写都直走执行侧（`api.systemBackup`）。
 *
 * 读不到时开关**禁用**并在行内说读不到（`commit` 落红字），不显示成「关」：「关着」与「不知道」是两句话。
 */
function SystemBackupGroup({ commit }: { commit: CommitWrite }): ReactElement {
  const { t } = useTranslation();
  const labelId = useId();
  /** `undefined` = 正在读；`null` = 读失败。 */
  const [enabled, setEnabled] = useState<boolean | null | undefined>(undefined);

  useEffect(() => {
    let current = true;
    commit('system-backup', api.systemBackup.getStatus().then((value) => {
      if (current) setEnabled(value);
    }, (error: unknown) => {
      if (current) setEnabled(null);
      throw error;
    }), () => t('mobileSettings.backup.systemBackupReadFailed'), () => current);
    return () => { current = false; };
  }, [commit, t]);

  return (
    <SettingsGroup header={t('mobileSettings.backup.systemBackupGroup')}>
      <SettingsRow
        first
        id="system-backup"
        label={t('mobileSettings.backup.systemBackupTitle')}
        labelId={labelId}
        descDetails={t('mobileSettings.backup.systemBackupDesc')}
        control={
          <MobileSwitch
            checked={enabled === true}
            pending={enabled === undefined}
            disabled={enabled == null}
            ariaLabel={t('mobileSettings.backup.systemBackupTitle')}
            ariaLabelledBy={labelId}
            onChange={(v) =>
              commit(
                'system-backup',
                api.systemBackup.set(v).then(() => setEnabled(v)),
              )
            }
          />
        }
      />
    </SettingsGroup>
  );
}
