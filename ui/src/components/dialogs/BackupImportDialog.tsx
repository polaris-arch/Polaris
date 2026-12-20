/**
 * BackupImportDialog —— 备份导入预览弹窗（原型 #import-dialog :2748-2773）。
 *
 * UX 升级，非新增流程：`SettingsBackup.tsx` 原 `doImport()` 盲恢复全部类别（importPick 后直接拿
 * `available` 整份 importApply，无选择、无预览）。本弹窗插入一步：importPick 拿到的 `available` + `counts`
 * 先渲染成逐类目勾选预览，用户二次确认覆盖后才 importApply；两次后端调用（backupApi.importPick /
 * importApply）均为真后端，无 stub 需要降级。
 *
 * 由 SettingsBackup「导入…」按钮 `open({kind:'backup-import'})` 触发（替换原直调 doImport）。
 */

import { useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from '@/lib/error-handler';
import { backupErrorText } from '@/domain/action-error-text';
import { api } from '@/ipc';
import {
  BACKUP_CATEGORIES,
  backupCategoryLabel,
  backupRestoreWarning,
  toggleBackupCategory,
  type BackupCategory,
  type BackupRuleChanges,
  type StandaloneTables,
} from '@/domain/backup-categories';
import { cn } from '@/lib/utils';
import { Modal } from './Modal';
import { useDialogStore } from './dialog-store';
import { LOCAL_IMPORT_FILE_READ_TIMEOUT_MS, readLocalImportFile } from './local-import-file-read';

/** Same limit as the backend's `MAX_BACKUP_BYTES`. */
const BACKUP_MAX_BYTES = 16 * 1024 * 1024;

interface Picked {
  filePath: string;
  /** A dropped file has no path, so its text is imported as is. */
  content?: string;
  previewDigest: string;
  available: BackupCategory[];
  blockedCategories: BackupCategory[];
  standaloneTables?: StandaloneTables;
  ruleChanges?: BackupRuleChanges;
  meshRoutingOwnerServerIds: string[];
  counts: Partial<Record<BackupCategory, number>>;
  unavailableInterfaceBindings: Partial<Record<BackupCategory, number>>;
}

function ImportIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
      <path d="M12 3v11M8 10l4 4 4-4M4 19h16" />
    </svg>
  );
}

