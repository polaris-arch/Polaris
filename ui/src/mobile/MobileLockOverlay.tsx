/**
 * 移动端**锁屏遮罩**（W-16）。桌面对照：`components/layout/LockOverlay.tsx`。
 *
 * # 为什么不 import 桌面那一个
 *
 * 它的外观全部落在 `#lock-overlay` / `.lock-box` / `.input` / `.btn flow` 这些选择器上，而那些规则
 * 住在 `prototype.css` / `components.css` —— 即契约 A1 禁止进入移动入口的桌面层叠链
 * （`mobile-entry.test.ts` 会当场红）。逻辑不在这里：解锁方式、认证与结局判定都在 `privacy-lock.ts`。
 * 样式内联，理由与 `settings/SettingsChrome.tsx` 头注同一条（本屏不新增 `.css`，A1 白名单不动）。
 *
 * # 🔴 三条不变量，每条都对应一个真实的失效形态
 *
 * 1. **不登记进 `back-stack`。** 那张表是「系统返回键要按 LIFO 关掉的可关闭层」；把遮罩登记进去
 *    ⇒ 按一下返回就把它 `dismiss` 掉 = **返回键成了解锁键**，密码形同虚设。故本组件不调
 *    `useDismissableLayer`，而 `MobileApp.handleBackPress` 在锁定态**第一件事**就是早退到
 *    「交还系统」那一档（连 `dismissTop()` 都不调，免得顺手弹掉底下某个真弹层）。
 * 2. **盖住全部内容。** `position:fixed` + 四边 `inset:0` + 不透明实底 + `zIndex` 高于停靠区。
 *    渲染在 `MobileShell` **之外**（`MobileApp` 的兄弟节点）：外壳内部任何一层的 `z-index`
 *    都在它自己的层叠上下文里，压不过一个 fixed 的兄弟。
 * 3. **`locked` 为假时返 `null`。** 不是 `display:none` —— DOM 里留着一个能拿到焦点的密码框
 *    是另一回事。遮罩后面的内容由 `MobileApp` 加 `inert`，读屏和键盘都进不去（设计 §8 第 12 条）。
 *    等待后端确认隐私态时保留实色底，只在确认锁定后显示解锁界面和读取认证方式。
 *
 * # 三种形态（设计 §6.2，按后端判定的 `method`）
 *
 *  · `system` —— 一个主按钮，文字写明认证方式（面容 ID / 触控 ID，拿不准写「解锁」）。
 *    每次进入前台最多自动弹一次系统认证；取消后不再自动弹，按钮仍可手动点。
 *  · `password` —— Polaris 密码框 + 解锁按钮。
 *  · `none` —— 锁定期间凭据被移除（R3）。只显示说明，Android 另给「设置系统锁屏」按钮（iOS 跳不到锁屏设置）；
 *    后端读方式时会按 P-R1 自行解锁并关开关，这一形态只在那次写配置失败时停留。
 *
 * # 🔴 锁定态是 **prop**，不是本组件自己读 store
 *
 * 两个理由，第二个是承重的：
 *  · `MobileApp` 本来就要读它（返回键那一档），两处各读一次等于同一个字段有两个读点；
 *  · **判据驱动得动它**。本仓 vitest 跑 node、判据面是 `renderToStaticMarkup`，而 zustand v5 的
 *    `useStore` 把 `getInitialState` 当 server snapshot（`MobileShell.tsx` 头注记过同一个坑）——
 *    自己读 store 的话，判据无论怎么写 store，渲染出来的永远是**建 store 那一刻**的值，
 *    于是「遮罩到底出不出」这件事**没有任何门守得住**。收成 prop 之后，「遮罩在锁定态下画不画、
 *    画出来盖不盖得住、登不登记进 back-stack」三条全部变成可驱动的行为断言；
 *    而「`MobileApp` 真的把那个值喂了进来」由一条 AST 断言单独钉（判的是那个 JSX 属性的**表达式**，
 *    不是「属性名出现过」—— 恒传 `false` 的容器正是那条断言要抓的形态）。
 *
 * 「解锁成功 ⇒ 遮罩消失」这一跳**刻意不在本组件里写**：它由 store 的 `privacyMode` 变假驱动，
 * 而那个值的唯一来源是后端事件（见 `privacy-lock.ts` 头注「退出隐私态只有两个出口」）。
 * 在这里手动 `setLocked(false)` 会得到一个「界面解锁了、后端还锁着」的分叉态。
 */

