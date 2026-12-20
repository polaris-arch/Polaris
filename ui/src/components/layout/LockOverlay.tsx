/**
 * 隐私锁全屏遮罩 —— 1:1 移植原型 `#lock-overlay`（L2473-2485）；2026-12 按隐私锁升级设计 C5 改为三种形态。
 *
 * `privacyMode === true` 时以原生 top-layer `<dialog>` 铺满窗口，不透明实底（§6.3：半透明加模糊仍能看出
 * 底下的布局和颜色）。挂 AppShell（主窗唯一 chrome 容器），遮罩后面的内容另加 `inert`（§8 第 12 条）。
 *
 * # 三种形态（§6.2，按后端判定的 `method`）
 *  · `system` —— 一个主按钮，文字写明认证方式（触控 ID / Windows Hello，拿不准写「解锁」）。遮罩出现且
 *    窗口有焦点时自动弹一次系统认证；取消后不再自动弹，按钮仍可手动点。
 *  · `password` —— Polaris 密码框 + 解锁按钮。系统认证暂不可用（如 Linux 认证代理一度缺失）时后端判成
 *    这一形态，系统认证状态只在再次发起认证时重探，所以另给一个次要入口「改用系统验证」（M1）。
 *  · `none` —— 锁定期间凭据被移除（R3）。只显示说明。
 *
 * # 解锁链（后端 ground-truth）
 * 退出隐私态只有两个出口，都在后端：`privacy_authenticate` 系统认证成功、`privacy_unlock` 校验密码通过。
 * 后端在临界区内解锁并 emit exitPrivacyMode → App 全局订阅 `setPrivacyMode(false)` → 本遮罩卸载。
 * 本组件不调 `setPrivacyMode(false)`，也不手改 store。认证与结局判定与移动端共用 `mobile/privacy-lock.ts`。
 *
 * # 冷启动
 * 首帧同样盖住内容。短暂等待只显示实色底，慢查询显示加载提示，确认锁定后才显示标志和认证控件。
 * 自动弹系统认证前再向后端确认锁定状态。
 */

import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';
import { useAppStore } from '@/store/app-store';
import { api } from '@/ipc';
import { useDialogTopLayerStore } from '@/components/dialogs/dialog-top-layer';
import {
  errorCode,
  submitPrivacyUnlock,
  submitSystemUnlock,
  systemUnlockLabelKey,
  unlockOutcomeMessageKey,
  type PrivacyAuth,
  type UnlockOutcome,
} from '@/mobile/privacy-lock';

