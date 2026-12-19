/**
 * 设置 → 通用（移动端）。桌面对照：`components/screens/settings/SettingsGeneral.tsx`。
 *
 * # 两块，与桌面同序（IA §2.4）
 *
 *  1. 启动：**启动即连接** + **启动即检查更新** 原样保留；**静默启动**去掉（没有窗口可以隐藏地启动）；
 *     **开机自启**（`autoStart`）换了对象：Android 上是「开机自动连接」开关，另有系统的
 *     「始终开启的 VPN」跳转项与之并列，见下。
 *
 * # 开机自动连接：应用自己的开关（`autoStart`，2026-09-25）
 *
 * 与桌面同一条写腿：`autoStartApi.set`（执行侧真值：桌面是 OS launch agent，Android 是 Kotlin 侧
 * 标记文件，开机时由 `BootReceiver` 读 —— 那一刻 Rust 不在）+ `update({ autoStart })`（配置落盘）。
 * 语义是「开机后，若上次没有主动断开、已授权 VPN、有可用配置，就连上」；它**不**做掉线重连、
 * **不**拦截未走 VPN 的流量 —— 那两件是下面系统「始终开启的 VPN」的事，两行的说明各自写清区别。
 *
 * 🔴 **显示值读执行侧真值，不读 `config.autoStart`**（2026-09-25，同备份页「系统备份」开关的口径）。
 * user config 会随系统备份走：备份开关打开后换机 / 恢复，副本里的 `autoStart` 说「开」，而本机
 * Kotlin 那份标记文件（`noBackupFilesDir`，不随备份走）说「关」—— 界面与开机时的实际行为分叉。
 * 故开关挂载时经 `autoStartApi.getStatus()`（Rust `auto_start_get_status` → 桥 → Kotlin）读真值；
 * 读回前不画开关（只占位），读失败时**禁用**并在这一行落红字（「关着」与「不知道」是两句话）。`config.autoStart`
 * 只作写入镜像（与桌面同一个字段，四屏对差门按这条写腿算「已接」）。
 *  2. 隐私与安全：**自动隐私锁 + 锁屏密码 + 关闭日志写盘**。前两行 2026-09-06（W-16）落地，
 *     此前是一句缺席说明，理由见下。
 *
 * # 始终开启的 VPN：跳转项，**不是开关**（IA 裁定 #8）
 *
 * Android 上「始终开启的 VPN」是**系统设置**里的一格，应用无权代为打开。做成一个看起来像开关的
 * 东西就是骗：用户拨了它，回来发现没生效，且没有任何反馈。裁定给的形态是「去系统设置开启 ›」的
 * 跳转项，而跳转要一条原生腿 —— **那条腿 2026-09-06（W-17）接上了**
 * （`system-settings-bridge.ts` ⇄ `MainActivity.installVpnSettingsBridge`）。
 *
 * 三件事必须一起看，少一件这一行就会重新变成骗人的东西：
 *  · **桥不在就不画成可点的**（桌面调试档 / 浏览器直开 / WebView < 88）。一个点了必然失败的跳转项
 *    比一行说明更坏，故 `hasVpnSettingsBridge()` 为假时退化成不可点的说明行。
 *  · **标题旁的说明保留路径**（`bootConnectPath`）。跳转的落点是系统的 **VPN 列表页** ——
 *    `android.provider.Settings` 里没有任何 always-on VPN 的 action 常量（实测 android-34 的
 *    `android.jar` 常量池），列表页就是公开面的最深处。剩下「Polaris → 始终开启的 VPN」两跳
 *    由这段说明指引。
 *  · **跳不过去要看得见**。原生侧两个分支各发一条回执，失败经本屏那条 `commit` 落成行内红字
 *    （裁定 #14：点了没反应 = 静默失败）。
 * 判据钉的仍是「它不是 switch」这条不变量（`MobileSettings.test.tsx`），外加桥在/不在两档的形态。
 *
 * # 隐私锁整组（W-16；2026-12 按隐私锁升级设计 C3 重写，设计 §6.1）
 *
 * 开启隐私锁就必须有一个 Polaris 密码作兜底（设计 §1.3 K1，R6 作废）。后端判定的解锁方式只决定
 * 「用什么认证」，显示哪几行看「有没有 Polaris 密码」（`privacySettingsRows`）：
 *  · 开关：打开、关闭都先认证（J2）。没有 Polaris 密码时，打开前先展开密码设置（输入两次），保存后
 *    系统认证可用就再做一次系统认证，再打开（R4）。有密码时，系统认证可用走系统认证，不可用在本行展开
 *    Polaris 密码确认。用户取消不提示；
 *  · Polaris 密码行：开关开着时提供设置与修改；开关关着且有密码时只提供清除（开着时后端拒绝清除）；
 *    修改、清除都先填当前密码（P-X）；
 *  · 「未生效」提示：开关开着而没有密码（旧版升级上来的用户），后端不上锁（R2）；
 *  · 「设置系统锁屏」：Android 上系统没有锁屏、密码行在显示时，挂在开关行提示处，直达系统安全设置；
 *  · 立即锁定：开关开着且不是确认没有密码，走 `privacy-lock.ts` 的 `lockPrivacyNow`（只进不出）。
 *
 * # 🔴 本页不碰隐私态的退出
 *
 * 本页结构上不含任何 `setPrivacyMode` —— 判据有一条负向断言钉着它。认证走 `privacy-lock.ts`
 * 的 `submitSystemUnlock` / `submitPrivacyUnlock`，上锁走 `lockPrivacyNow`，三者都住在那个文件里。
 *
 * 密码行**仅在隐私锁开启时显示**（契约 L111，同桌面 `SettingsGeneral.tsx:146`），R4 先设密码再打开那一档除外：
 * 锁关着时密码不参与任何判定，恒显只会让人以为「设了密码就有保护」；锁关着且确有密码时只给「清除密码」。
 */

