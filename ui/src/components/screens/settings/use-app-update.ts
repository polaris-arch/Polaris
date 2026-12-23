/**
 * 应用更新卡的唯一运行时 owner。
 *
 * 进度事件会被广播到每个窗口，因而这里同时持有状态机、订阅清理与安装期的包快照；呈现层只消费
 * 返回的状态和动作，不再复制任何状态迁移或跨 await 的一致性约束。
 */
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import i18n from '@/i18n';
import {
  updateApi,
  versionApi,
  type DialogInstallAdvisory,
  type UpdateProgressManifest,
  type VersionInfo,
} from '@/ipc/api-client';
import { toast } from '@/lib/error-handler';
import { useDialogStore } from '../../dialogs/dialog-store';
import {
  markAppVersionSkipped,
  skippedAppVersions,
  subscribeAppVersionSkipped,
} from '../../layout/app-update-banner';
import {
  appDownloadIntegrity,
  appUpdateErrText,
  formMismatchKey,
  installFailureKey,
  releaseShipsDigest,
  wireUpdateProgress,
  type AppDownloadIntegrity,
} from './settings-logic';

/* U1 取文腿 2026-09-13 搬进 `settings-logic`：移动端更新页是同一批码的第二个消费点，
   各写一份必然漂（措辞与兜底规则），而漂了两侧都只是「显示了一句话」，不会红。 */
const updateErrText = appUpdateErrText;

export type AppUpdateState =
  | 'idle'
  | 'checking'
  | 'available'
  | 'downloading'
  | 'downloaded'
  | 'manual'
  | 'error';

interface InstallSubject {
  completionUnverified?: boolean;
  path: string;
  info: UpdateProgressManifest | null;
  integrity: AppDownloadIntegrity;
}

