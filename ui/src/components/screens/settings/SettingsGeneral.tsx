/**
 * SettingsGeneral —— 通用子页（原型 [data-sec="general"] L2056-2070）。
 *
 * 两块：
 *  1. 启动：开机自启 / 静默启动 / 自动连接 / 启动时检查更新
 *  2. 隐私与安全：自动隐私锁（autoPrivacyMode）+ Polaris 密码 + 立即锁定 + 关闭日志写盘（disableLogFile，隐私 / 省盘）
 *
 * 隐私锁这几行与移动端 `mobile/settings/GeneralPage.tsx` 同一结构（隐私锁升级设计 §6.1，按 §1.3 K1 更正），
 * 判定与认证共用 `mobile/privacy-lock.ts`：
 *  · 开关：打开、关闭都先认证（J2）。没有 Polaris 密码时，打开前先展开密码设置（输入两次），保存后系统认证
 *    可用就再做一次系统认证，再打开（R4）。有密码时，系统认证可用走系统认证，不可用在本行展开当前密码确认；
 *    用户取消不提示，认证失败落在本行红字上；
 *  · Polaris 密码行：开关开着时提供设置与修改；开关关着且有密码时只提供清除（开着时后端拒绝清除）；
 *    修改、清除都先填当前密码（P-X）；
 *  · 「未生效」提示：开关开着而没有密码（旧版升级上来的用户），后端不上锁（R2）；
 *  · 立即锁定：开关开着且不是确认没有密码，走 `lockPrivacyNow`（只进不出），失败落本行红字。
 *
 * 「更新与测速」（mainSessionViaProxy + speedTestUrl）上一批曾临时寄放在本页，现已按契约归位到
 * `SettingsNetwork`。
 */

import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { UserConfig } from '@/contracts/types';
import { autoStartApi, privacyApi } from '@/ipc/api-client';
import { useAppStore } from '@/store/app-store';
import { toast } from '@/lib/error-handler';
import {
  errorCode,
  lockPrivacyNow,
  privacySettingsRows,
  submitPrivacyUnlock,
  submitSystemUnlock,
  unlockOutcomeMessageKey,
  type PrivacyAuth,
  type UnlockOutcome,
} from '@/mobile/privacy-lock';
import { Phead, SetBlock, SetRow, Switch, Button, TextInput } from './Primitives';
import { autoCheckUpdateChecked, changeAutoStart } from './settings-logic';

export interface SettingsGeneralProps {
  config: UserConfig;
  update: (patch: Partial<UserConfig>) => Promise<void>;
}

// Keep the last OS readback visible while a reopened page checks it again.
let lastAutoStart: boolean | undefined;
let autoStartChange: Promise<void> | undefined;