export default function LockOverlay() {
  const { t } = useTranslation();
  const privacyMode = useAppStore((s) => s.privacyMode);
  const locked = useAppStore((s) => s.privacyMode && s.privacyModeResolved);
  const [auth, setAuth] = useState<PrivacyAuth | null>(null);
  /** 读解锁方式失败时的提示键；非 `null` 时显示重试。 */
  const [authError, setAuthError] = useState<string | null>(null);
  const [authAttempt, setAuthAttempt] = useState(0);
  const [pw, setPw] = useState('');
  const [message, setMessage] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const busyRef = useRef(false);
  /** 本次锁定是否已自动弹过系统认证（§6.2：至多一次）。 */
  const promptedRef = useRef(false);
  const primaryRef = useRef<HTMLButtonElement | HTMLInputElement | null>(null);
  const dialogRef = useRef<HTMLDialogElement>(null);

  useLayoutEffect(() => {
    const dialog = dialogRef.current;
    if (!privacyMode || !dialog) return;
    if (!dialog.open) dialog.showModal();
    useDialogTopLayerStore.getState().register(dialog);
    return () => {
      useDialogTopLayerStore.getState().unregister(dialog);
      if (dialog.open) dialog.close();
    };
  }, [privacyMode]);

  // 进入或退出锁定态：复位输入、提示与「已自动弹过」。
  useEffect(() => {
    setPw('');
    setMessage(null);
    promptedRef.current = false;
  }, [locked]);

  // 锁定期间读解锁方式；认证返回「方式变了」或点重试时重读（authAttempt）。
  useEffect(() => {
    setAuth(null);
    setAuthError(null);
    if (!locked) return;
    let cancelled = false;
    void api.privacy.authMethod().then(
      (value) => { if (!cancelled) setAuth(value); },
      (err: unknown) => {
        if (cancelled) return;
        // K2：没有 Polaris 密码、系统认证又因环境暂不可用（认证代理缺失）时保持锁定，提示怎么恢复。
        const code = errorCode(err);
        console.error('[privacy] failed to read unlock method:', code);
        setAuthError(code === 'PRIVACY_SYSTEM_AUTH_ENVIRONMENT' ? 'privacy.systemAuthEnvironment' : 'privacy.unlockFailed');
      },
    );
    return () => { cancelled = true; };
  }, [locked, authAttempt]);

  /** 同一时刻只允许一次认证在途（`busy` 是状态，闭包里读不到最新值，故另用 ref）。 */
  const begin = useCallback((): boolean => {
    if (busyRef.current) return false;
    busyRef.current = true;
    setBusy(true);
    setMessage(null);
    return true;
  }, []);

  /** `fallback`：从密码形态点「改用系统验证」发起；那时「方式变了」说明系统认证仍不可用，要说出来。 */
  const settle = useCallback((outcome: UnlockOutcome, fallback = false): void => {
    busyRef.current = false;
    setBusy(false);
    if (outcome === 'method-changed') {
      setMessage(fallback ? 'privacy.systemAuthUnavailable' : null);
      setAuthAttempt((attempt) => attempt + 1);
      return;
    }
    setMessage(unlockOutcomeMessageKey(outcome));
    if (outcome === 'rejected') setPw('');
  }, []);

  const systemUnlock = useCallback((fallback = false): void => {
    if (begin()) void submitSystemUnlock(t('privacy.authReasonUnlock'), (outcome) => settle(outcome, fallback));
  }, [begin, settle, t]);

  const submitPassword = (): void => {
    if (begin()) void submitPrivacyUnlock(pw, (outcome) => settle(outcome));
  };

  // 形态确定或一次认证结束后把焦点移到主控件（§8 第 11、12 条）：密码形态进密码框，系统形态落在主按钮上，
  // Return 触发；读屏随之播报。认证在途时控件是禁用的，等 busy 落下再聚焦。
  useLayoutEffect(() => {
    if (locked && !busy && (auth !== null || authError !== null)) primaryRef.current?.focus();
  }, [locked, busy, auth, authError]);

  // system 形态：遮罩出现且窗口有焦点时自动弹一次；没有焦点就等第一次获得焦点。
  useEffect(() => {
    if (!locked || auth?.method !== 'system') return undefined;
    let cancelled = false;
    const autoPrompt = (): void => {
      if (promptedRef.current || !document.hasFocus()) return;
      promptedRef.current = true;
      void api.config.getPrivacyMode().then(
        (locked) => { if (locked && !cancelled) systemUnlock(); },
        (err: unknown) => console.error('[privacy] failed to read state before automatic authentication:', errorCode(err)),
      );
    };
    autoPrompt();
    window.addEventListener('focus', autoPrompt);
    return () => {
      cancelled = true;
      window.removeEventListener('focus', autoPrompt);
    };
  }, [locked, auth, systemUnlock]);

  if (!privacyMode) return null;

  const method = auth?.method ?? null;
  const subtitleKey = method === 'password' ? 'privacy.subtitle'
    : method === 'none' ? 'privacy.credentialRemoved'
    : 'privacy.subtitleSystem';
  const shownMessage = authError ?? message;

  return (
    <dialog ref={dialogRef} className="overlay" id="lock-overlay" aria-label={t(locked ? 'privacy.title' : 'common.loading')}
      onCancel={(event) => event.preventDefault()}
      style={{ position: 'fixed', inset: 0, margin: 0, width: '100vw', height: '100vh', maxWidth: 'none', maxHeight: 'none', border: 0, background: 'hsl(var(--bg))' }}>

      <div className="lock-box">
        {locked ? (
          <>
            <div className="lock-mk">
              <svg viewBox="-46 -46 92 92">
                <use href="#polarisStar" />
              </svg>
            </div>
            <h3>{t('privacy.title')}</h3>
            <p>{t(subtitleKey)}</p>
            {method === 'system' && auth !== null && (
              <button ref={primaryRef as RefObject<HTMLButtonElement | null>} id="lock-submit"
                className="btn flow" disabled={busy} onClick={() => systemUnlock()}>
                {busy ? (
                  <span className="spinner spin-inline" role="status" aria-label={t('common.loading')} />
                ) : (
                  <span>{t(systemUnlockLabelKey(auth.biometry))}</span>
                )}
              </button>
            )}
            {method === 'password' && (
              <div className="lock-field">
                <input
                  ref={primaryRef as RefObject<HTMLInputElement | null>}
                  className="input"
                  id="lock-pw"
                  type="password"
                  placeholder="••••••••"
                  aria-label={t('settings.general.privacyPassword')}
                  autoComplete="off"
                  value={pw}
                  disabled={busy}
                  onChange={(e) => setPw(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key !== 'Enter') return;
                    // Unlock can restore a dialog before WebKit finishes activating the Enter key.
                    e.preventDefault();
                    submitPassword();
                  }}
                />
                <button id="lock-submit" className="btn flow" disabled={busy} onClick={submitPassword}>
                  {busy ? (
                    <span className="spinner spin-inline" role="status" aria-label={t('common.loading')} />
                  ) : (
                    <span>{t('privacy.unlock')}</span>
                  )}
                </button>
              </div>
            )}
            <div
              id="lock-err"
              role="alert"
              style={{ fontSize: '11.5px', color: 'hsl(var(--err))', marginTop: 10, minHeight: 14 }}
            >
              {shownMessage === null ? '' : t(shownMessage)}
            </div>
            {method === 'password' && (
              <button className="btn ghost" disabled={busy} onClick={() => systemUnlock(true)}>
                {t('privacy.useSystemAuth')}
              </button>
            )}
            {authError !== null && (
              <button ref={primaryRef as RefObject<HTMLButtonElement | null>} className="btn ghost"
                onClick={() => setAuthAttempt((attempt) => attempt + 1)}>
                {t('common.retry')}
              </button>
            )}
          </>
        ) : (
          <div className="lock-pending" role="status">{t('common.loading')}</div>
        )}
      </div>
    </dialog>
  );
}