import { useEffect, useId, useLayoutEffect, useState, type ReactElement } from 'react';
import { useTranslation } from 'react-i18next';
import { autoCheckUpdateChecked } from '@/components/screens/settings/settings-logic';
import { autoStartApi, privacyApi } from '@/ipc/api-client';
import {
  MobileButton,
  MobileSwitch,
  MobileTextInput,
  SettingsGroup,
  SettingsRow,
} from './SettingsChrome';
import { hasVpnSettingsBridge, openSystemVpnSettings } from './system-settings-bridge';
import { writeFailureText } from './write-feedback';
import {
  errorCode,
  lockPrivacyNow,
  openLockSettings,
  privacySettingsRows,
  submitPrivacyUnlock,
  submitSystemUnlock,
  unlockOutcomeMessageKey,
  type PrivacyAuth,
  type UnlockOutcome,
} from '../privacy-lock';
import type { MobileSettingsPageProps } from './settings-pages';

/*
 * ⚠️ 行 id 一律**写成字面量**（不抽常量）。不是风格问题：⑩ 组那条「每一处写腿都挂在 `commit(` 上、
 * 且登记表与源码逐值对差」的判据是按 `commit('<id>'` 这个**字面**形态扫的，抽成常量会让这两条
 * 写腿整条离开它的取材面 —— 于是「忘了接回显」这件事在这两行上没有任何门看得见。
 * 同一条口径下本屏其余六页也全是字面量。
 */

