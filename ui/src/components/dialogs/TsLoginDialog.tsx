/** Empty-credential login saves first; explicit credential actions and iOS replacement use one backend transaction.
 * Request-scoped progress confirms authorization, and retries retain the same saved node identity. */

import { useEffect, useRef, useState } from 'react';
import type { ServerConfig } from '@/contracts/types';
import { useTailscaleLoginProgressStore } from '@/store/use-tailscale-login-progress-store';
import { copyLoginUrl, loginAttemptActive, loginConnectionProgressKey, loginFailureReasonKey, openLoginUrl, progressForLoginRequest } from '@/domain/tailscale-login-progress';
import { useTranslation } from 'react-i18next';
import { useAppStore, useEffectiveConfig, useEffectiveServers } from '@/store/app-store';
import { api } from '@/ipc';
import { toast } from '@/lib/error-handler';
import { Modal } from './Modal';
import { useDialogStore, type NodeAdded } from './dialog-store';
import { cancelTsLoginWithPreparedFallback, executeTsLogin, nextTsNodeName, persistTsLoginServer, planTsLoginSubmit, readTsLoginHints, tsAccountActionsUseNormalMain, tsLoginUsesBackendCredentials, tsLoginUsesBackendReplacement } from './ts-login-server';
import { captureMainCoreOwner, stopOwnedCore } from './ts-logout-flow';
import { groupServersBySubscription } from '@/domain/server-grouping';
import { TsLoginModeSwitch } from './TsLoginModeSwitch';
import { controlUrlReject } from '@/domain/control-url';
import { INVALID_NODE_REASON_KEY } from '@/domain/invalid-node-reason';
import { InfoIcon } from '@/components/InfoIcon';
import { canReuseTsAuthKey, hasTsRetainedAuthKey } from '@/domain/tailscale-conn-state';
import { validatedTailscaleAuthUrl } from '@/domain/tailscale-auth-url';

function TsIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
      <path d="M9 15l6-6M8 8a3 3 0 10-3 3M16 16a3 3 0 103 3" />
    </svg>
  );
}