export default function SettingsGeneral({ config, update }: SettingsGeneralProps) {
  const { t } = useTranslation();
  const [hasPassword, setHasPassword] = useState<boolean | null>(null);
  const [passwordReadFailed, setPasswordReadFailed] = useState(false);
  const passwordReadSerial = useRef(0);
  const [autoStart, setAutoStart] = useState<boolean | null | undefined>(lastAutoStart);
  const [autoStartBusy, setAutoStartBusy] = useState(Boolean(autoStartChange));
  const alive = useRef(false);
  const autoStartReadSerial = useRef(0);
  const reportAutoStartFailure = () => toast.error(t('settings.general.autoStartTitle'), t('errors.operationFailed'));
  const reflectAutoStart = (value: boolean | null) => {
    lastAutoStart = value ?? undefined;
    if (alive.current) setAutoStart(value);
  };
  const readAutoStart = async () => {
    const serial = ++autoStartReadSerial.current;
    try {
      // A toggle from the previous visit can still be writing the OS setting.
      if (autoStartChange) await autoStartChange;
      if (!alive.current || serial !== autoStartReadSerial.current) return;
      const value = await autoStartApi.getStatus();
      if (alive.current && serial === autoStartReadSerial.current) reflectAutoStart(value);
    } catch (error) {
      if (alive.current && serial === autoStartReadSerial.current) { reflectAutoStart(null); reportAutoStartFailure(); }
      console.error('[SettingsGeneral] autostart read failed:', error);
    } finally {
      if (alive.current && serial === autoStartReadSerial.current) setAutoStartBusy(false);
    }
  };
  useEffect(() => {
    alive.current = true;
    void readAutoStart();
    return () => { alive.current = false; };
  }, []);
  // 内联密码编辑器（替代简陋 window.prompt）：editing=展开输入行，pwCurrent/pwDraft/pwRepeat=当前、新、再次输入，
  // pwErr=错误行，saving=提交中。
  const [editing, setEditing] = useState(false);
  const pwEditor = useRef<HTMLDivElement>(null);
  const passwordActionId = useId();
  const privacyToggleId = useId();
  const dismissedFrom = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (editing || !dismissedFrom.current) return;
    const trigger = document.getElementById(dismissedFrom.current);
    dismissedFrom.current = null;
    if (trigger && !trigger.matches(':disabled, [aria-disabled="true"]')) {
      trigger.focus({ preventScroll: true });
    }
  }, [editing]);
  const [pwDraft, setPwDraft] = useState('');
  const [pwErr, setPwErr] = useState('');
  const [saving, setSaving] = useState(false);
  const rejectedPasswordField = useRef<HTMLInputElement>(null);
  useLayoutEffect(() => {
    if (saving) return;
    const field = rejectedPasswordField.current;
    rejectedPasswordField.current = null;
    if (field?.isConnected && pwEditor.current?.contains(field) && !field.disabled
      && document.activeElement === document.body && document.hasFocus()
      && !useAppStore.getState().privacyMode && !document.querySelector('dialog[open]')) {
      field.focus({ preventScroll: true });
    }
  }, [saving, pwErr]);
  const [pwCurrent, setPwCurrent] = useState('');
  const [pwRepeat, setPwRepeat] = useState('');
  /** 后端判定的解锁方式，与「有没有密码」一次读齐；只决定开关用什么认证。 */
  const [auth, setAuth] = useState<PrivacyAuth | null>(null);
  /** 没有 Polaris 密码时拨开开关：先展开密码设置，保存后再打开（R4，§1.3 K1）。 */
  const [enabling, setEnabling] = useState(false);
  /** 等当前密码确认的目标开关值（系统认证不可用时改开关要先校验，R4 / R5）。 */
  const [pendingToggle, setPendingToggle] = useState<boolean | null>(null);
  const [toggleDraft, setToggleDraft] = useState('');
  const returnToPrivacyToggle = useRef(false);
  useLayoutEffect(() => {
    if (pendingToggle !== null || !returnToPrivacyToggle.current) return;
    returnToPrivacyToggle.current = false;
    const trigger = document.getElementById(privacyToggleId);
    if (trigger && !trigger.matches(':disabled, [aria-disabled="true"]')) {
      trigger.focus({ preventScroll: true });
    }
  }, [pendingToggle, privacyToggleId]);

  function dismissToggleChallenge() {
    returnToPrivacyToggle.current = true;
    setToggleDraft('');
    setPendingToggle(null);
  }
  const [privacyErr, setPrivacyErr] = useState('');
  const [lockErr, setLockErr] = useState('');
  const rows = privacySettingsRows(!!config.autoPrivacyMode, hasPassword, enabling);

  async function readPassword() {
    const serial = ++passwordReadSerial.current;
    setHasPassword(null);
    setPasswordReadFailed(false);
    try {
      const [value, method] = await Promise.all([privacyApi.hasPassword(), privacyApi.authMethod()]);
      if (alive.current && serial === passwordReadSerial.current) {
        if (typeof value === 'boolean' && method) {
          setHasPassword(value);
          setAuth(method);
        } else setPasswordReadFailed(true);
      }
    } catch (error) {
      if (alive.current && serial === passwordReadSerial.current) setPasswordReadFailed(true);
      console.error('[SettingsGeneral] privacy password status unavailable:', error);
    }
  }

  // A failed query remains unknown; it cannot authorize setting/clearing a password.
  useEffect(() => {
    void readPassword();
    return () => { passwordReadSerial.current++; };
  }, []);

  async function toggleAutoStart(next: boolean) {
    if (autoStartChange) return;
    autoStartReadSerial.current++;
    setAutoStartBusy(true);
    autoStartChange = changeAutoStart(next, autoStartApi, reflectAutoStart,
      (actual) => update({ autoStart: actual })).catch(error => {
      console.error('[SettingsGeneral] autostart change failed:', error);
      if (alive.current) reportAutoStartFailure();
    });
    try {
      await autoStartChange;
    } finally {
      autoStartChange = undefined;
      if (alive.current) setAutoStartBusy(false);
    }
  }

  function openPwEditor() {
    if (hasPassword === null) return;
    setPwCurrent('');
    setPwDraft('');
    setPwRepeat('');
    setPwErr('');
    setEditing(true);
  }

  function closePwEditor() {
    setEditing(false);
    setEnabling(false);
    setPwCurrent('');
    setPwDraft('');
    setPwRepeat('');
  }

  function dismissPwEditor() {
    // The inline editor temporarily replaces its launcher, so restore after commit.
    dismissedFrom.current = enabling ? privacyToggleId : passwordActionId;
    closePwEditor();
  }

  /** 认证结局 → 开关行：通过才把开关写成 `next`；方式变了就重读；取消不提示，其余落本行红字。 */
  const settleToggle = (next: boolean) => (outcome: UnlockOutcome): void => {
    if (outcome === 'unlocked') {
      setPendingToggle(null);
      setToggleDraft('');
      // 开关一变，密码行就在「设置/修改」与「清除」之间换形态，展开着的编辑器一并收起。
      closePwEditor();
      void update({ autoPrivacyMode: next });
      return;
    }
    if (outcome === 'method-changed') {
      setPendingToggle(null);
      void readPassword();
    }
    if (outcome === 'rejected') setToggleDraft('');
    const key = unlockOutcomeMessageKey(outcome);
    setPrivacyErr(key === null ? '' : t(key));
  };

  function togglePrivacy(next: boolean) {
    if (auth === null || hasPassword === null) return;
    setPrivacyErr('');
    if (next && !hasPassword) {
      setEnabling(true);
      openPwEditor();
    } else if (auth.method === 'system') {
      void submitSystemUnlock(t('privacy.authReasonToggle'), settleToggle(next));
    } else if (hasPassword) {
      setToggleDraft('');
      setPendingToggle(next);
    } else {
      void update({ autoPrivacyMode: false });
    }
  }

  function confirmToggle() {
    if (pendingToggle !== null) void submitPrivacyUnlock(toggleDraft, settleToggle(pendingToggle));
  }

  // 保存 Polaris 密码：开启隐私锁必须有密码兜底（§1.3 K1），开关开着只设置与修改；开关关着且有密码时
  // 本函数改做清除（传空串）。新密码输入两次，已有密码时带上当前密码（P-X），不对时后端返回
  // PRIVACY_WRONG_PASSWORD。按 R4 先设密码再打开时，保存后系统认证可用就再做一次系统认证，否则直接打开。
  async function savePassword() {
    if (saving || hasPassword === null) return;
    const clearing = rows.clearPassword;
    const local = clearing ? (pwCurrent.length === 0 ? 'privacy.enterPassword' : null)
      : pwDraft.length === 0 ? 'privacy.enterPassword'
      : pwDraft !== pwRepeat ? 'settings.general.privacyPasswordMismatch'
      : null;
    if (local !== null) {
      setPwErr(t(local));
      return;
    }
    const origin = pwEditor.current?.ownerDocument.activeElement;
    const startedInEditor = pwEditor.current?.contains(origin ?? null);
    rejectedPasswordField.current = null;
    const reportPasswordSaveFailure = (message: string) => {
      if (startedInEditor && origin instanceof HTMLInputElement) rejectedPasswordField.current = origin;
      setPwErr(message);
    };
    setSaving(true);
    setPwErr('');
    try {
      const r = await privacyApi.setPassword(clearing ? '' : pwDraft, hasPassword ? pwCurrent : undefined);
      if (!r.success) {
        reportPasswordSaveFailure(t('common.saveFailed'));
        return;
      }
      setHasPassword(!clearing);
      const enable = enabling;
      if (startedInEditor && (document.activeElement === document.body || pwEditor.current?.contains(document.activeElement))) {
        dismissedFrom.current = enabling || clearing ? privacyToggleId : passwordActionId;
      }
      closePwEditor();
      if (!enable) return;
      if (auth?.method === 'system') void submitSystemUnlock(t('privacy.authReasonToggle'), settleToggle(true));
      else void update({ autoPrivacyMode: true });
    } catch (e) {
      // 后端拒绝细节不进入密码设置 DOM；日志保留它供导出诊断排查。
      console.error('[SettingsGeneral] save privacy password failed:', e);
      reportPasswordSaveFailure(errorCode(e) === 'PRIVACY_WRONG_PASSWORD' ? t('privacy.wrongPassword') : t('common.saveFailed'));
    } finally {
      setSaving(false);
    }
  }

  const errLine = (text: string) => (
    <div role="alert" style={{ fontSize: 11.5, color: 'hsl(var(--err))' }}>{text}</div>
  );
  const pwField = (value: string, onChange: (next: string) => void, labelKey: string, autoFocus = false) => (
    <TextInput
      type="password"
      autoComplete="new-password"
      placeholder={t(labelKey)}
      aria-label={t(labelKey)}
      value={value}
      disabled={saving}
      autoFocus={autoFocus}
      onChange={(e) => onChange(e.currentTarget.value)}
      onKeyDown={(e) => {
        if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.nativeEvent.keyCode !== 229) {
          e.preventDefault();
          if (!e.repeat) void savePassword();
        }
        if (e.key === 'Escape') dismissPwEditor();
      }}
    />
  );

  return (
    <section className="screen neutral-action-material" data-sec="general">
      {/* 页标题用 `settings.general.pageTitle`（「通用」）而非侧栏那条 `settings.nav.general`（「常规」）：
          两处中文本就不同，i18n 收口不该顺手把它们统一掉——那是文案决定，不是搬运。
          同理侧栏「助手」与本页标题「提权助手」也各自保留。要统一请单独提。 */}
      <Phead title={t('settings.general.pageTitle')} sub={t('settings.general.pageSub')} />

      {/* 启动三开关均已接通后端，disabled 标记已删除（此前的「零消费者」块注释已过时）：
          - silentStart：`lib.rs` 的 `config_silent_start` 在 setup 期合并进 `start_hidden`，
            决定主窗是否首帧显示。这一条其实早就实现，之前的 disabled 属于陈旧标记。
          - autoConnect / autoCheckUpdate：`runtime/startup_tasks.rs` 落地后，启动期分别按 2s / 5s
            的一次性任务读取这两个字段（自动连接、检查更新）。
          autoPrivacyMode 不在本块（在下方「隐私与安全」），其闲置检测 useIdlePrivacyLock 同样已接线，
          故全页无 disabled 标记。（原注写「仍未接通的 autoPrivacyMode …已接线」自相矛盾，是接线落地后
          没跟着改的陈述残留，一并订正。） */}
      <SetBlock header={t('settings.general.groupStartup')}>
        <SetRow label={t('settings.general.autoStartTitle')} ctrlStyle={{
          display: 'flex', gap: 6, alignItems: 'center', visibility: autoStart === undefined ? 'hidden' : undefined,
        }}>
          {autoStart === null && <Button variant="ghost" size="sm" onClick={() => void readAutoStart()}>{t('common.retry')}</Button>}
          <Switch checked={autoStart ?? false} indeterminate={autoStart === null}
            disabled={autoStartBusy || typeof autoStart !== 'boolean'} onChange={toggleAutoStart} />
        </SetRow>
        <SetRow
          label={t('settings.general.silentStart')}
          tip={t('settings.general.silentStartDesc')}
        >
          <Switch
            checked={config.silentStart}
            onChange={(v) => void update({ silentStart: v })}
          />
        </SetRow>
        <SetRow
          label={t('settings.general.autoConnect')}
          tip={t('settings.general.autoConnectDesc')}
        >
          <Switch
            checked={config.autoConnect}
            onChange={(v) => void update({ autoConnect: v })}
          />
        </SetRow>
        <SetRow
          label={t('settings.general.autoCheckUpdate')}
          tip={t('settings.general.autoCheckUpdateDesc')}
        >
          {/* 正向语义、缺省为开：后端按 `!== false` 判定（缺省 = 开）。此前写
              `checked={config.autoCheckUpdate}`，存量配置缺该键时会显示成「关」而后端按「开」跑。 */}
          <Switch
            checked={autoCheckUpdateChecked(config)}
            onChange={(v) => void update({ autoCheckUpdate: v })}
          />
        </SetRow>
      </SetBlock>

      <SetBlock header={t('settings.general.groupPrivacy')}>
        <SetRow
          label={t('settings.general.autoPrivacyMode')}
          tip={t('settings.general.autoPrivacyModeDesc')}
          desc={privacyErr ? errLine(privacyErr)
            : rows.needsCredential ? t('settings.general.privacyNeedsCredential') : undefined}
          align={pendingToggle !== null ? 'start' : undefined}
          ctrlStyle={{ display: 'flex', gap: 6, alignItems: 'center' }}
        >
          {pendingToggle === null ? (
            <>
              {passwordReadFailed && !rows.password && (
                <Button variant="ghost" size="sm" onClick={() => void readPassword()}>
                  <span>{t('common.retry')}</span>
                </Button>
              )}
              <Switch
                id={privacyToggleId}
                checked={!!config.autoPrivacyMode}
                disabled={auth === null || hasPassword === null}
                onChange={togglePrivacy}
              />
            </>
          ) : (
            <div style={{ display: 'flex', gap: 6, width: 240 }}>
              <TextInput
                type="password"
                autoComplete="current-password"
                placeholder={t('settings.general.privacyPasswordCurrent')}
                aria-label={t('settings.general.privacyPasswordCurrent')}
                value={toggleDraft}
                autoFocus
                onChange={(e) => setToggleDraft(e.currentTarget.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Enter') confirmToggle();
                  if (e.key === 'Escape' && !e.nativeEvent.isComposing && !e.defaultPrevented) {
                    e.preventDefault();
                    dismissToggleChallenge();
                  }
                }}
                style={{ flex: 1, minWidth: 0 }}
              />
              <Button variant="flow" size="sm" onClick={confirmToggle}>
                <span>{t('common.confirm')}</span>
              </Button>
              <Button variant="ghost" size="sm" onClick={dismissToggleChallenge}>
                <span>{t('common.cancel')}</span>
              </Button>
            </div>
          )}
        </SetRow>
        {/* Polaris 密码：内联编辑器（替代 window.prompt）。开关开着，或正按 R4 先设密码再打开时显示；
            隐私锁关闭时密码不参与任何判定，恒显只会让人以为设了密码就有保护（契约 L111），
            所以关着时只在确有密码时显示，且只给「清除密码」。 */}
        {(rows.password || rows.clearPassword) && (
          <SetRow
            label={t('settings.general.privacyPassword')}
            desc={
              passwordReadFailed
                ? t('settings.general.privacyPasswordReadFailed')
                : hasPassword === null
                  ? t('settings.general.privacyPasswordUnknown')
                  : rows.clearPassword
                    ? t('settings.general.privacyPasswordClearHint')
                    : hasPassword
                      ? t('settings.general.privacyPasswordSet')
                      : t('settings.general.privacyPasswordUnset')
            }
            align={editing ? 'start' : undefined}
          >
            {editing ? (
              <div ref={pwEditor} style={{ display: 'flex', flexDirection: 'column', gap: 6, width: 240 }}>
                {hasPassword && pwField(pwCurrent, setPwCurrent, 'settings.general.privacyPasswordCurrent', true)}
                {!rows.clearPassword && pwField(pwDraft, setPwDraft, 'settings.general.privacyPasswordNew', !hasPassword)}
                {!rows.clearPassword && pwField(pwRepeat, setPwRepeat, 'settings.general.privacyPasswordRepeat')}
                <div style={{ display: 'flex', gap: 6 }}>
                  <Button variant="flow" size="sm" disabled={saving} onClick={() => void savePassword()}>
                    <span>{t(rows.clearPassword ? 'settings.general.privacyPasswordClear' : 'common.save')}</span>
                  </Button>
                  <Button variant="ghost" size="sm" disabled={saving} onClick={dismissPwEditor}>
                    <span>{t('common.cancel')}</span>
                  </Button>
                </div>
                {pwErr && errLine(pwErr)}
              </div>
            ) : (
              <div style={{ display: 'flex', gap: 6 }}>
                <Button variant="ghost" size="sm" id={passwordActionId} disabled={hasPassword === null} onClick={openPwEditor}
                  onKeyDown={(e) => { if (e.key === 'Enter' && e.repeat) e.preventDefault(); }}>
                  <span>
                    {rows.clearPassword
                      ? t('settings.general.privacyPasswordClear')
                      : hasPassword
                        ? t('settings.general.privacyPasswordChange')
                        : t('settings.general.privacyPasswordSetBtn')}
                  </span>
                </Button>
                {passwordReadFailed && <Button variant="ghost" size="sm" onClick={() => void readPassword()}>
                  <span>{t('common.retry')}</span>
                </Button>}
              </div>
            )}
          </SetRow>
        )}
        {rows.lockNow && (
          <SetRow
            label={<span aria-hidden="true">{t('settings.general.lockNow')}</span>}
            desc={lockErr ? errLine(lockErr) : undefined}
          >
            <Button size="sm" onClick={() => {
              setLockErr('');
              void lockPrivacyNow((failure) => {
                setLockErr(failure === null ? '' : t('mobileSettings.general.privacyLockFailed'));
              });
            }}>
              <span>{t('settings.general.lockNow')}</span>
            </Button>
          </SetRow>
        )}
        <SetRow
          label={t('settings.advanced.disableLogFile')}
          tip={t('settings.advanced.disableLogFileDescFull')}
        >
          <Switch
            id="disable-log-file-swt"
            checked={!!config.disableLogFile}
            onChange={(v) => void update({ disableLogFile: v })}
            aria-label={t('settings.advanced.disableLogFile')}
          />
        </SetRow>
      </SetBlock>
    </section>
  );
}