export function useAppUpdate(includePrerelease: boolean) {
  const { t } = useTranslation();
  const openDialog = useDialogStore((s) => s.open);
  const closeDialog = useDialogStore((s) => s.close);
  const [us, setUs] = useState<AppUpdateState>('idle');
  const [appVersion, setAppVersion] = useState<string | null>(null);
  const [updateInfo, setUpdateInfo] = useState<UpdateProgressManifest | null>(null);
  const [progress, setProgress] = useState(0);
  const [receivedBytes, setReceivedBytes] = useState<number | null>(null);
  const [message, setMessage] = useState<(translate: TFunction) => string>();
  const [downloadedPath, setDownloadedPath] = useState<string | null>(null);
  const [downloadIntegrity, setDownloadIntegrity] = useState<AppDownloadIntegrity>('unknown');
  // 安装调用在飞：状态给按钮置灰用，ref 给入口去重用（同一次渲染里的两次点击读到的是同一个
  // 状态快照，只有 ref 拦得住第二次）。
  const [installing, setInstalling] = useState(false);
  const [manualCompletionUnverified, setManualCompletionUnverified] = useState(false);
  const installInFlight = useRef(false);
  const clearInFlight = useRef(false);
  const [clearingPortable, setClearingPortable] = useState(false);
  const [pendingPortable, setPendingPortable] = useState<VersionInfo['pendingPortableUpdate']>();
  const [manualInstallerOpened, setManualInstallerOpened] = useState(false);
  const [checkedChannel, setCheckedChannel] = useState<boolean | null>(null);
  const versionSkipped = useSyncExternalStore(
    subscribeAppVersionSkipped,
    () => updateInfo !== null && skippedAppVersions().has(updateInfo.version),
    () => false,
  );

  useEffect(() => {
    void versionApi
      .getInfo()
      .then((info) => {
        setAppVersion(info.appVersion);
        setPendingPortable(info.pendingPortableUpdate);
      })
      .catch(() => undefined);
  }, []);

  // Progress and install results outlive both the initiating render and its language.
  function showUpdateError(code?: string | null, detail?: string | null, fallbackKey?: string) {
    setMessage(() => (translate: TFunction) => updateErrText(code, detail, translate, fallbackKey));
  }

  // 订阅 + 挂载期快照回读。顺序、竞态否决与「两条路共用同一个 reducer」都在 `wireUpdateProgress`
  // 里（那里跑得进单测，这里跑不进）；本处只剩把一份 patch 摊到各 useState 上。
  useEffect(() => {
    return wireUpdateProgress({
      subscribe: (onFrame) => updateApi.onProgress(onFrame),
      readSnapshot: () => updateApi.getProgress(),
      resetIntegrity: () => setDownloadIntegrity('unknown'),
      applyPatch: (patch) => {
        setUs(patch.us);
        setUpdateInfo(patch.info);
        setDownloadedPath(patch.path);
        setReceivedBytes(patch.received);
        setProgress(patch.percentage);
        if (patch.us === 'error') {
          showUpdateError(patch.errorCode, patch.errorDetail);
        }
        if (patch.integrity !== null) setDownloadIntegrity(patch.integrity);
      },
    });
  }, []);

  async function checkUpdate() {
    // Ordinary checks, including failures, never discard a manual handoff.
    setUs('checking');
    setDownloadIntegrity('unknown');
    try {
      const r = await updateApi.check({ includePrerelease });
      if (r.error) throw new Error(r.error);
      setCheckedChannel(includePrerelease);
      if (r.hasUpdate && r.updateInfo) {
        setUpdateInfo(r.updateInfo);
        setUs('available');
      } else {
        setUpdateInfo(null);
        setUs('idle');
      }
    } catch (error) {
      setUpdateInfo(null);
      setUs('error');
      console.error('[update] check failed:', error);
      showUpdateError((error as { code?: string }).code, undefined, 'mobileSettings.update.checkFailedPlain');
    }
  }

  async function discardPortableAndCheck() {
    if (clearInFlight.current || installInFlight.current) return;
    clearInFlight.current = true;
    setClearingPortable(true);
    try {
      if (!manualInstallerOpened) await updateApi.clearPortableHandoff();
      // Clear local recovery only after the durable dismissal succeeded.
      setPendingPortable(undefined);
      setManualCompletionUnverified(false);
      setManualInstallerOpened(false);
      await checkUpdate();
    } catch (error) {
      // Keep the manual card/positions available for retry after a write failure.
      toast.error(updateErrText((error as { code?: string }).code, undefined, i18n.t));
    } finally {
      clearInFlight.current = false;
      setClearingPortable(false);
    }
  }

  /** 显式重新下载当前通道中的已安装版本；独立于普通新版检查，只下载后端确认的当前版本目标。 */
  async function reinstallCurrent() {
    setUs('checking');
    setDownloadIntegrity('unknown');
    try {
      const r = await updateApi.check({ includePrerelease, includeCurrent: true });
      if (r.error) throw new Error(r.error);
      if (r.hasUpdate && r.updateInfo) {
        setCheckedChannel(includePrerelease);
        setUpdateInfo(r.updateInfo);
        setUs('available');
      } else if (r.isCurrentVersion && r.updateInfo) {
        setUpdateInfo(r.updateInfo);
        await downloadTarget(r.updateInfo);
      } else {
        setUpdateInfo(null);
        setUs('error');
        setMessage(() => (translate: TFunction) => translate('settings.update.reinstallUnavailable'));
      }
    } catch (error) {
      setUpdateInfo(null);
      setUs('error');
      console.error('[update] reinstall resolution failed:', error);
      showUpdateError((error as { code?: string }).code, undefined, 'mobileSettings.update.checkFailedPlain');
    }
  }

  async function skipVersion() {
    if (!updateInfo) return;
    const version = updateInfo.version;
    try {
      await updateApi.skip(version);
      markAppVersionSkipped(version);
    } catch (error) {
      console.error('[update] skip failed:', error);
      toast.error(i18n.t('mobileSettings.update.skipFailedPlain'));
    }
  }

  async function downloadTarget(target: UpdateProgressManifest) {
    setUs('downloading');
    setProgress(0);
    setReceivedBytes(0);
    setDownloadIntegrity('unknown');
    try {
      const r = await updateApi.download(target);
      setDownloadIntegrity(appDownloadIntegrity(r));
      if (!r.success) {
        setUs('error');
        showUpdateError(r.errorCode, r.errorDetail);
      }
    } catch (error) {
      setUs('error');
      console.error('[update] download failed:', error);
      showUpdateError((error as { code?: string }).code);
    }
  }

  async function downloadUpdate() {
    if (updateInfo) await downloadTarget(updateInfo);
  }

  /** 卡片按钮的安装入口：调用在飞时不再发第二次（这一下可能停核并退出应用）。 */
  async function startInstall(confirmed = false) {
    if (installInFlight.current) return;
    if (clearInFlight.current) return;
    installInFlight.current = true;
    setInstalling(true);
    try {
      await installUpdate(confirmed);
    } finally {
      installInFlight.current = false;
      setInstalling(false);
    }
  }

  function settleInstall(next: 'manual' | 'error', message: (translate: TFunction) => string, subject: InstallSubject, manualInstallerOpened = false) {
    setUs(next);
    setManualInstallerOpened(manualInstallerOpened);
    setManualCompletionUnverified(Boolean(subject.completionUnverified));
    setUpdateInfo(subject.info);
    setDownloadedPath(subject.path);
    setDownloadIntegrity(subject.integrity);
    setMessage(() => message);
    // 落到这两屏 = 安装调用已有结论，屏上的按钮不该还停在「在飞」。
    setInstalling(false);
  }

  async function installUpdate(confirmed = false, subject?: InstallSubject) {
    const subj: InstallSubject = subject ?? {
      path: downloadedPath ?? '',
      info: updateInfo,
      integrity: downloadIntegrity,
    };
    if (!subj.path) return;
    try {
      const result = await updateApi.install(subj.path, confirmed);
      if (result.needConfirm && result.advisory) {
        // Windows 便携版：没有安装程序，这一步不弹确认框，而是落到 `manual` 卡 —— 说明要留在屏上
        // 供用户对照着做，卡上的按钮才带 `confirmed` 重调（后端此时才停核、打开文件夹并退出）。
        if (result.advisory === 'portableManualReplace') {
          settleInstall(
            'manual',
            (translate) => [
              ...(result.requiresRedownload ? [translate('settings.update.updateTrustRequired')] : []),
              ...(subj.completionUnverified ? [translate('settings.update.portableCompletionUnverified')] : []),
              translate('settings.update.portableManualReplace', { path: subj.path, dir: result.programDir ?? '' }),
            ].join('\n'),
            subj,
          );
          return;
        }
        const advisory: DialogInstallAdvisory = result.advisory;
        openDialog({
          kind: 'confirm',
          payload: {
            title: (t) => t('settings.update.advisory.title', { version: subj.info?.version ?? '' }).trim(),
            message: (t) => [t('settings.update.advisory.disconnect'), t(`settings.update.advisory.${advisory}`)].join('\n'),
            confirmLabel: (t) => t('settings.update.advisory.continue'),
            onConfirm: async () => {
              closeDialog();
              await installUpdate(true, subj);
            },
          },
        });
        return;
      }
      if (result.awaitingManualInstall) {
        settleInstall('manual', (translate) => translate('settings.update.manualInstallerOpened'), subj, true);
        return;
      }
      if (result.handedToSystem || result.reason === 'form-mismatch') {
        settleInstall('error', (translate) => translate(formMismatchKey(result.handedToSystem)), subj);
      }
    } catch (error) {
      console.error('[update] install failed:', error);
      settleInstall('error', (translate) => translate(installFailureKey((error as { code?: string }).code)), subj);
    }
  }

  const currentChannelChecked = checkedChannel === includePrerelease;
  const visibleState = us === 'available' && (!currentChannelChecked || versionSkipped) ? 'idle' : us;

  // 恢复上次手动交接的位置；同版本修复是否已覆盖无法自动证明，必须保留未确认语义。走的就是
  // 未确认的那次安装调用（后端此时只回告知、不碰代理），于是两个位置由同一条便携告知腿写到屏上，
  // 程序目录取的是此刻的真值。只在卡片空闲时接手（在途的下载 / 已下完的包优先），接手一次即止。
  useEffect(() => {
    if (!pendingPortable || visibleState !== 'idle') return;
    setPendingPortable(undefined);
    void installUpdate(false, { path: pendingPortable.archive, info: null, integrity: 'unknown', completionUnverified: pendingPortable.completionUnverified });
  }, [pendingPortable, visibleState]);

  return {
    appVersion,
    us: visibleState,
    noUpdate: visibleState === 'idle' && currentChannelChecked,
    // The card gets display facts only; action/recovery data stays with this owner.
    updateInfo: updateInfo && {
      version: updateInfo.version,
      isPrerelease: updateInfo.isPrerelease,
      publishedAt: updateInfo.publishedAt,
      fileSize: updateInfo.fileSize,
      releaseNotes: updateInfo.releaseNotes,
    },
    releaseDigestMissing: !releaseShipsDigest(updateInfo),
    progress,
    receivedBytes,
    errMsg: message?.(t) ?? '',
    downloadIntegrity,
    installing,
    manualCompletionUnverified,
    manualInstallerOpened,
    clearingPortable,
    discardPortableAndCheck,
    checkUpdate,
    reinstallCurrent,
    skipVersion,
    downloadUpdate,
    installUpdate: startInstall,
  };
}