export function GeneralPage({ config, update, commit }: MobileSettingsPageProps): ReactElement {
  const { t } = useTranslation();
  const autoPrivacyMode = !!config.autoPrivacyMode;
  const isIOS = typeof document !== 'undefined' && document.documentElement.dataset.mobileOs === 'ios';
  /** 开机自动连接的执行侧真值。`undefined` = 正在读；`null` = 读失败。 */
  const [autoStart, setAutoStart] = useState<boolean | null | undefined>(undefined);
  useEffect(() => {
    if (isIOS) return;
    let current = true;
    commit('auto-start', autoStartApi.getStatus().then((value) => {
      if (current) setAutoStart(value);
    }, (error: unknown) => {
      if (current) setAutoStart(null);
      throw error;
    }), () => t('mobileSettings.general.autoStartReadFailed'), () => current);
    return () => { current = false; };
  }, [commit, t, isIOS]);

  return (
    <>
      <SettingsGroup header={t('settings.general.groupStartup')}>
        <SettingsRow
          first
          id="auto-connect"
          label={t('settings.general.autoConnect')}
          descDetails={t('settings.general.autoConnectDesc')}
          control={
            <MobileSwitch
              checked={!!config.autoConnect}
              ariaLabel={t('settings.general.autoConnect')}
              onChange={(v) => commit('auto-connect', update({ autoConnect: v }))}
            />
          }
        />
        {!isIOS && <SettingsRow
          id="auto-check-update"
          label={t('settings.general.autoCheckUpdate')}
          descDetails={t('settings.general.autoCheckUpdateDesc')}
          control={
            <MobileSwitch
              checked={autoCheckUpdateChecked(config)}
              ariaLabel={t('settings.general.autoCheckUpdate')}
              onChange={(v) => commit('auto-check-update', update({ autoCheckUpdate: v }))}
            />
          }
        />}
        {/* 应用自己的开机自动连接（`autoStart` 的 Android 腿）。显示值 = 执行侧真值（见头注）；
            先写执行侧、再落配置镜像：执行侧失败时两者都不动。无论写成败，结束后**重读一次执行侧**
            作显示值 —— 镜像落盘失败时开机行为已经变了，显示必须跟执行侧走，不跟这次写的结局走。
            重读失败 ⇒ 回到「不知道」（禁用）；这次写自己的成败照常由 commit 落在这一行。 */}
        {!isIOS && (
          <>
            <SettingsRow
              id="auto-start"
              label={t('mobileSettings.general.autoStartTitle')}
              descDetails={t('mobileSettings.general.autoStartDesc')}
              control={
                <MobileSwitch
                  checked={autoStart === true}
                  pending={autoStart === undefined}
                  disabled={autoStart == null}
                  ariaLabel={t('mobileSettings.general.autoStartTitle')}
                  onChange={(v) =>
                    commit(
                      'auto-start',
                      autoStartApi.set(v).then(() => update({ autoStart: v })).finally(() =>
                        autoStartApi.getStatus().then(setAutoStart, () => setAutoStart(null)),
                      ),
                    )
                  }
                />
              }
            />
            <SettingsRow
              id="boot-auto-connect"
              label={t('mobileSettings.general.bootConnectTitle')}
              descDetails={
                <>
                  <p>{t('mobileSettings.general.bootConnectDesc')}</p>
                  <p>{t('mobileSettings.general.bootConnectPath')}</p>
                </>
              }
              control={hasVpnSettingsBridge() ? (
                <MobileButton onClick={() => {
                  commit('boot-auto-connect', openSystemVpnSettings(),
                    () => t('mobileSettings.general.bootConnectOpenFailed'),
                  );
                }}>
                  {t('ts.openUrl')}
                </MobileButton>
              ) : undefined}
            />
          </>
        )}
      </SettingsGroup>

      <SettingsGroup header={t('settings.general.groupPrivacy')}>
        <PrivacyLockRows autoPrivacyMode={autoPrivacyMode} update={update} commit={commit} />
        <SettingsRow
          id="disable-log-file"
          label={t('settings.advanced.disableLogFile')}
          descDetails={t('settings.advanced.disableLogFileDescFull')}
          control={
            <MobileSwitch
              checked={!!config.disableLogFile}
              ariaLabel={t('settings.advanced.disableLogFile')}
              onChange={(v) => commit('disable-log-file', update({ disableLogFile: v }))}
            />
          }
        />
      </SettingsGroup>
    </>
  );
}

/**
 * 隐私锁的开关、Polaris 密码、未生效提示与立即锁定（见文件头注「隐私锁整组」）。
 *
 * 解锁方式与「有没有 Polaris 密码」一次读齐（同一行回显）；认证失败落在开关那一行的红字上
 * （同本屏其余写腿的 `commit`）；用户取消不提示。
 */