import { useCallback, useEffect, useRef, useState, type ReactElement, type RefObject } from 'react';
import { useTranslation } from 'react-i18next';

import {
  confirmPrivacyLocked,
  openLockSettings,
  readPrivacyAuth,
  submitPrivacyUnlock,
  submitSystemUnlock,
  systemUnlockLabelKey,
  unlockOutcomeMessageKey,
  type PrivacyAuth,
  type UnlockOutcome,
} from './privacy-lock';

/**
 * 遮罩的层号。比停靠区里任何一件 chrome 都高一档；数值本身不重要，重要的是**它是 fixed 兄弟节点**
 * （见头注不变量 2）—— 那才是「压得住」的结构性理由，`zIndex` 只是同层内的保险。
 */
const OVERLAY_Z = 90;

const BUTTON_STYLE = {
  flex: '0 0 auto',
  minHeight: 'var(--tap-min)',
  padding: '0 14px',
  border: '1px solid hsl(var(--mobile-action-fill))',
  borderRadius: 'var(--r-sm)',
  background: 'hsl(var(--mobile-action-fill))',
  color: 'hsl(var(--on-flow))',
  fontFamily: 'inherit',
  fontSize: '0.875rem',
  fontWeight: 500,
  touchAction: 'manipulation',
} as const;

export interface LockFormProps {
  /** 后端判定的解锁方式；`null` = 还没读到（或读失败，见 `authError`）。 */
  auth: PrivacyAuth | null;
  /** 读解锁方式失败时提示行的 i18n 键；非 `null` 时显示重试。 */
  authError: string | null;
  password: string;
  busy: boolean;
  outcome: UnlockOutcome | null;
  primaryRef: RefObject<HTMLButtonElement | HTMLInputElement | null>;
  onPassword: (value: string) => void;
  onSubmitPassword: () => void;
  onSystemUnlock: () => void;
  onRetryAuth: () => void;
  /** `none` 形态下「设置系统锁屏」的入口；`null` = 本平台没有（只有 Android 有）。 */
  onOpenLockSettings: (() => void) | null;
  /** 上一次打开系统设置没成功。 */
  settingsFailed: boolean;
}