export function TsLoginDialog({ instanceId, serverId, replaceIdentity = false, onAdded }: { instanceId: string; serverId?: string; replaceIdentity?: boolean; onAdded?: NodeAdded }) {
  const { t } = useTranslation();
  const backendReplacement = tsLoginUsesBackendReplacement(replaceIdentity);
  const isIOS = tsAccountActionsUseNormalMain();
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((s) => s.closeInstance);
  const alive = () => useDialogStore.getState().stack.some((dialog) => dialog.instanceId === instanceId);
  const close = () => closeInstance(instanceId);
  const servers = useAppStore((s) => s.servers);
  const visibleServers = useEffectiveServers();
  const subscriptions = useEffectiveConfig((config) => config?.subscriptions);
  const loadConfig = useAppStore((s) => s.loadConfig);
  const setTailscaleAuthUrl = useAppStore((s) => s.setTailscaleAuthUrl);
  const setTailscaleLoginInitiated = useAppStore((s) => s.setTailscaleLoginInitiated);

  // serverId 是本弹窗身兼「新建」与「编辑既有节点」的判据：带 id = 给该节点换 key / 换控制面，
  // 不带 = 新建（Tailscale 不再是单例，没有 id 时不猜、直接走新建路径——不回落 `.find(协议)`，
  // 否则多节点时会把登录写进任意一个既有节点，重犯 node-edit-routing 那条缺陷）。
  const savedServer = useRef<ServerConfig | undefined>(undefined);
  const activeRequest = useRef<{ serverId: string; attemptId: string; revision: number } | null>(null);
  const lastPreparedAdd = useRef<typeof activeRequest.current>(null);
  const editRevision = useRef(0);
  const discardOnClose = useRef(false);
  const [saved, setSaved] = useState(Boolean(serverId));
  const existingTs = servers.find((s) => s.id === (serverId ?? savedServer.current?.id)) ?? savedServer.current;
  const meshNames = groupServersBySubscription(visibleServers, subscriptions)
    .find((group) => group.id === 'mesh')?.servers.map((server) => server.name) ?? [];
  const [formId] = useState(() => serverId ? undefined : crypto.randomUUID());
  const [name, setName] = useState(() => existingTs?.name ?? nextTsNodeName(meshNames));
  const [nameEdited, setNameEdited] = useState(false);
  const [errName, setErrName] = useState(false);
  const [dirty, setDirty] = useState(false);

  // 回显既有控制面地址（再次进入本弹窗时不该看起来像「没配过」）。
  useEffect(() => {
    if (dirty) return;
    setControlUrl(existingTs?.tailscaleSettings?.controlUrl ?? '');
  }, [dirty, existingTs?.id, existingTs?.tailscaleSettings?.controlUrl]);

  // 此查询只用于展示提示；AuthKey 提交会重新查询，失败时停止，不使用这里的缓存决定登出。
  useEffect(() => {
    const id = existingTs?.id;
    if (!id) {
      setHasState(false);
      return;
    }
    let cancelled = false;
    readTsLoginHints([id], useAppStore.getState().proxyStatus)
      .then((map) => {
        if (!cancelled) setHasState(map[id] === true);
      })
      .catch(() => {
        if (!cancelled) setHasState(false);
      });
    return () => {
      cancelled = true;
    };
  }, [existingTs?.id]);

  const [mode, setMode] = useState<'browser' | 'authkey'>('browser');
  const [authKey, setAuthKey] = useState('');
  const [reuseCredentialRevision, setReuseCredentialRevision] = useState<string>();
  const reuseRetainedAuthKey = !!reuseCredentialRevision;
  const [errKey, setErrKey] = useState(false);
  // 自建控制面地址。**登录弹窗必须有这个字段**：登录核确实透传它
  // （`crates/mesh/src/tailscale_login.rs`），但此前只有「TS 设置」弹窗有控件，
  // 而那个弹窗要求节点已存在 ⇒ 自建控制面用户的第一次登录必然打向官方 controlplane。
  const [controlUrl, setControlUrl] = useState('');
  const [errControl, setErrControl] = useState<string | null>(null);
  // 该节点是否已有登录 state。切 auth_key 时必须先清掉它 —— tsnet 手上只要有有效 node key
  // 就不会去用 `auth_key`，于是「填了新 key、提交成功、身份一动不动」。
  const [hasState, setHasState] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [pendingRequest, setPendingRequest] = useState<{ serverId: string; attemptId: string; revision: number } | null>(null);
  const progress = useTailscaleLoginProgressStore((s) => progressForLoginRequest(
    pendingRequest ? s.attempts[pendingRequest.serverId] : undefined,
    pendingRequest,
  ));
  const authUrl = validatedTailscaleAuthUrl(progress?.phase === 'awaitingAuth' || progress?.phase === 'mainCore'
    ? progress.url : null);
  const loginTimedOut = progress?.phase === 'timedOut' || progress?.phase === 'failed';

  useEffect(() => {
    if (progress && !loginAttemptActive(progress.phase)) setSubmitting(false);
  }, [progress?.phase]);

  useEffect(() => {
    const request = pendingRequest;
    if (!request) return;
    let disposed = false;
    let revision = 0;
    const reconcile = async () => {
      const observed = ++revision;
      const progressAtRead = useTailscaleLoginProgressStore.getState().attempts[request.serverId];
      try {
        const receipt = await api.server.tailscaleLoginProgress(request.serverId, request.attemptId);
        if (disposed || observed !== revision || activeRequest.current?.attemptId !== request.attemptId
          || !receipt || (receipt.url && !validatedTailscaleAuthUrl(receipt.url))) return;
        const progressStore = useTailscaleLoginProgressStore.getState();
        // A push during the read can supersede active progress. Terminal receipts still use the attempt guard.
        if (progressStore.attempts[request.serverId] !== progressAtRead && loginAttemptActive(receipt.phase)) return;
        if (!progressStore.apply(receipt)) return;
        const store = useAppStore.getState();
        store.setTailscaleLoginInitiated(receipt.serverId, loginAttemptActive(receipt.phase));
        store.setTailscaleAuthUrl(receipt.serverId, loginAttemptActive(receipt.phase) ? receipt.url ?? null : null);
        if (receipt.phase === 'authorized') store.setTailscaleLoginState(receipt.serverId, true);
      } catch {
        if (!disposed && observed === revision) toast.error(t('ts.loginProgressReadFailed'));
      }
    };
    const onVisible = () => { if (!document.hidden) void reconcile(); };
    window.addEventListener('focus', reconcile);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      disposed = true;
      window.removeEventListener('focus', reconcile);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [pendingRequest?.serverId, pendingRequest?.attemptId, t]);

  // The native authorized receipt is terminal for this exact request. Transient
  // logins publish it only after their original child and stdio/config tail close;
  // normal-main observers publish it after authorization, without stopping main.
  useEffect(() => {
    if (!saved || !pendingRequest || progress?.phase !== 'authorized' || !alive()) return;
    const request = activeRequest.current;
    const current = useTailscaleLoginProgressStore.getState().attempts[pendingRequest.serverId];
    if (request?.serverId !== pendingRequest.serverId || request.attemptId !== pendingRequest.attemptId
      || current?.serverId !== pendingRequest.serverId || current.attemptId !== pendingRequest.attemptId
      || current.phase !== 'authorized') return;
    // Detach before closing: unmount must not send cancel for a completed login,
    // and a late start receipt cannot complete a successor dialog or attempt.
    activeRequest.current = null;
    setPendingRequest(null);
    setSubmitting(false);
    setTailscaleAuthUrl(request.serverId, null);
    setTailscaleLoginInitiated(request.serverId, false);
    toast.success(t('ts.authorizationComplete'));
    if (editRevision.current === request.revision) closeInstance(instanceId);
  }, [saved, pendingRequest, progress?.phase, instanceId, closeInstance,
    setTailscaleAuthUrl, setTailscaleLoginInitiated, t]);

  const discardPendingLogin = () => {
    const request = activeRequest.current;
    activeRequest.current = null;
    if (request) {
      const current = useTailscaleLoginProgressStore.getState().attempts[request.serverId];
      if (current?.attemptId === request.attemptId && loginAttemptActive(current.phase)) {
        useTailscaleLoginProgressStore.getState().apply({ ...current, phase: 'cancelled', url: null });
        setTailscaleLoginInitiated(request.serverId, false);
        setTailscaleAuthUrl(request.serverId, null);
        void api.server.tailscaleLoginCancel(request.serverId, request.attemptId).catch(() => {});
      }
    }
    setPendingRequest(null);
  };

  useEffect(() => () => {
    const activeRequestAtClose = activeRequest.current;
    const prepared = lastPreparedAdd.current;
    const request = activeRequestAtClose ?? (discardOnClose.current ? prepared : null);
    activeRequest.current = null;
    if (!request) return;
    const current = useTailscaleLoginProgressStore.getState().attempts[request.serverId];
    const active = current?.attemptId === request.attemptId && loginAttemptActive(current.phase);
    const discard = discardOnClose.current && !!formId && current?.phase !== 'authorized';
    if (active) {
      useTailscaleLoginProgressStore.getState().apply({ ...current, phase: 'cancelled', url: null });
      const s = useAppStore.getState();
      s.setTailscaleLoginInitiated(request.serverId, false);
      s.setTailscaleAuthUrl(request.serverId, null);
    }
    if (active || discard) {
      const cancel = async (target: typeof request): Promise<boolean> => {
        await api.server.tailscaleLoginCancel(target.serverId, target.attemptId, discard || undefined);
        return true;
      };
      const cancelled = discard ? cancelTsLoginWithPreparedFallback(activeRequestAtClose, prepared, cancel) : cancel(request);
      void cancelled.catch(() => { if (discard) toast.error(t('ts.loginCancelFailed')); });
    }
  }, []);

  const discardAndClose = () => {
    discardOnClose.current = true;
    close();
  };

  const requestClose = () => {
    if (!dirty) {
      discardAndClose();
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('ts.loginDiscardTitle'),
        message: (t) => t('ts.loginDiscardMsg'),
        confirmLabel: (t) => t('ts.loginDiscard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          discardAndClose();
        },
      },
    });
  };

  // The desktop backend refuses to replace an account while the running proxy holds the node.
  // Offer to stop exactly that run, then submit again; the proxy is left stopped.
  const submitRef = useRef<() => Promise<void>>(async () => {});
  const askStopThenRetry = async (id: string) => {
    const attempt = activeRequest.current;
    const revision = editRevision.current;
    const current = () => alive() && activeRequest.current === attempt && editRevision.current === revision;
    const status = await api.proxy.getStatus().catch(() => null);
    if (!current()) return;
    const owner = captureMainCoreOwner(id, useAppStore.getState().selectedServerId, status);
    if (!owner) return;
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('ts.switchStopTitle'),
        message: (t) => t('ts.switchStopMessage'),
        confirmLabel: (t) => t('ts.switchStopConfirm'),
        danger: true,
        onConfirm: async () => {
          closeInstance(confirmId);
          if (!current()) return;
          const stopped = await stopOwnedCore(owner, {
            selectedId: () => useAppStore.getState().selectedServerId,
            serverPresent: (serverId) => current() && useAppStore.getState().servers.some((s) => s.id === serverId),
            status: () => api.proxy.getStatus(),
            stopExpected: (expected) => current() ? api.proxy.stopExpected(expected) : Promise.reject(new Error('LOGIN_DISMISSED')),
          });
          if (!current()) return;
          if (stopped === 'stopped') await submitRef.current();
          else if (stopped === 'changed') toast.info(t('ts.switchStopChanged'));
          else toast.error(t('ts.switchStopFailed'));
        },
      },
    });
  };

  const handleSubmit = async () => {
    if (!alive()) return;
    const submittedName = !nameEdited && !existingTs ? nextTsNodeName(meshNames) : name.trim();
    if (!submittedName) {
      setErrName(true);
      return;
    }
    setName(submittedName);
    if (mode === 'authkey' && !authKey.trim() && !reuseRetainedAuthKey) {
      setErrKey(true);
      return;
    }
    // 与「TS 设置」弹窗同一判据（`domain/control-url.ts`，与 Rust 侧同源）——
    // 拦在保存前，光标还停在输入框旁边；后端那道 fail-closed 是下发前的兜底。
    const badControl = controlUrlReject(controlUrl);
    if (badControl) {
      setErrControl(badControl);
      return;
    }
    setErrControl(null);
    const submissionRevision = editRevision.current;
    const backendCredentials = tsLoginUsesBackendCredentials(existingTs, reuseRetainedAuthKey);
    const backendOwned = backendReplacement || backendCredentials;
    const expectedCredentialRevision = reuseCredentialRevision ?? existingTs?.tailscaleSettings?.tailscaleCredentialRevision;
    const { server, persist } = planTsLoginSubmit({
      existing: existingTs,
      name: submittedName,
      mode,
      authKey,
      reuseRetainedAuthKey,
      controlUrl,
      hasState,
      mintId: () => crypto.randomUUID(),
    });

    discardPendingLogin();
    const request = { serverId: server.id, attemptId: crypto.randomUUID(), revision: submissionRevision };
    activeRequest.current = request;
    useTailscaleLoginProgressStore.getState().begin(server.id, request.attemptId);
    setPendingRequest(request);
    setTailscaleAuthUrl(server.id, null);
    setTailscaleLoginInitiated(server.id, true);
    setSubmitting(true);
    if (backendOwned) setSaved(false);
    const stillActive = () => {
      const current = useTailscaleLoginProgressStore.getState().attempts[server.id];
      return alive() && activeRequest.current?.attemptId === request.attemptId && current?.attemptId === request.attemptId
        && !['failed', 'timedOut', 'cancelled'].includes(current.phase);
    };
    let startResult: Awaited<ReturnType<typeof api.server.tailscaleLogin>> | undefined;
    const outcome = await executeTsLogin({
      backendReplacement,
      backendCredentials,
      isActive: stillActive,
      prepare: () => api.server.tailscaleLoginPrepare(server.id, request.attemptId, formId),
      onPrepared: () => { if (formId) lastPreparedAdd.current = request; },
      verifyState: !isIOS && (mode === 'authkey' || replaceIdentity) ? async () => {
        const states = await api.server.tailscaleStateExists([server.id], true);
        if (typeof states[server.id] !== 'boolean') throw new Error('STATE_QUERY_UNAVAILABLE');
        return states[server.id];
      } : undefined,
      logout: () => api.server.tailscaleLogout(server.id, request.attemptId),
      save: () => persistTsLoginServer(server, persist, formId && (persist === 'add' || mode === 'browser') ? request.attemptId : undefined),
      onSaved: () => {
        savedServer.current = server;
        if (!serverId) onAdded?.(server.protocol);
        if (stillActive()) { setSaved(true); if (editRevision.current === submissionRevision) setDirty(false); }
      },
      refresh: async () => {
        if (!backendOwned && persist === 'none') return;
        await loadConfig(true);
        const mirrored = useAppStore.getState().servers.find((item) => item.id === server.id);
        const matches = mirrored && mirrored.name === server.name
          && mirrored.tailscaleSettings?.controlUrl === server.tailscaleSettings?.controlUrl
          && (backendOwned || mirrored.tailscaleSettings?.authKey === server.tailscaleSettings?.authKey)
          && mirrored.tailscaleSettings?.sourceTag === server.tailscaleSettings?.sourceTag;
        if (backendOwned) {
          if (mirrored && activeRequest.current?.attemptId === request.attemptId) {
            savedServer.current = mirrored;
            setSaved(true);
            if (matches && (startResult?.started || startResult?.reason === 'inMainCore')
              && stillActive() && editRevision.current === submissionRevision) setDirty(false);
          }
          if (!matches && (startResult?.started || startResult?.reason === 'inMainCore')) throw new Error('TS_CONFIG_REFRESH_FAILED');
        } else if (!matches) throw new Error('TS_CONFIG_REFRESH_FAILED');
      },
      start: async () => {
        startResult = await api.server.tailscaleLogin(server, { attemptId: request.attemptId, mode, replaceIdentity, reuseRetainedAuthKey, expectedCredentialRevision });
        return startResult;
      },
      cancel: async () => {
        const current = useTailscaleLoginProgressStore.getState().attempts[server.id];
        if (current?.attemptId === request.attemptId && current.phase === 'authorized') return;
        await api.server.tailscaleLoginCancel(server.id, request.attemptId);
      },
    });
    if (outcome.refreshFailed) toast.error(t('ts.loginRefreshFailed'));
    if (stillActive()) {
      if (outcome.phase === 'failed') {
        const current = useTailscaleLoginProgressStore.getState().attempts[server.id];
        if (current?.attemptId === request.attemptId && loginAttemptActive(current.phase)) {
          useTailscaleLoginProgressStore.getState().apply({ ...current, phase: 'failed', reason: outcome.reason, url: null });
        }
      }
      setSubmitting(false);
    }
    if (outcome.phase === 'failed' && outcome.reason === 'mainCoreInUse' && !isIOS
      && activeRequest.current?.attemptId === request.attemptId) void askStopThenRetry(server.id);
  };
  submitRef.current = handleSubmit;

  const copyAuthUrl = async () => {
    try {
      if (!authUrl) throw new Error('AUTH_URL_UNAVAILABLE');
      await copyLoginUrl(authUrl, navigator.clipboard);
      toast.success(t('ts.authUrlCopied'));
    } catch {
      toast.error(t('ts.authUrlCopyFailed'));
    }
  };

  return (
    <Modal
      titleId="ts-dlg-title"
      title={t('ts.loginTitle')}
      onClose={requestClose}
      icon={<TsIcon />}
      className="entry-form-dlg"
      footer={
        <>
          {/* 提交中**不锁**「取消」：原型 `:2545` 的 ghost 钮无 disabled，且本仓此前四个弹窗锁、
              两个不锁（NodeDialog/SubDialog）—— 不是与原型的差，是实现自己两套。统一为不锁：
              提交卡住（IPC 无应答）时用户必须还能退出，否则弹窗成了死窗。 */}
          <button type="button" className="btn ghost" onClick={requestClose}>
            {t('common.cancel')}
          </button>
          <button type="button" className="btn flow" onClick={() => void handleSubmit()} disabled={submitting}>
            {submitting && <span className="spinner spin-inline" style={{ marginRight: 6 }} />}
            {mode === 'browser' ? t('ts.openLogin') : t('ts.signIn')}
          </button>
        </>
      }
    >
      <div className="fld">
        <label className="fld-l" htmlFor="ts-login-name">{t('ts.nodeName')}</label>
        <input
          id="ts-login-name"
          className="input"
          value={name}
          disabled={submitting}
          onChange={(e) => {
            setName(e.target.value);
            setNameEdited(true);
            setErrName(false);
            setDirty(true);
            editRevision.current++;
          }}
        />
        {errName && <div className="err-line">{t('ts.errName')}</div>}
      </div>

      <div className="fld">
        <label className="fld-l fld-l-info" htmlFor="ts-login-control-url">
          <span>{t('ts.controlUrl')}</span>
          <InfoIcon tip={t('ts.controlUrlLoginHint')} />
        </label>
        <input
          id="ts-login-control-url"
          className="input mono"
          value={controlUrl}
          onChange={(e) => {
            setControlUrl(e.target.value);
            setReuseCredentialRevision(undefined);
            setErrControl(null);
            setDirty(true);
            editRevision.current++;
          }}
          placeholder="https://controlplane.tailscale.com"
        />
        {errControl && (
          <div className="err-line">
            {t('ts.errControlUrl')}
            {INVALID_NODE_REASON_KEY[errControl]
              ? ` — ${t(INVALID_NODE_REASON_KEY[errControl])}`
              : ''}
          </div>
        )}
      </div>

      <div className="fld">
        <label className="fld-l">{t('ts.method')}</label>
        <TsLoginModeSwitch mode={mode} submitting={submitting} label={t('ts.method')}
          browserLabel={t('ts.browserLogin')} authkeyLabel={t('ts.authKey')}
          onChange={(next) => { setMode(next); setReuseCredentialRevision(undefined); discardPendingLogin(); setDirty(true); editRevision.current++; }} />
      </div>

      {saved && <div className="card-sub" role="status">{t('ts.nodeSaved')}</div>}
      {backendReplacement && isIOS && <div className="card-sub">{t('ts.switchAccountNote')}</div>}
      {loginConnectionProgressKey(progress?.phase) && <div className="card-sub" role="status">{t(loginConnectionProgressKey(progress?.phase)!)}</div>}
      {progress?.phase === 'authorized' && <div className="card-sub" role="status">{t('ts.authorizationComplete')}</div>}
      {progress?.phase === 'mainCore' && <div className="card-sub" role="status">{t(progress.reason === 'configurationPending' ? 'ts.loginInMainCoreConfigPending' : 'ts.mainCoreAwaitingAuthorization')}</div>}
      {mode === 'authkey' && progress && loginAttemptActive(progress.phase) && !loginConnectionProgressKey(progress.phase) && <div className="card-sub" role="status">{t('ts.authorizing')}</div>}
      {mode === 'authkey' && loginTimedOut && <div className="dlg-err" role="alert">{t(saved ? 'ts.authorizationIncomplete' : 'ts.nodeSaveFailed')} {t(loginFailureReasonKey(progress?.reason))}</div>}
      {mode === 'browser' ? (
        authUrl ? (
          <div className="fld">
            <label className="fld-l" htmlFor="ts-auth-url">
              {t('ts.authUrlLabel')}
            </label>
            <div style={{ display: 'flex', gap: 8 }}>
              <input
                id="ts-auth-url"
                className="input mono"
                value={authUrl}
                readOnly
                style={{ flex: 1 }}
                onFocus={(e) => e.currentTarget.select()}
              />
              <button
                type="button"
                className="btn ghost sm"
                onClick={() => void copyAuthUrl()}
              >
                {t('common.copy')}
              </button>
              <button
                type="button"
                className="btn ghost sm"
                onClick={() => void openLoginUrl(authUrl, api.system.openExternal, () => toast.error(t('ts.browserOpenFailed')))}
              >
                {t('ts.openUrl')}
              </button>
            </div>
            <div className="card-sub" style={{ marginTop: 6 }}>
              {t('ts.authUrlHint')}
            </div>
          </div>
        ) : progress?.phase === 'authorized' ? null : loginTimedOut ? (
          <div className="fld">
            <div className="dlg-err">
              {t(saved ? 'ts.authorizationIncomplete' : 'ts.nodeSaveFailed')} {t(loginFailureReasonKey(progress?.reason))}
            </div>
            <button
              type="button"
              className="btn ghost sm"
              style={{ marginTop: 8 }}
              onClick={() => void handleSubmit()}
              disabled={submitting}
            >
              {t('ts.retryLogin')}
            </button>
          </div>
        ) : progress?.phase === 'starting' ? (
          <div className="card-sub" style={{ lineHeight: 1.6, display: 'flex', alignItems: 'center', gap: 8 }}>
            <span className="spinner spin-inline" />
            {t('ts.awaitingUrl')}
          </div>
        ) : (
          <div className="card-sub" style={{ lineHeight: 1.6 }}>
            {t('ts.browserHint')}
          </div>
        )
      ) : (
        <>
          <div className="fld">
            <label className="fld-l fld-l-info" htmlFor="ts-authkey">
              <span>{t('ts.authKeyLabel')}</span>
              <InfoIcon tip={`${t('ts.authkeyHint')} ${t('ts.authKeyEphemeralHint')}`} />
            </label>
            <input
              id="ts-authkey"
              className="input mono"
              type="password"
              value={authKey}
              onChange={(e) => {
                setAuthKey(e.target.value);
                setReuseCredentialRevision(undefined);
                setErrKey(false);
                setDirty(true);
                editRevision.current++;
              }}
              placeholder="YOUR_TAILSCALE_AUTH_KEY"
            />
            {canReuseTsAuthKey(existingTs) && controlUrl === (existingTs?.tailscaleSettings?.controlUrl ?? '') && (
              <button type="button" className={`btn sm ${reuseRetainedAuthKey ? 'flow' : 'ghost'}`} disabled={submitting}
                aria-pressed={reuseRetainedAuthKey} onClick={() => {
                  setReuseCredentialRevision(reuseRetainedAuthKey ? undefined : existingTs?.tailscaleSettings?.tailscaleCredentialRevision);
                  setAuthKey(''); setErrKey(false); setDirty(true); editRevision.current++;
                }}>{t('ts.reuseSavedAuthKey')}</button>
            )}
            {hasTsRetainedAuthKey(existingTs) && <div className="card-sub" role="status">
              {t(existingTs?.tailscaleSettings?.retainedAuthKeyAvailable && controlUrl === (existingTs.tailscaleSettings.controlUrl ?? '')
                ? 'ts.retainedAuthKeyHint' : 'ts.retainedAuthKeyAuthorityHint')}
            </div>}
            {errKey && <div className="err-line">{t('ts.errKey')}</div>}
            {hasState && (
              <div className="card-sub" style={{ marginTop: 6 }}>
                {t('ts.authKeySwitchLogoutNote')}
              </div>
            )}
          </div>
        </>
      )}
    </Modal>
  );
}

export default TsLoginDialog;