function PrivacyLockRows({
  autoPrivacyMode,
  update,
  commit,
}: {
  autoPrivacyMode: boolean;
  update: MobileSettingsPageProps['update'];
  commit: MobileSettingsPageProps['commit'];
}): ReactElement {
  const { t } = useTranslation();
  /** 后端判定的解锁方式。`null` = 还没读到（或读失败，红字落在开关行）。 */
  const [auth, setAuth] = useState<PrivacyAuth | null>(null);
  const [hasPassword, setHasPassword] = useState<boolean | null>(null);
  const [readFailed, setReadFailed] = useState(false);
  const [readAttempt, setReadAttempt] = useState(0);
  /** 等 Polaris 密码确认的目标开关值（系统认证不可用时改开关要先校验，R4 / R5）。 */
  const [pendingToggle, setPendingToggle] = useState<boolean | null>(null);
  const [toggleDraft, setToggleDraft] = useState('');
  /** 没有 Polaris 密码时拨开开关：先展开密码设置，保存后再打开（R4，§1.3 K1）。 */
  const [enabling, setEnabling] = useState(false);
  const privacyToggleId = useId();
  const passwordActionId = useId();
  const [cancelledFrom, setCancelledFrom] = useState<{ id: string } | null>(null);
  useLayoutEffect(() => {
    if (!cancelledFrom || document.activeElement !== document.body) return;
    const trigger = document.getElementById(cancelledFrom.id);
    if (trigger && !trigger.matches(':disabled, [aria-disabled="true"]')) {
      trigger.focus({ preventScroll: true });
    }
  }, [cancelledFrom]);
  const rows = privacySettingsRows(autoPrivacyMode, hasPassword, enabling);
  /* 系统没有锁屏时 Android 可直达安全设置（设计 §4.2、§6.1）；iOS 跳不到锁屏设置，不显示。 */
  const lockSettings = typeof document !== 'undefined' && document.documentElement.dataset.mobileOs === 'android'
    && rows.password && auth !== null && auth.method !== 'system';

  useEffect(() => {
    let alive = true;
    setReadFailed(false);
    commit('auto-privacy-mode', Promise.all([privacyApi.authMethod(), privacyApi.hasPassword()]).then(
      ([nextAuth, nextHasPassword]) => {
        if (!alive) return;
        setAuth(nextAuth);
        setHasPassword(nextHasPassword);
      },
      (error: unknown) => {
        if (alive) setReadFailed(true);
        throw error;
      },
    ), () => t('mobileSettings.general.privacyPasswordReadFailed'), () => alive);
    return () => { alive = false; };
  }, [commit, t, autoPrivacyMode, readAttempt]);

  /** 认证结局 → 开关行回显：通过才把开关写成 `next`；方式变了就重读；取消不提示。 */
  const settle = (next: boolean) => (outcome: UnlockOutcome): void => {
    if (outcome === 'unlocked') {
      setPendingToggle(null);
      setToggleDraft('');
      commit('auto-privacy-mode', update({ autoPrivacyMode: next }));
      return;
    }
    if (outcome === 'method-changed') {
      setPendingToggle(null);
      setReadAttempt((attempt) => attempt + 1);
    }
    const key = unlockOutcomeMessageKey(outcome);
    if (key !== null) commit('auto-privacy-mode', Promise.reject(new Error(key)), () => t(key));
  };

  const toggle = (next: boolean): void => {
    if (auth === null || hasPassword === null) return;
    if (next && !hasPassword) {
      setEnabling(true);
    } else if (auth.method === 'system') {
      void submitSystemUnlock(t('privacy.authReasonToggle'), settle(next));
    } else if (hasPassword) {
      setToggleDraft('');
      setPendingToggle(next);
    } else {
      commit('auto-privacy-mode', update({ autoPrivacyMode: false }));
    }
  };

  const confirm = (): void => {
    if (pendingToggle === null) return;
    void submitPrivacyUnlock(toggleDraft, settle(pendingToggle));
  };

  return (
    <>
      <SettingsRow
        first
        stacked={pendingToggle !== null}
        id="auto-privacy-mode"
        label={t('settings.general.autoPrivacyMode')}
        descDetails={t('settings.general.autoPrivacyModeDesc')}
        hint={rows.needsCredential || lockSettings ? (
          <>
            {rows.needsCredential && t('settings.general.privacyNeedsCredential')}
            {/* 回到前台重读解锁方式：设好锁屏后按钮消失，开关改走系统认证。 */}
            {lockSettings && (
              <span style={{ display: 'block', marginTop: '6px' }}>
                <MobileButton
                  onClick={() => {
                    void openLockSettings(() => setReadAttempt((attempt) => attempt + 1), (failure) => {
                      commit(
                        'auto-privacy-mode',
                        failure === null ? Promise.resolve() : Promise.reject(failure),
                        () => t('rules.networkProfile.wifiSettingsOpenFailed'),
                      );
                    });
                  }}
                >
                  {t('settings.general.openLockSettings')}
                </MobileButton>
              </span>
            )}
          </>
        ) : undefined}
        control={pendingToggle === null ? (
          <MobileSwitch
            id={privacyToggleId}
            checked={autoPrivacyMode}
            pending={(auth === null || hasPassword === null) && !readFailed}
            disabled={auth === null || hasPassword === null}
            ariaLabel={t('settings.general.autoPrivacyMode')}
            onChange={toggle}
          />
        ) : (
          <div data-ios-edge-back-blocked={toggleDraft.length > 0 ? '' : undefined}
            style={{ display: 'flex', flexDirection: 'column', gap: '8px', width: '100%' }}>
            <MobileTextInput
              type="password"
              value={toggleDraft}
              ariaLabel={t('settings.general.privacyPasswordCurrent')}
              placeholder={t('settings.general.privacyPasswordCurrent')}
              onChange={setToggleDraft}
              onCommit={confirm}
            />
            <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
              <MobileButton tone="primary" onClick={confirm}>
                {t('common.confirm')}
              </MobileButton>
              <MobileButton onClick={() => { setPendingToggle(null); setToggleDraft(''); }}>
                {t('common.cancel')}
              </MobileButton>
            </div>
          </div>
        )}
      />
      {(rows.password || rows.clearPassword) && (
        <PrivacyPasswordRow
          key={rows.clearPassword ? 'clear' : 'edit'}
          actionId={passwordActionId}
          commit={commit}
          hasPassword={hasPassword}
          clearOnly={rows.clearPassword}
          readFailed={readFailed}
          startEditing={enabling}
          onRetry={() => setReadAttempt((attempt) => attempt + 1)}
          onCancel={() => {
            // The cancelled editor either replaced its action or came from the automatic-lock switch.
            setCancelledFrom({ id: enabling ? privacyToggleId : passwordActionId });
            setEnabling(false);
          }}
          onSaved={() => {
            setHasPassword(!rows.clearPassword);
            if (!enabling) return;
            setEnabling(false);
            /* 刚设好密码：系统认证可用时另做一次系统认证再打开（§1.3 K1），否则直接打开。 */
            if (auth?.method === 'system') {
              void submitSystemUnlock(t('privacy.authReasonToggle'), settle(true));
            } else {
              commit('auto-privacy-mode', update({ autoPrivacyMode: true }));
            }
          }}
        />
      )}
      {rows.lockNow && (
        <SettingsRow
          id="privacy-lock-now"
          label={<span aria-hidden="true">{t('settings.general.lockNow')}</span>}
          control={
            <MobileButton
              onClick={() => {
                void lockPrivacyNow((failure) => {
                  commit(
                    'privacy-lock-now',
                    failure === null ? Promise.resolve() : Promise.reject(failure),
                    () => t('mobileSettings.general.privacyLockFailed'),
                  );
                });
              }}
            >
              {t('settings.general.lockNow')}
            </MobileButton>
          }
        />
      )}
    </>
  );
}