/** 遮罩里的内容（纯渲染，三种形态由 `auth.method` 决定）。拆出来是为了判据能逐形态渲染它。 */
export function LockForm({
  auth,
  authError,
  password,
  busy,
  outcome,
  primaryRef,
  onPassword,
  onSubmitPassword,
  onSystemUnlock,
  onRetryAuth,
  onOpenLockSettings,
  settingsFailed,
}: LockFormProps): ReactElement {
  const { t } = useTranslation();
  const method = auth?.method ?? null;
  const subtitleKey =
    method === 'password' ? 'privacy.subtitle'
    : method === 'none' ? 'privacy.credentialRemoved'
    : 'privacy.subtitleSystem';
  const messageKey = authError !== null ? authError
    : settingsFailed ? 'rules.networkProfile.wifiSettingsOpenFailed'
    : outcome === null ? null
    : unlockOutcomeMessageKey(outcome);
  const busyStyle = { opacity: busy ? 0.5 : 1, cursor: busy ? 'default' : 'pointer' } as const;

  return (
    <div className="m-lock-viewport">
      <div className="m-lock-content">
        <h2
          style={{
            margin: 0,
            fontFamily: 'var(--disp)',
            fontSize: '1.3125rem',
            fontWeight: 600,
            color: 'hsl(var(--fg))',
          }}
        >
          {t('privacy.title')}
        </h2>
        <p style={{ margin: 0, fontSize: '0.875rem', lineHeight: 1.5, color: 'hsl(var(--fg-dim))' }}>
          {t(subtitleKey)}
        </p>
        {method === 'system' && auth !== null && (
          <button
            ref={primaryRef as RefObject<HTMLButtonElement | null>}
            type="button"
            data-lock-submit="privacy"
            data-lock-method="system"
            disabled={busy}
            onClick={onSystemUnlock}
            style={{ ...BUTTON_STYLE, ...busyStyle }}
          >
            {t(systemUnlockLabelKey(auth.biometry))}
          </button>
        )}
        {method === 'password' && (
          <div style={{ display: 'flex', gap: '8px', width: '100%', maxWidth: '320px' }}>
            <input
              ref={primaryRef as RefObject<HTMLInputElement | null>}
              type="password"
              data-lock-input="privacy"
              aria-label={t('settings.general.privacyPassword')}
              autoComplete="off"
              value={password}
              disabled={busy}
              onChange={(e) => onPassword(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') onSubmitPassword();
              }}
              style={{
                flex: '1 1 auto',
                minWidth: 0,
                minHeight: 'var(--tap-min)',
                boxSizing: 'border-box',
                padding: '8px 10px',
                border: '1px solid hsl(var(--control-edge))',
                borderRadius: 'var(--r-sm)',
                background: 'hsl(var(--surface-2))',
                color: 'hsl(var(--fg))',
                fontFamily: 'inherit',
                fontSize: '0.875rem',
              }}
            />
            <button
              type="button"
              data-lock-submit="privacy"
              data-lock-method="password"
              disabled={busy}
              onClick={onSubmitPassword}
              style={{ ...BUTTON_STYLE, ...busyStyle }}
            >
              {t('privacy.unlock')}
            </button>
          </div>
        )}
        {method === 'none' && onOpenLockSettings !== null && (
          <button
            ref={primaryRef as RefObject<HTMLButtonElement | null>}
            type="button"
            data-lock-settings="privacy"
            onClick={onOpenLockSettings}
            style={BUTTON_STYLE}
          >
            {t('settings.general.openLockSettings')}
          </button>
        )}
        {authError !== null && (
          <button
            ref={primaryRef as RefObject<HTMLButtonElement | null>}
            type="button"
            data-lock-retry="privacy"
            onClick={onRetryAuth}
            style={BUTTON_STYLE}
          >
            {t('common.retry')}
          </button>
        )}
        {/* 提示行**恒在**（占位高度固定）：出现/消失会让上面那一排控件跳一下，而这一跳恰好发生在
            用户刚提交完、视线正盯着输入框的时候。 */}
        <span
          role="alert"
          data-lock-message="privacy"
          style={{ minHeight: '18px', fontSize: '0.75rem', color: 'hsl(var(--err))' }}
        >
          {messageKey === null ? '' : t(messageKey)}
        </span>
      </div>
    </div>
  );
}