export function BackupImportDialog({ instanceId }: { instanceId: string }) {
  const { t } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((s) => s.closeInstance);
  const hasInstance = useDialogStore((s) => s.hasInstance);

  const [picked, setPicked] = useState<Picked | null>(null);
  const [selected, setSelected] = useState<Set<BackupCategory>>(new Set());
  const [busy, setBusy] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const pendingConfirmId = useRef<string | null>(null);
  const inFlight = useRef(false);

  const doPick = async (dropped?: File, previousProfile = false) => {
    if (inFlight.current || pendingConfirmId.current || !hasInstance(instanceId)) return;
    inFlight.current = true;
    setBusy(true);
    try {
      const read = dropped && await readLocalImportFile(dropped, LOCAL_IMPORT_FILE_READ_TIMEOUT_MS, BACKUP_MAX_BYTES);
      if (!hasInstance(instanceId)) return;
      if (read && read.kind !== 'ok') {
        toast.error(t('backupImport.errParse'), backupErrorText(read.kind === 'too_large' ? 'fileTooLarge' : 'readFailed', t));
        return;
      }
      const content = read?.text;
      const r = previousProfile
        ? await api.backup.importPick(undefined, true)
        : await api.backup.importPick(content);
      if (!hasInstance(instanceId)) return;
      if (r.canceled) return;
      const filePath = dropped?.name ?? r.filePath;
      if (!filePath || !r.previewDigest || !r.available) {
        toast.error(t('backupImport.errParse'), backupErrorText(r.errorCode, t));
        return;
      }
      setPicked({
        filePath,
        content,
        previewDigest: r.previewDigest,
        available: r.available,
        standaloneTables: r.standaloneTables,
        ruleChanges: r.ruleChanges,
        blockedCategories: r.blockedCategories ?? [],
        meshRoutingOwnerServerIds: r.meshRoutingOwnerServerIds ?? [],
        counts: r.counts ?? {},
        unavailableInterfaceBindings: r.unavailableInterfaceBindings ?? {},
      });
      const selectable = r.available.filter((cat) => !(r.blockedCategories ?? []).includes(cat));
      // A different profile is already in use. Only replace categories the user selects.
      setSelected(new Set(previousProfile ? [] : selectable));
    } catch (e) {
      if (!hasInstance(instanceId)) return;
      console.error('[BackupImportDialog] import pick failed:', e);
      toast.error(t('backupImport.errParse'), backupErrorText(undefined, t));
    } finally {
      inFlight.current = false;
      if (hasInstance(instanceId)) setBusy(false);
    }
  };

  const toggle = (cat: BackupCategory) => {
    if (picked?.blockedCategories.includes(cat)) return;
    setSelected((prev) => toggleBackupCategory(prev, cat, picked?.available, picked?.standaloneTables));
  };

  const requestClose = () => {
    if (inFlight.current || pendingConfirmId.current || !hasInstance(instanceId)) return;
    if (picked) {
      const confirmId = open({
        kind: 'confirm',
        payload: {
          title: (t) => t('backupImport.discardTitle'),
          message: (t) => t('backupImport.discardMsg'),
          confirmLabel: (t) => t('node.discard'),
          danger: true,
          onCancel: () => {
            if (pendingConfirmId.current === confirmId) pendingConfirmId.current = null;
          },
          onConfirm: () => {
            if (pendingConfirmId.current !== confirmId || !hasInstance(confirmId)) return;
            pendingConfirmId.current = null;
            closeInstance(confirmId);
            if (hasInstance(instanceId)) closeInstance(instanceId);
          },
        },
      });
      pendingConfirmId.current = confirmId;
    } else {
      closeInstance(instanceId);
    }
  };

  const applySelection = async ({ filePath, previewDigest, content }: Picked, categories: BackupCategory[]) => {
    if (inFlight.current || !hasInstance(instanceId)) return;
    inFlight.current = true;
    setBusy(true);
    try {
      const r = await api.backup.importApply(filePath, categories, previewDigest, content);
      if (!hasInstance(instanceId)) return;
      if (!r.success) {
        toast.error(t('backupImport.errApply'), backupErrorText(r.errorCode, t));
        return;
      }
      if (r.unavailableInterfaceBindings) {
        toast.warning(
          t('backupImport.interfaceFallbackDone', { n: r.unavailableInterfaceBindings }),
        );
      } else {
        toast.success(t('backupImport.restoreSuccess'));
      }
      closeInstance(instanceId);
    } catch (e) {
      if (!hasInstance(instanceId)) return;
      console.error('[BackupImportDialog] import apply failed:', e);
      toast.error(t('backupImport.errApply'), backupErrorText(undefined, t));
    } finally {
      inFlight.current = false;
      if (hasInstance(instanceId)) setBusy(false);
    }
  };

  const handleApply = () => {
    if (!picked || selected.size === 0 || inFlight.current || pendingConfirmId.current || !hasInstance(instanceId)) return;
    const categories = BACKUP_CATEGORIES.filter((cat) => selected.has(cat));
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('backupImport.confirmTitle'),
        message: (t) => [
          backupRestoreWarning(t, categories, picked.standaloneTables),
          ...categories.map((cat) => backupCategoryLabel(t, cat, picked.standaloneTables)),
        ].join('\n• '),
        confirmLabel: (t) => t('backupImport.restoreSelected'),
        danger: true,
        onCancel: () => {
          if (pendingConfirmId.current === confirmId) pendingConfirmId.current = null;
        },
        onConfirm: () => {
          if (pendingConfirmId.current !== confirmId || !hasInstance(confirmId)) return;
          pendingConfirmId.current = null;
          closeInstance(confirmId);
          return applySelection(picked, categories);
        },
      },
    });
    pendingConfirmId.current = confirmId;
  };

  const fileName = picked ? picked.filePath.split(/[\\/]/).pop() ?? picked.filePath : '';
  const previous = globalThis.window?.__POLARIS_PREVIOUS_PROFILE__;
  const offerPrevious = !picked && (previous === 'import' || previous === 'importWithRecovery');
  const selectedUnavailableInterfaceBindings = picked
    ? [...selected].reduce(
        (sum, category) => sum + (picked.unavailableInterfaceBindings[category] ?? 0),
        0,
      )
    : 0;

  return (
    <Modal
      className="form-dialog-material"
      titleId="import-dlg-title"
      title={t('backupImport.title')}
      onClose={requestClose}
      closeDisabled={busy}
      icon={<ImportIcon />}
      footer={
        <>
          <button type="button" className="btn ghost" onClick={requestClose} disabled={busy}>
            {t('common.cancel')}
          </button>
          <button
            type="button"
            className="btn flow"
            onClick={offerPrevious ? () => void doPick(undefined, true) : handleApply}
            disabled={busy || (!offerPrevious && (!picked || selected.size === 0))}
          >
            {offerPrevious ? t('backupImport.previewPrevious') : t('backupImport.restoreSelected')}
          </button>
        </>
      }
    >
      {!picked ? (
        <div
          className={cn('dz', dragOver && 'drag')}
          role="button"
          aria-disabled={busy}
          tabIndex={busy ? -1 : 0}
          onClick={() => void doPick()}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              void doPick();
            }
          }}
          onDragOver={(e) => {
            e.preventDefault();
            setDragOver(true);
          }}
          onDragLeave={() => setDragOver(false)}
          onDrop={(e) => {
            e.preventDefault();
            setDragOver(false);
            const file = e.dataTransfer.files[0];
            if (file) void doPick(file);
          }}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
            <path d="M12 3v11M8 10l4 4 4-4" />
            <path d="M4 15v3a2 2 0 002 2h12a2 2 0 002-2v-3" />
          </svg>
          <div>{t('backupImport.pickHint')}</div>
          <div style={{ fontSize: 10.5, marginTop: 4 }}>polaris-backup.json</div>
        </div>
      ) : (
        <>
          <div className="card-sub" style={{ overflowWrap: 'anywhere' }}>
            {t('backupImport.fileLabel', { name: fileName })}
          </div>
          <div className="fld">
            <label className="fld-l">{t('backupImport.categories')}</label>
            <div className="parse-list" style={{ maxHeight: 'none' }}>
              {BACKUP_CATEGORIES.filter((cat) => picked.available.includes(cat)).map((cat) => (
                <label
                  key={cat}
                  className="pl-row"
                  style={{ justifyContent: 'space-between', fontFamily: 'var(--sans)', opacity: picked.blockedCategories.includes(cat) ? 0.55 : 1 }}
                >
                  <span style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                    <span
                      className={cn('swt', selected.has(cat) && 'on')}
                      role="switch"
                      aria-checked={selected.has(cat)}
                      aria-disabled={picked.blockedCategories.includes(cat)}
                      aria-label={backupCategoryLabel(t, cat, picked.standaloneTables)}
                      tabIndex={picked.blockedCategories.includes(cat) ? -1 : 0}
                      onClick={() => toggle(cat)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') {
                          e.preventDefault();
                          toggle(cat);
                        }
                      }}
                    />
                    <span>{backupCategoryLabel(t, cat, picked.standaloneTables)}</span>
                  </span>
                  <span className="mono" style={{ color: 'hsl(var(--fg-faint))' }}>
                    {picked.counts[cat] ?? '—'}
                  </span>
                </label>
              ))}
            </div>
          </div>
          {picked.blockedCategories.includes('meshRouting') ? (
            <div className="rules-note" style={{ margin: 0 }}>
              <span>{t('backupImport.meshRoutingBlocked')}</span>
              {picked.meshRoutingOwnerServerIds.length > 0 ? (
                <span style={{ overflowWrap: 'anywhere' }}>{t('backupImport.meshRoutingOwners', { ids: picked.meshRoutingOwnerServerIds.join(', ') })}</span>
              ) : null}
            </div>
          ) : null}
          <div
            className="rules-note"
            style={{
              margin: 0,
              borderColor: 'hsl(var(--warn)/0.3)',
              background: 'hsl(var(--warn-weak)/0.5)',
              color: 'hsl(var(--warn))',
            }}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} style={{ width: 15 }}>
              <circle cx="12" cy="12" r="9" />
              <path d="M12 8v5M12 16h.01" />
            </svg>
            <span>
              {backupRestoreWarning(t, selected, picked.standaloneTables, picked.ruleChanges)}
            </span>
          </div>
          {selectedUnavailableInterfaceBindings > 0 ? (
            <div
              className="rules-note"
              style={{
                margin: 0,
                borderColor: 'hsl(var(--warn)/0.3)',
                background: 'hsl(var(--warn-weak)/0.5)',
                color: 'hsl(var(--warn))',
              }}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} style={{ width: 15 }}>
                <circle cx="12" cy="12" r="9" />
                <path d="M12 8v5M12 16h.01" />
              </svg>
              <span>
                {t('backupImport.interfaceFallbackWarn', {
                  n: selectedUnavailableInterfaceBindings,
                })}
              </span>
            </div>
          ) : null}
        </>
      )}
    </Modal>
  );
}

export default BackupImportDialog;
