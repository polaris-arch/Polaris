/**
 * SettingsHelper —— 提权助手子页（原型 [data-sec="helper"] L2371-2420）。
 *
 * 接 helperApi.getStatus / install / uninstall + helperApi.onUpgradeable。
 * 原型 .hc-plat 平台切换 tab（mac/win/lin）是静态 demo 用来一次性展示三平台外观的道具——
 * 真实 app 只有一个当前平台，不需要「切换看别的平台」，故不搬。
 */

import { type MouseEvent, useEffect, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { revealOnToggle } from '@/components/reveal';
import { DiagnosticRow, DiagnosticStatus, coreVerificationTone } from '@/shared/DiagnosticFields';
import { InfoIcon } from '@/components/InfoIcon';
import { helperApi, type HelperActionErrorCode, type HelperInstallMode } from '@/ipc/api-client';
import { useNavStore } from '@/store/nav-store';
import { useAppStore } from '@/store/app-store';
import { toast } from '@/lib/error-handler';
import type { HelperStatus } from '@/contracts/types/runtime';
import { Phead, Dot, Button, Spinner, FeedbackNotice } from './Primitives';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { helperActionErrorText } from '@/domain/action-error-text';
import { coreAdmissionIsDamage, coreAdmissionMessageKey } from '@/domain/core-admission';
import { useDialogStore } from '@/components/dialogs/dialog-store';
import { shellPlatformFromDataOs } from './settings-logic';
import { beginHelperInstall, clearHelperInstallFeedback, completeHelperInstall, HELPER_UPGRADE_TOAST_KEY, helperInstallSnapshot, subscribeHelperInstall } from './helper-install-session';

/** 本页唯一的原地二次确认项（原型 :4234 `helper-uninstall`）。 */
const UNINSTALL_KEY = 'helper-uninstall';

/** Helper 卡片派生态（消费 HelperStatus）。 */
type HelperState =
  | 'checking'
  | 'unsupported'
  | 'installed'
  | 'none'
  | 'cleanup-pending'
  | 'installing'
  | 'needs-upgrade'
  | 'needs-btm'
  | 'needs-repair'
  | 'admission-unavailable';

/**
 * `status === null` 必须自成一态（'checking'），**不能并进 'unsupported'**：
 * null 出现在「首帧还没拉到」与「getStatus 失败」两种情况，把它们说成「本平台不支持」是编造事实
 * ——每个用户进这一页的第一帧都会看到一句关于自己系统的假话。
 */
function deriveState(s: HelperStatus | null, trustedRegistration: boolean, cleanupPending = false): HelperState {
  if (!s) return 'checking';
  if (!s.supported) return 'unsupported';
  if (cleanupPending) return 'cleanup-pending';
  // The service determines whether a Helper protocol upgrade is required.
  if (s.upgradeable) return 'needs-upgrade';
  if (s.selectedCore?.admission && !coreAdmissionIsDamage(s.selectedCore.admission)) return 'admission-unavailable';
  // backgroundDisabled（macOS BTM 登录项被禁）比 needsRepair 更具体，需先判（contract: runtime.ts:167）。
  if (s.backgroundDisabled) return 'needs-btm';
  // Without a handshake, automatic Core registration cannot repair a missing user grant.
  if (s.needsRepair && s.version == null) return 'needs-repair';
  if (trustedRegistration && s.installed && !s.pathMismatch && s.selectedCore?.state === 'unavailable') return 'admission-unavailable';
  if (s.needsRepair) return 'needs-repair';
  if (s.installed && s.selectedCore?.state === 'absent') return 'installed';
  if (s.ready) return s.installed ? 'installed' : 'needs-repair';
  if (s.installed) return 'needs-repair';
  return 'none';
}

export default function SettingsHelper() {
  // 卡片正文已全部走 `helper.*`（此前是硬编码中文，en/ru/fa 用户看到的也是中文）：状态标题类接既有键，
  // 步骤/说明/按钮等本页独有的句子本批新立键，五语种齐备。
  const { t } = useTranslation();
  const platform = shellPlatformFromDataOs();
  const trustedRegistration = platform === 'mac' || platform === 'win' || platform === 'lin';
  const [status, setStatus] = useState<HelperStatus | null>(null);
  const needsApplicationSupport = ['UnsupportedExactObject', 'UnsupportedCapability', 'LoaderPolicy'].includes(status?.selectedCore?.admission ?? '');
  const [state, setState] = useState<HelperState>('checking');
  const [busy, setBusy] = useState(helperInstallSnapshot().busy);
  const [installFailure, setInstallFailure] = useState<HelperActionErrorCode | null>(helperInstallSnapshot().failure);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const cleanupPending = useRef(false);
  const installInFlight = useRef(false);
  const migrationConfirmation = useRef<string | null>(null);
  const cardHeading = useRef<HTMLElement>(null);
  const restoreMigrationFocus = useRef(false);
  const currentStatus = useRef<HelperStatus | null>(null);
  // Automatic reads and explicit rechecks compete for the same status view.
  const statusReadGeneration = useRef(0);
  const recheckInFlight = useRef(false);
  const { armed, confirmTwice } = useConfirmTwice();
  const confirmingUninstall = armed === UNINSTALL_KEY;

  // Saved click/confirmation closures must consult the latest accepted
  // readback, not the status captured when a dialog was opened.
  function migrationAdmissionAvailable() {
    // Cleanup debt is a presentation priority, not permission to bypass a
    // newly observed admission refusal.
    const status = currentStatus.current;
    if (status?.installed && !status.upgradeable && (status.version != null || status.selectedCore?.state === 'absent')) return false;
    const latest = deriveState(status, trustedRegistration);
    return latest !== 'checking' && latest !== 'unsupported' && latest !== 'admission-unavailable';
  }

  function publishStatus(s: HelperStatus) {
    currentStatus.current = s;
    setStatus(s);
    setState(deriveState(s, trustedRegistration, cleanupPending.current));
    if (!migrationAdmissionAvailable() && migrationConfirmation.current) {
      const dialogs = useDialogStore.getState();
      const id = migrationConfirmation.current;
      if (cardHeading.current && dialogs.stack[dialogs.stack.length - 1]?.instanceId === id
        && document.activeElement?.closest('dialog[open]')) {
        restoreMigrationFocus.current = true;
      }
      dialogs.closeInstance(id);
      migrationConfirmation.current = null;
    }
  }

  useEffect(() => {
    let alive = true;
    let wasInstalling = false;
    const readStatus = (force = false) => {
      const generation = ++statusReadGeneration.current;
      void helperApi.getStatus(force).then((s) => {
        if (!alive || generation !== statusReadGeneration.current) return;
        publishStatus(s);
      }).catch((err) => {
        if (alive && generation === statusReadGeneration.current) console.error('[SettingsHelper] getStatus failed:', err);
      });
    };
    const offInstall = subscribeHelperInstall(({ busy: installing, failure }) => {
      const settled = wasInstalling && !installing;
      wasInstalling = installing;
      setBusy(installing);
      setInstallFailure(failure);
      // The request may have started in a now-unmounted page. Read current status
      // for this surviving page; never infer ready from success or retain diagnostics.
      if (settled) readStatus(true);
    });
    // Failure stays checking, not a fabricated unsupported/absent status.
    const off = helperApi.onUpgradeable(() => readStatus());
    const offRegistered = helperApi.onCoreRegistered(() => readStatus(true));
    readStatus();
    return () => {
      alive = false;
      statusReadGeneration.current++;
      offInstall();
      off();
      offRegistered();
      if (migrationConfirmation.current) {
        useDialogStore.getState().closeInstance(migrationConfirmation.current);
        migrationConfirmation.current = null;
      }
    };
  }, []);

  useEffect(() => {
    if (!restoreMigrationFocus.current) return;
    restoreMigrationFocus.current = false;
    // Only fill a focus gap left by programmatic dismissal. Preserve other
    // dialogs, privacy lock, and focus already restored by Modal.
    if (document.activeElement === document.body
      && !useDialogStore.getState().stack.length && !useAppStore.getState().privacyMode) {
      cardHeading.current?.focus({ preventScroll: true });
    }
  }, [status]);

  /**
   * 以下三个动作都经 `onClick={install}` 这类形式挂到按钮上 —— React **丢弃**返回的 promise，
   * 故每个都必须自带 catch，否则 helperApi 一旦 reject 就是没人能接的未捕获 rejection：
   * 用户只看到按钮转一圈回到原样，不知道失败了、更不知道为什么。
   */
  function reportFailure(title: string) {
    toast.error(title, helperActionErrorText('failed', t));
  }

  // Only explicit macOS service maintenance may retire the legacy launchd job.
  function repair() {
    return runInstall(platform === 'mac' ? 'repair' : undefined);
  }

  function install() {
    return runInstall();
  }

  async function runInstall(mode?: HelperInstallMode) {
    if (mode === 'stopAndUpgrade' && !migrationAdmissionAvailable()) return;
    if (installInFlight.current) return;
    const request = beginHelperInstall();
    if (request === null) return;
    installInFlight.current = true;
    if (migrationConfirmation.current) {
      useDialogStore.getState().closeInstance(migrationConfirmation.current);
      migrationConfirmation.current = null;
    }
    let failure: HelperActionErrorCode | null = 'failed';
    try {
      const r = mode === undefined ? await helperApi.install() : await helperApi.install(mode);
      failure = r.success ? null : r.errorCode ?? 'failed';
      if (r.success) cleanupPending.current = false;
      publishStatus(r.status);
      if (r.success && r.status.installed && r.status.ready && !r.status.upgradeable) {
        toast.success(t('helper.statusInstalled'), { key: HELPER_UPGRADE_TOAST_KEY });
      }
      // W10：Rust 侧把所有失败（用户取消/脚本失败/二进制缺失）都装进 success:false 的 ok 应答——
      // 不在这里读出来，任何失败都是零反馈的「点击安装无反应」。信封不 reject，catch 永远等不到它。
      if (!r.success) {
        toast.error(t('helper.installFail'), helperActionErrorText(r.errorCode, t));
      }
    } catch (err) {
      console.error('[SettingsHelper] install failed:', err);
      reportFailure(t('helper.installFail'));
    } finally {
      installInFlight.current = false;
      completeHelperInstall(request, failure);
    }
  }

  // This is a separate explicit action. An ordinary install failure never selects it.
  function stopAndUpgrade() {
    if (!migrationAdmissionAvailable() || busy || installInFlight.current || helperInstallSnapshot().busy || !['mac', 'lin'].includes(shellPlatformFromDataOs() ?? '') || installFailure !== 'upgradeDeferred' || helperInstallSnapshot().failure !== 'upgradeDeferred') return;
    const confirmedPlatform = shellPlatformFromDataOs();
    const dialogs = useDialogStore.getState();
    if (migrationConfirmation.current && dialogs.hasInstance(migrationConfirmation.current)) return;
    const instanceId = dialogs.open({
      kind: 'confirm',
      payload: {
        title: (t) => t(confirmedPlatform === 'lin' ? 'helper.linuxStopAndUpgradeTitle' : 'helper.stopAndUpgradeTitle'),
        message: (t) => t(confirmedPlatform === 'lin' ? 'helper.linuxStopAndUpgradeWarning' : 'helper.stopAndUpgradeWarning'),
        confirmLabel: (t) => t('helper.stopAndUpgradeConfirm'),
        danger: true,
        onCancel: () => {
          if (migrationConfirmation.current === instanceId) migrationConfirmation.current = null;
        },
        onConfirm: () => {
          if (migrationConfirmation.current !== instanceId || !useDialogStore.getState().hasInstance(instanceId)) return;
          useDialogStore.getState().closeInstance(instanceId);
          migrationConfirmation.current = null;
          if (!migrationAdmissionAvailable() || shellPlatformFromDataOs() !== confirmedPlatform || !['mac', 'lin'].includes(confirmedPlatform ?? '') || installInFlight.current || helperInstallSnapshot().busy || helperInstallSnapshot().failure !== 'upgradeDeferred') return;
          void runInstall('stopAndUpgrade');
        },
      },
    });
    migrationConfirmation.current = instanceId;
  }

  /**
   * 卸载提权助手 —— **破坏性操作**，确认闸门必须真生效。
   *
   * 最早写成 `if (!window.confirm(...)) return;`：Tauri 下 confirm 返 Promise（恒 truthy），
   * 取消与确定等价 ⇒ 实为「无确认直接卸载」。后改自绘 `ConfirmDialog`，2026-07-29 再统一到
   * 原型的原地二次点击（:4234 `helper-uninstall` → `confirmTwice(t, '卸载提权助手？', …)`）。
   */
  function uninstall() {
    confirmTwice(UNINSTALL_KEY, () => {
      void (async () => {
        setBusy(true);
        try {
          const r = await helperApi.uninstall();
          if (r.success) { cleanupPending.current = false; clearHelperInstallFeedback(); }
          else if (r.errorCode === 'partialCleanup') cleanupPending.current = true;
          publishStatus(r.status);
          // W10 同族：卸载的失败/取消同样装在信封里，不读就是「点了没反应」。
          if (!r.success) {
            toast.error(t('helper.uninstallFail'), helperActionErrorText(r.errorCode, t));
          }
        } catch (err) {
          // `onClick={uninstall}` 丢弃返回值 ⇒ 不在这里 catch 就是没人能接的 rejection，用户零反馈。
          console.error('[SettingsHelper] uninstall failed:', err);
          reportFailure(t('helper.uninstallFail'));
        } finally {
          setBusy(helperInstallSnapshot().busy);
        }
      })();
    });
  }

  async function recheck(event?: MouseEvent<HTMLButtonElement>) {
    if (recheckInFlight.current || busy || helperInstallSnapshot().busy) return;
    const origin = event?.currentTarget;
    recheckInFlight.current = true;
    const generation = ++statusReadGeneration.current;
    setBusy(true);
    try {
      const s = await helperApi.getStatus(true);
      if (generation !== statusReadGeneration.current) return;
      if (!origin || document.activeElement !== origin) { publishStatus(s); return; }
      const heading = origin.closest('[data-sec="helper"]')?.querySelector('h1');
      if (!heading) { publishStatus(s); return; }
      // Keep the ownership check and explicit status commit in one browser turn.
      flushSync(() => publishStatus(s));
      if (!origin.isConnected && heading.isConnected && document.activeElement === document.body
        && document.hasFocus() && !useAppStore.getState().privacyMode
        && !useDialogStore.getState().stack.length && !document.querySelector('dialog[open]')) {
        heading.focus({ preventScroll: true });
      }
    } catch (err) {
      if (generation !== statusReadGeneration.current) return;
      console.error('[SettingsHelper] recheck failed:', err);
      reportFailure(t('helper.statusCheckFail'));
    } finally {
      recheckInFlight.current = false;
      setBusy(helperInstallSnapshot().busy);
    }
  }

  /**
   * 无「打开登录项设置」IPC 命令：best-effort 复制设置路径，供用户手动前往。
   *
   * 路径本身也走 i18n（`helper.loginItemsPath`）：它要与用户那台 macOS「系统设置」里**实际显示的**
   * 路径逐字对上才有用，照抄中文给英文系统的用户等于给了一串对不上的字。界面语言通常跟随系统语言，
   * 故按界面语言给是当前能做到的最接近的口径。同一串也用在上面的 `helper.btmDesc` 里。
   */
  async function copyLoginItemsHint() {
    try {
      await navigator.clipboard.writeText(t('helper.loginItemsPath'));
    } catch {
      // 剪贴板 API 不可用（非安全上下文）：静默兜底
    }
  }

  // These are observations about service readiness and selected installed content.
  // The status API supplies no attestation of the currently running core identity.
  const observedBoolean = (value: unknown) => typeof value === 'boolean' ? value : null;
  const protocol = (value: unknown) => typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null;
  const buildId = (value: unknown) => typeof value === 'string' && /^[A-Za-z0-9._+-]{1,96}$/.test(value) ? value : null;
  const digest = (value: unknown) => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value) ? value : null;
  const coreState = status?.selectedCore?.state;
  const observedCoreState = coreState === 'present' || coreState === 'absent' || coreState === 'invalid' || coreState === 'unavailable' ? coreState : null;
  const diagnostics = status ? {
    helper: {
      supported: observedBoolean(status.supported), installed: observedBoolean(status.installed),
      ready: observedBoolean(status.ready), loaded: observedBoolean(status.loaded),
      upgradeable: observedBoolean(status.upgradeable), needsRepair: observedBoolean(status.needsRepair),
      backgroundDisabled: observedBoolean(status.backgroundDisabled), pathMismatch: observedBoolean(status.pathMismatch),
      version: protocol(status.version), expectedProtocolVersion: protocol(status.expectedProtocolVersion),
      helperBuildId: buildId(status.helperBuildId), expectedBuildId: buildId(status.expectedBuildId),
    },
    selectedCore: status.selectedCore ? {
      id: digest(status.selectedCore.id), providerFingerprint: digest(status.selectedCore.providerFingerprint),
      state: observedCoreState,
    } : null,
  } : null;
  const booleanText = (value: unknown) => t(value === true ? 'helper.checkYes' : value === false ? 'helper.checkNo' : 'helper.checkUnknown');
  async function copyDiagnostics() {
    if (!diagnostics) return;
    setCopyState('idle');
    try {
      await navigator.clipboard.writeText(JSON.stringify(diagnostics, null, 2));
      setCopyState('copied');
    } catch {
      setCopyState('failed');
    }
  }

  // A typed deferral changes the existing primary action in place. It never
  // retries ordinary install or selects migration without the explicit confirmation.
  const migrationAvailable = migrationAdmissionAvailable() && ['mac', 'lin'].includes(shellPlatformFromDataOs() ?? '') && installFailure === 'upgradeDeferred';

  const rechecking = recheckInFlight.current;
  const recheckButton = (
    <Button variant="ghost" size="sm" onClick={recheck} disabled={busy && !rechecking} aria-disabled={rechecking || undefined}
      style={rechecking ? { opacity: 0.5, pointerEvents: 'none' } : undefined}>
      <span>{t('helper.recheck')}</span>
    </Button>
  );
  // A disappeared SCM service does not prove the protected support tree is clean.
  // Keep the same explicit-confirmation cleanup action in both recovery and none
  // states, including after reopening this page; status refresh cannot erase it.
  const uninstallButton = (
    <Button
      variant="ghost"
      size="sm"
      className={confirmingUninstall ? 'confirming' : undefined}
      onClick={uninstall}
      disabled={busy}
      style={{ color: 'hsl(var(--err))' }}
    >
      <span>
        {confirmingUninstall ? t('helper.uninstallConfirmAgain') : t('helper.uninstall')}
      </span>
    </Button>
  );

  return (
    <section className="screen" data-sec="helper">
      <Phead title={t('helper.title')} sub={t('helper.pageSub')} />

      <div className="card helper-card neutral-action-material" id="helper-card" data-state={state}>
        <div className="hc-head">
          <span className="hc-ic">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
              <path d="M12 3l7 3v6c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V6z" />
              <path d="M9 12l2 2 4-4" />
            </svg>
          </span>
          <div className="hc-tx">
            <b id="hc-daemon-name" ref={cardHeading} role="heading" aria-level={2} tabIndex={-1}>{t('helper.title')}</b>
            <div id="hc-daemon-desc">{t('helper.daemonDesc')}</div>
          </div>
        </div>

        <div className="hc-body">
          {installFailure && (
            <div data-testid="helper-install-failure" className="helper-state">
              <FeedbackNotice title={t('helper.installFail')} detail={helperActionErrorText(installFailure, t)}
                hint={t(shellPlatformFromDataOs() === 'lin' ? 'helper.linuxForwardOnlyRecovery' : 'helper.failureNextStep')} announce={false} actions={<>
              {/* Recovery remains status-only. States already exposing recheck or
                  stop-and-upgrade below keep that single action; others need it here. */}
              {!['checking', 'installed', 'cleanup-pending', 'needs-btm', 'admission-unavailable'].includes(state) && recheckButton}
              {migrationAvailable && !['none', 'needs-upgrade', 'needs-repair'].includes(state) && (
                <Button size="sm" className="danger" disabled={busy} onClick={stopAndUpgrade}>
                  {t('helper.stopAndUpgradeAction')}
                </Button>
              )}
              <Button variant="ghost" size="sm" onClick={() => useNavStore.getState().navigate('logs')}>
                {t('helper.viewLogsAction')}
              </Button>
              </>} />
            </div>
          )}
          {state === 'admission-unavailable' && (
            <div className="helper-state" data-s="admission-unavailable">
              <FeedbackNotice tone="warning" title={t(status?.selectedCore?.admission
                ? coreAdmissionMessageKey(status.selectedCore.admission) : 'helper.coreState.unavailable')}
                detail={needsApplicationSupport ? t('helper.coreAdmissionSupportHint') : undefined} actions={<>
                  {needsApplicationSupport && <Button variant="ghost" size="sm" onClick={() => useNavStore.getState().setSettingsScreen('update')}>
                    <span>{t('settings.about.checkUpdate')}</span>
                  </Button>}
                  {recheckButton}
                  {/* An absent handshake may mean lost authorization or a temporary disconnect. */}
                  {platform !== 'lin' && !status?.selectedCore?.admission && status?.needsRepair && status.version == null && (
                    <Button variant="ghost" size="sm" onClick={repair} disabled={busy}><span>{t('helper.repairAction')}</span></Button>
                  )}
                </>} />
            </div>
          )}
          {state === 'checking' && (
            <div className="helper-state" data-s="checking">
              <div className="hc-status">
                <Spinner />
                <b>{t('helper.statusChecking')}</b>
              </div>
              <div style={{ display: 'flex', gap: 9, marginTop: 14 }}>
                {recheckButton}
              </div>
            </div>
          )}

          {state === 'unsupported' && (
            <div className="helper-state" data-s="unsupported">
              <div className="hc-status">
                <Dot variant="idle" />
                {/* 旧文案「提权助手尚未接入」写于 HelperStatusSnapshot 还没有 supported 字段的年代
                    （那时 `!s.supported` 恒真，人人可见，故只能写成"没接线"）。后端早已返真值
                    （runtime/helper.rs::platform_supported → mac/win/linux 全 true），本态如今**只有真正
                    不支持的平台**才到得了，继续说"尚未接入"就成了新的错报。首帧/检测失败已由
                    'checking' 态承接，不再挤在这里。 */}
                <b>{t('helper.unsupportedTitle')}</b>
                <span className="card-sub">
                  {t('helper.unsupportedDesc')}
                </span>
              </div>
            </div>
          )}

          {(state === 'installed' || state === 'cleanup-pending') && (
            <div className="helper-state" data-s={state}>
              <div className="hc-status">
                <Dot variant={state === 'cleanup-pending' ? 'err' : status?.ready ? 'ok' : 'idle'} />
                <b>{t(state === 'cleanup-pending' ? 'helper.uninstallFail' : status?.ready ? 'helper.statusInstalled' : 'helper.checkInstallation')}</b>
              </div>
              {state === 'cleanup-pending' && <div className="card-sub">{t('helper.actionError.partialCleanup')}</div>}
              <div style={{ display: 'flex', gap: 9, marginTop: 14, flexWrap: 'wrap' }}>
                {recheckButton}
                {state === 'installed' && status?.ready && <Button variant="ghost" size="sm" onClick={install} disabled={busy}>
                  <span>{t('helper.restoreOfflineAction')}</span>
                </Button>}
                {uninstallButton}
              </div>
            </div>
          )}

          {state === 'none' && (
            <div className="helper-state" data-s="none">
              <div className="hc-status">
                <Dot variant="idle" />
                <b>{t('helper.statusNotInstalled')}</b>
              </div>
              <div className="card-sub">{t('helper.noneDesc')}</div>
              <div className="hc-steps">
                <div className="hc-step">
                  <span className="st-n">1</span>
                  <span>{t('helper.stepCopyBinary')}</span>
                </div>
                <div className="hc-step">
                  <span className="st-n">2</span>
                  <span>{t('helper.stepRegisterDaemon')}</span>
                </div>
              </div>
              <div style={{ display: 'flex', gap: 9, marginTop: 14, flexWrap: 'wrap' }}>
                <Button variant="flow" size="sm" onClick={migrationAvailable ? stopAndUpgrade : install} disabled={busy}>
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                    <path d="M12 6v12M8 14l4 4 4-4" />
                  </svg>
                  <span>{migrationAvailable ? t('helper.stopAndUpgradeAction') : t('helper.installAction')}</span>
                </Button>
                {uninstallButton}
              </div>
            </div>
          )}

          {state === 'installing' && (
            <div className="helper-state" data-s="installing">
              <div className="hc-status">
                <Spinner />
                <b>{t('helper.installing')}</b>
              </div>
              <div className="card-sub">{t('helper.installingDesc')}</div>
            </div>
          )}

          {state === 'needs-upgrade' && (
            <div className="helper-state" data-s={state}>
              <div className="hc-status">
                <Dot variant="err" style={{ background: 'hsl(var(--warn))' }} />
                <b style={{ color: 'hsl(var(--warn))' }}>{t('helper.statusUpgradeable')}</b>
              </div>
              <div className="card-sub">{t('helper.upgradeDescCard')}</div>
              <div style={{ display: 'flex', gap: 9, marginTop: 14 }}>
                <Button variant="flow" size="sm" onClick={migrationAvailable ? stopAndUpgrade : () => runInstall('upgrade')} disabled={busy}>
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                    <path d="M12 6v12M8 14l4 4 4-4" />
                  </svg>
                  <span>{migrationAvailable ? t('helper.stopAndUpgradeAction') : t('helper.upgradeHelperAction')}</span>
                </Button>
              </div>
            </div>
          )}

          {state === 'needs-btm' && (
            <div className="helper-state" data-s="needs-btm">
              <div className="hc-status">
                <Dot variant="err" />
                <b id="hc-btm-title" style={{ color: 'hsl(var(--warn))' }}>
                  {t('helper.btmTitle')}
                </b>
              </div>
              <div className="card-sub" id="hc-btm-desc">
                {t('helper.btmDesc')}
              </div>
              <div style={{ display: 'flex', gap: 9, marginTop: 14, flexWrap: 'wrap' }}>
                <Button variant="flow" size="sm" onClick={copyLoginItemsHint} disabled={busy}>
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                    <rect x="9" y="9" width="11" height="11" rx="2" />
                    <path d="M5 15V5a2 2 0 012-2h10" />
                  </svg>
                  <span id="hc-btm-btn">{t('helper.btmCopyPath')}</span>
                </Button>
                {recheckButton}
              </div>
            </div>
          )}

          {state === 'needs-repair' && (
            <div className="helper-state" data-s="needs-repair">
              <div className="hc-status">
                <Dot variant="err" />
                <b style={{ color: 'hsl(var(--warn))' }}>{t('helper.statusNeedsRepair')}</b>
              </div>
              <div className="card-sub">{t(status?.selectedCore?.admission && coreAdmissionIsDamage(status.selectedCore.admission) ? 'helper.coreAdmission.damaged' : 'helper.repairDesc')}</div>
              <div style={{ display: 'flex', gap: 9, marginTop: 14 }}>
                <Button variant="flow" size="sm" onClick={migrationAvailable ? stopAndUpgrade : repair} disabled={busy}>
                  <span>{migrationAvailable ? t('helper.stopAndUpgradeAction') : t('helper.repairAction')}</span>
                </Button>
              </div>
            </div>
          )}
          <details className="card-sub" data-testid="helper-diagnostics" style={{ marginTop: 16, minWidth: 0, overflowWrap: 'anywhere' }} onToggle={revealOnToggle}>
            <summary>{t('helper.diagnosticsTitle')}</summary>
            {status && (
              <div data-testid="helper-checks" style={{ marginTop: 12 }}>
                <b>{t('helper.checksTitle')}</b>
                <dl className="diagnostic-fields">
                  {([
                    ['checkInstallation', status.installed],
                    ['checkReady', status.ready],
                    ['checkLoaded', status.loaded],
                  ] as const).map(([key, value]) => (
                    <DiagnosticRow key={key} label={t(`helper.${key}`)}>
                      <DiagnosticStatus tone={value === true ? 'ok' : value === false ? 'warn' : 'neutral'}>
                        {booleanText(value)}
                      </DiagnosticStatus>
                    </DiagnosticRow>
                  ))}
                  <DiagnosticRow label={t('helper.selectedCoreState')}>
                    <DiagnosticStatus tone={coreVerificationTone(observedCoreState)}>
                      {observedCoreState ? t(`helper.coreState.${observedCoreState}`) : t('helper.checkUnknown')}
                    </DiagnosticStatus>
                  </DiagnosticRow>
                </dl>
                <p>{t('helper.checkScope')}</p>
              </div>
            )}
            <details className="diagnostic-fold tun-details" data-testid="helper-diagnostic-identity" onToggle={revealOnToggle}>
              <summary>{t('helper.diagnosticIdentity')}</summary>
              <div className="tun-details-body">
                <table className="diagnostic-matrix">
                  <thead><tr>
                    <td></td>
                    <th scope="col">{t('helper.diagnosticObserved')}</th>
                    <th scope="col">{t('helper.diagnosticExpected')}</th>
                  </tr></thead>
                  <tbody>
                    <tr>
                      <th scope="row">{t('helper.diagnosticProtocol')}</th>
                      <td><code>{diagnostics?.helper.version ?? t('helper.checkUnknown')}</code></td>
                      <td><code>{diagnostics?.helper.expectedProtocolVersion ?? t('helper.checkUnknown')}</code></td>
                    </tr>
                    <tr>
                      <th scope="row">{t('helper.diagnosticBuild')}</th>
                      <td><code dir="ltr">{diagnostics?.helper.helperBuildId ?? t('helper.checkUnknown')}</code></td>
                      <td><code dir="ltr">{diagnostics?.helper.expectedBuildId ?? t('helper.checkUnknown')}</code></td>
                    </tr>
                  </tbody>
                </table>
                <dl className="diagnostic-fields">
                  <DiagnosticRow label={t('helper.selectedCoreId')}>
                    {diagnostics?.selectedCore?.id ? <code dir="ltr">{diagnostics.selectedCore.id}</code> : t('helper.checkUnknown')}
                  </DiagnosticRow>
                  <DiagnosticRow label={<>{t('helper.selectedCoreProvider')}{' '}
                    <InfoIcon tip={t('helper.providerFingerprintTip')}
                      triggerLabel={t('common.viewDetails', { title: t('helper.selectedCoreProvider') })} /></>}>
                    {diagnostics?.selectedCore?.providerFingerprint
                      ? <code dir="ltr">{diagnostics.selectedCore.providerFingerprint}</code> : t('helper.checkUnknown')}
                  </DiagnosticRow>
                </dl>
              </div>
            </details>
            <div style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', gap: 8, marginTop: 14 }}>
              <Button variant="ghost" size="sm" onClick={copyDiagnostics} disabled={!diagnostics} style={{ maxWidth: '100%', whiteSpace: 'normal' }}>
                <span>{t('helper.copyDiagnostics')}</span>
              </Button>
              {copyState !== 'idle' && <p role="status">{t(copyState === 'copied' ? 'helper.diagnosticsCopied' : 'helper.diagnosticsCopyFailed')}</p>}
            </div>
            {diagnostics && <details className="diagnostic-fold" data-testid="helper-diagnostic-json" onToggle={revealOnToggle}>
              <summary>{t('helper.diagnosticViewJson')}</summary>
              <p id="helper-diagnostic-scope">{t('helper.diagnosticsScope')}</p>
              <textarea className="input diagnostic-raw" dir="ltr" readOnly spellCheck={false}
                aria-label={t('helper.diagnosticViewJson')} aria-describedby="helper-diagnostic-scope"
                value={JSON.stringify(diagnostics, null, 2)} />
            </details>}
          </details>
        </div>
      </div>

    </section>
  );
}