export function MobileLockOverlay({ locked: shielded, pending = false }: { locked: boolean; pending?: boolean }): ReactElement | null {
  const { t } = useTranslation();
  const locked = shielded && !pending;
  const [auth, setAuth] = useState<PrivacyAuth | null>(null);
  const [authError, setAuthError] = useState<string | null>(null);
  const [authAttempt, setAuthAttempt] = useState(0);
  const [password, setPassword] = useState('');
  const [outcome, setOutcome] = useState<UnlockOutcome | null>(null);
  const [busy, setBusy] = useState(false);
  const [settingsFailed, setSettingsFailed] = useState(false);
  const busyRef = useRef(false);
  /** 本次进入前台是否已自动弹过系统认证（设计 §6.2：每次进入前台最多一次）。 */
  const promptedRef = useRef(false);
  const primaryRef = useRef<HTMLButtonElement | HTMLInputElement | null>(null);

  /* 进入或退出锁定态：复位输入、提示与「已自动弹过」。退出时同样复位 —— 否则下一次锁上时，
     上一次那行「密码错」还挂着。 */
  useEffect(() => {
    setPassword('');
    setOutcome(null);
    setSettingsFailed(false);
    promptedRef.current = false;
  }, [locked]);

  /* 锁定期间读解锁方式；认证返回「方式变了」时重读（`authAttempt`）。 */
  useEffect(() => {
    if (!locked) return undefined;
    let alive = true;
    setAuth(null);
    setAuthError(null);
    void readPrivacyAuth().then((next) => {
      if (!alive) return;
      setAuth(next.auth);
      setAuthError(next.errorKey);
    });
    return () => {
      alive = false;
    };
  }, [locked, authAttempt]);

  const settle = useCallback((next: UnlockOutcome): void => {
    busyRef.current = false;
    setBusy(false);
    if (next === 'method-changed') {
      setOutcome(null);
      setAuthAttempt((attempt) => attempt + 1);
      return;
    }
    setOutcome(next);
    /* 密码错就清空输入框（同桌面）：留着错的那串，下一次多半是在它后面继续打。 */
    if (next === 'rejected') setPassword('');
  }, []);

  /** 同一时刻只允许一次认证在途（`busy` 是状态，闭包里读不到最新值，故另用 ref）。 */
  const begin = useCallback((): boolean => {
    if (busyRef.current) return false;
    busyRef.current = true;
    setBusy(true);
    setOutcome(null);
    return true;
  }, []);

  const systemUnlock = useCallback((): void => {
    if (begin()) void submitSystemUnlock(t('privacy.authReasonUnlock'), settle);
  }, [begin, settle, t]);

  /* 形态确定后把焦点移到主控件（设计 §8 第 12 条），读屏随之播报新内容。 */
  useEffect(() => {
    if (locked && (auth !== null || authError !== null)) primaryRef.current?.focus();
  }, [locked, auth, authError]);

  /* `system` 形态：每次进入前台最多自动弹一次，弹之前再向后端确认锁定仍然有效。
     认证进行中（系统弹窗可能让页面短暂进后台）不复位，免得取消之后立刻又弹一次，
     形成循环（设计 §10 V-M15）。 */
  useEffect(() => {
    if (!locked || auth?.method !== 'system') return undefined;
    let cancelled = false;
    const autoPrompt = (): void => {
      if (promptedRef.current || document.visibilityState !== 'visible') return;
      promptedRef.current = true;
      void confirmPrivacyLocked().then((confirmed) => {
        if (confirmed && !cancelled) systemUnlock();
      });
    };
    const onVisibility = (): void => {
      if (document.visibilityState === 'hidden') {
        if (!busyRef.current) promptedRef.current = false;
        return;
      }
      autoPrompt();
    };
    autoPrompt();
    document.addEventListener('visibilitychange', onVisibility);
    return () => {
      cancelled = true;
      document.removeEventListener('visibilitychange', onVisibility);
    };
  }, [locked, auth, systemUnlock]);

  if (!shielded) return null;

  const submitPassword = (): void => {
    if (begin()) void submitPrivacyUnlock(password, settle);
  };

  // Sheet keyboard and focus handlers must yield to the shield even before privacy is resolved.
  return (
    <div
      role={locked ? 'dialog' : 'status'}
      aria-modal={locked || undefined}
      aria-label={t(locked ? 'privacy.title' : 'common.loading')}
      data-overlay="privacy-lock"
      style={{
        position: 'fixed',
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
        zIndex: OVERLAY_Z,
        /* 不透明实底。半透明 + blur 在这里是**安全**问题不是观感问题：底下那一屏正是要挡住的东西。 */
        background: 'hsl(var(--bg))',
      }}
    >
      {/* Draw the form only once the unlock method is known; a half-built form jumps when its controls arrive. */}
      {locked && (auth !== null || authError !== null) && <LockForm
        auth={auth}
        authError={authError}
        password={password}
        busy={busy}
        outcome={outcome}
        primaryRef={primaryRef}
        onPassword={setPassword}
        onSubmitPassword={submitPassword}
        onSystemUnlock={systemUnlock}
        onRetryAuth={() => setAuthAttempt((attempt) => attempt + 1)}
        onOpenLockSettings={typeof document !== 'undefined' && document.documentElement.dataset.mobileOs === 'android' ? () => {
          /* 回到前台重读解锁方式：设好锁屏后遮罩换成系统认证（设计 §4.2）。 */
          void openLockSettings(() => setAuthAttempt((attempt) => attempt + 1),
            (failure) => setSettingsFailed(failure !== null));
        } : null}
        settingsFailed={settingsFailed}
      />}
    </div>
  );
}