/**
 * Polaris 密码行：收起态显状态文案 + 「设置/修改密码」按钮，展开态显密码框 + 保存/取消。
 *
 * 开启隐私锁就必须有 Polaris 密码作兜底（设计 §1.3 K1）：锁开着时本行只提供设置与修改；锁关着且有密码时
 * （`clearOnly`）只提供清除：填当前密码后再按一次「清除密码」，传空串。新密码输入两次，不能为空。
 * 已有密码时先填当前密码（P-X），后端不对时返回 `PRIVACY_WRONG_PASSWORD`，落成本行红字「密码错误」。
 *
 * 写腿走本屏那条 `commit`（不是自己 catch 落 console）：后端在锁屏中会以 `PRIVACY_LOCKED` 拒绝，
 * 那句拒绝必须落到这一行下面的红字上 —— 一个「点了保存、什么都没发生」的密码框，用户会以为设好了。
 * 抽成独立组件是因为它自带几个草稿 state，塞进 `GeneralPage` 会让它们在密码行不显示时
 * 仍然活着（关掉隐私锁再打开，上一次没保存的草稿还在框里）。
 */
function PrivacyPasswordRow({
  actionId,
  commit,
  hasPassword,
  clearOnly,
  readFailed,
  startEditing,
  onRetry,
  onCancel,
  onSaved,
}: {
  actionId: string;
  commit: MobileSettingsPageProps['commit'];
  hasPassword: boolean | null;
  clearOnly: boolean;
  readFailed: boolean;
  startEditing: boolean;
  onRetry: () => void;
  onCancel: () => void;
  onSaved: () => void;
}): ReactElement {
  const { t } = useTranslation();
  const [editing, setEditing] = useState(startEditing);
  const [current, setCurrent] = useState('');
  const [draft, setDraft] = useState('');
  const [repeat, setRepeat] = useState('');

  function close(): void {
    setEditing(false);
    setCurrent('');
    setDraft('');
    setRepeat('');
  }

  function save(): void {
    const local = clearOnly ? (current.length === 0 ? 'privacy.enterPassword' : null)
      : draft.length === 0 ? 'privacy.enterPassword'
      : draft !== repeat ? 'settings.general.privacyPasswordMismatch'
      : null;
    if (local !== null) {
      commit('privacy-password', Promise.reject(new Error(local)), () => t(local));
      return;
    }
    /* `setPassword` 返 `{success}`，而 `commit` 吃的是 `Promise<void>` —— 这一跳把「后端说没成」
       也折成 reject，否则 `success:false` 会被当成保存成功（红字不出，草稿被清掉）。 */
    commit(
      'privacy-password',
      privacyApi.setPassword(clearOnly ? '' : draft, hasPassword ? current : undefined).then((r) => {
        if (!r.success) throw new Error(t('common.saveFailed'));
        close();
        onSaved();
      }),
      (err) => errorCode(err) === 'PRIVACY_WRONG_PASSWORD'
        ? t('privacy.wrongPassword')
        : writeFailureText(t, err),
    );
  }

  const field = (value: string, onChange: (next: string) => void, labelKey: string): ReactElement => (
    <MobileTextInput
      type="password"
      value={value}
      ariaLabel={t(labelKey)}
      placeholder={t(labelKey)}
      onChange={onChange}
      onCommit={() => undefined}
    />
  );

  return (
    <SettingsRow
      stacked={editing}
      id="privacy-password"
      label={t('settings.general.privacyPassword')}
      desc={
        hasPassword === null
          ? t('mobileSettings.general.privacyPasswordUnknown')
          : clearOnly
          ? t('settings.general.privacyPasswordClearHint')
          : hasPassword
          ? t('settings.general.privacyPasswordSet')
          : t('settings.general.privacyPasswordUnset')
      }
      control={
        hasPassword === null ? (
          <MobileButton disabled={!readFailed} onClick={onRetry}>
            {t(readFailed ? 'common.retry' : 'common.loading')}
          </MobileButton>
        ) : editing ? (
          <div data-ios-edge-back-blocked={current.length + draft.length + repeat.length > 0 ? '' : undefined}
            style={{ display: 'flex', flexDirection: 'column', gap: '8px', width: '100%' }}>
            {hasPassword && field(current, setCurrent, 'settings.general.privacyPasswordCurrent')}
            {!clearOnly && field(draft, setDraft, 'settings.general.privacyPasswordNew')}
            {!clearOnly && field(repeat, setRepeat, 'settings.general.privacyPasswordRepeat')}
            <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
              <MobileButton tone="primary" onClick={save}>
                {t(clearOnly ? 'settings.general.privacyPasswordClear' : 'common.save')}
              </MobileButton>
              <MobileButton
                onClick={() => {
                  close();
                  onCancel();
                }}
              >
                {t('common.cancel')}
              </MobileButton>
            </div>
          </div>
        ) : (
          <MobileButton id={actionId} onClick={() => setEditing(true)}>
            {clearOnly
              ? t('settings.general.privacyPasswordClear')
              : hasPassword
              ? t('settings.general.privacyPasswordChange')
              : t('settings.general.privacyPasswordSetBtn')}
          </MobileButton>
        )
      }
    />
  );
}
