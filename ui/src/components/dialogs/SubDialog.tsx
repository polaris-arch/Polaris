import { configWriteFeedback } from '@/store/config-write-feedback';
import { useSubscriptionUserAgent } from '@/hooks/use-subscription-user-agent';
import { SubscriptionUserAgentHint } from '@/components/dialogs/SubscriptionUserAgentHint';
import { FeedbackNotice } from '@/components/screens/settings/Primitives';
import { isSavedEditProgress, presentSubscriptionRefreshResult, subscriptionCreateProgressText, subscriptionEditProgressText } from '@/domain/subscription-refresh';
import { useSubscriptionProgress } from '@/store/use-subscription-progress-store';
import { useInputRequest } from '@/hooks/use-input-request';
/**
 * SubDialog —— 添加/编辑订阅弹窗（原型 #sub-dialog :2550；subEdit 编辑态 :3745）。
 *
 * 复杂度「中」但**单一用途**：名称/URL/UA + 高级折叠（仅「自动更新」开关 + 诚实断流警告）。
 * 按 §1.4 判据「单协议单字段的简单弹窗直接写 JSX，不强行套 FieldSpec」——故本组件手写 JSX，
 * FieldSpec/FieldRenderer 是给节点/组网那种「多态字段表」用的，订阅无多态，套上去是反例。
 *
 * props 由 stub 冻结：`SubDialog({ subId })`（undefined=新增，defined=按 id 从 app-store config 预填）。
 * 提交走真后端：新增启动 backend-owned create operation，编辑走 `api.subscription.update`（均 REAL）。
 * 可选预检：`api.subscription.preview`（REAL，本批新接线）—— add 前先拉取解析、不写 config，返节点数或分类错误。
 *
 * R1 同步初始化 + `key={subId ?? 'new'}` 重挂（见导出包装）；脏态取消 → 嵌套 confirm（复用 D1 ConfirmDialog）。
 *
 * 高级区：「自动更新」开关 + 「经代理更新」per-sub 开关（对齐 上游 订阅弹窗）：
 *  - 更新间隔为**全局** `config.subscriptionUpdateIntervalHours`，无 per-sub 后端字段 → 原 seg2 是纯展示态
 *    死控件（intervalH 从不进 handleSubmit），会误导用户以为可 per-sub 设定，已移除（反伪造/不留死控件；
 *    上游 订阅弹窗同样无 per-sub 间隔字段）。
 *  - 「经代理更新」是**per-sub 覆盖**开关：每个订阅各自持有 `SubscriptionConfig.updateViaProxy`。全局
 *    `subscriptionProxyPolicy`（follow/proxy/direct）是**默认策略**而非替代——`follow` 时按各订阅本开关决定，
 *    `proxy`/`direct` 时强制覆盖全部订阅、本开关置灰并提示（与 上游 + 后端 handler 同一真值口径
 *    `resolveSubscriptionViaProxy`）。提交把 `updateViaProxy` 写回 config；预检 viaProxy 用「策略 × 本开关实时值」求值。
 */

import { useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { useAppStore, useEffectiveConfig } from '@/store/app-store';
import { api } from '@/ipc';
import type { SubscriptionConfig } from '@/contracts/types';
import { resolveSubscriptionViaProxy } from '@/domain/subscription-proxy';
import { SUBSCRIPTION_ERROR_I18N_KEY } from '@/contracts/subscription-preview';
import { subscriptionErrorDetail } from '@/domain/subscription-error-text';
import { toast } from '@/lib/error-handler';
import { Modal } from './Modal';
import { useDialogStore } from './dialog-store';
import { isSubscriptionUrl } from './sub-url';
import { useSubscriptionCreateDialogOperation } from './use-subscription-create-dialog-operation';
import { Fold } from '@/components/Fold';
import { PeriodicGlobalOffHint } from './PeriodicGlobalOffHint';
import { usePeriodicSpeedTestFields } from '@/hooks/use-periodic-speed-test-fields';
import { InfoIcon } from '@/components/InfoIcon';
import { Csel, type CselOption } from './Csel';
import { buildNetworkInterfaceChoices, useNetworkInterfaces } from '@/hooks/use-network-interfaces';
import {
  subAutoUpdateNoticeKey,
  subAutoUpdateStatus,
  subEffectiveIntervalHours,
} from '@/domain/subscription-auto-update';

function SubIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
      <path d="M4 11a9 9 0 019 9M4 4a16 16 0 0116 16" />
      <circle cx="5" cy="19" r="1.5" />
    </svg>
  );
}

interface SubFormProps {
  instanceId: string;
  base?: SubscriptionConfig;
  onAdded?: (subId: string) => void;
  /**
   * 打开时自动聚焦的字段。订阅「更多」菜单的「重命名」/「编辑 URL」两项都开本弹窗（Polaris 只有
   * 一个订阅表单），靠这个落点区分——否则两个菜单项点下去完全一样，等于摆了个同义按钮。
   */
  focus?: 'name' | 'url';
}

function SubForm({ instanceId, base, focus, onAdded }: SubFormProps) {
  const { t } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((s) => s.closeInstance);
  const loadConfig = useAppStore((s) => s.loadConfig);
  // 全局订阅代理策略（默认 follow）：非 follow 时覆盖 per-sub 本开关，此处据它决定预检求值与开关置灰。
  const proxyPolicy = useEffectiveConfig((c) => c?.subscriptionProxyPolicy) ?? 'follow';
  const autoUpdateMaster = useEffectiveConfig((c) => c?.autoUpdateSubscriptionOnStart);
  const autoUpdateInterval = useEffectiveConfig((c) => c?.subscriptionUpdateIntervalHours);
  // 全局策略 proxy/direct 时强制覆盖 per-sub → 本弹窗「经代理更新」开关置灰、只显示被覆盖后的实际值。
  const proxyOverridden = proxyPolicy !== 'follow';

  const isEdit = base != null;

  // R1：同步初始化（挂载即带正确值，绝不挂载后 reset）。
  const [name, setName] = useState(base?.name ?? '');
  const [url, setUrl] = useState(base?.url ?? '');
  const [ua, setUa] = useState(base?.userAgent ?? '');
  const uaInfo = useSubscriptionUserAgent(ua);
  const [autoUpdate, setAutoUpdate] = useState(base?.autoUpdate ?? false);
  // per-sub「经代理更新」覆盖（默认关）：写回 SubscriptionConfig.updateViaProxy。
  const [viaProxy, setViaProxy] = useState(base?.updateViaProxy ?? false);
  const [proxyBindInterface, setProxyBindInterface] = useState(base?.proxyBindInterface ?? '');
  const periodic = usePeriodicSpeedTestFields(base);
  const interfaces = useNetworkInterfaces();
  const interfaceOptions: CselOption[] = buildNetworkInterfaceChoices(
    interfaces.items,
    proxyBindInterface,
    {
      defaultLabel: t('sub.bindInterfaceInherit'),
      unavailable: (value) => t('settings.network.interfaceUnavailable', { name: value }),
      down: t('settings.network.interfaceDown'),
    },
  );

  // 预检经代理与否：全局策略 × 本开关实时值求值（proxy=强制经代理 / direct=强制直连 / follow=用本开关值）。
  const previewViaProxy = resolveSubscriptionViaProxy(proxyPolicy, viaProxy);

  const [dirty, setDirty] = useState(false);
  const [errName, setErrName] = useState(false);
  const [errUrl, setErrUrl] = useState(false);
  const [previewMsg, setPreviewMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [previewing, setPreviewing] = useState(false);

  const autoUpdateConfig = {
    autoUpdateSubscriptionOnStart: autoUpdateMaster,
    subscriptionUpdateIntervalHours: autoUpdateInterval,
  };
  const intervalHours = subEffectiveIntervalHours(autoUpdateConfig);
  const autoUpdateNoticeKey = subAutoUpdateNoticeKey(subAutoUpdateStatus({ autoUpdate }, autoUpdateConfig));
  const autoUpdateNotice = autoUpdateNoticeKey === '' ? '' : t(autoUpdateNoticeKey, { h: intervalHours });

  // 周期的取值范围由后端给出；还没拿到时不显示范围。
  const intervalRange = periodic.limits
    ? t('sub.speedTestIntervalRange', {
        min: periodic.limits.intervalMinutesMin,
        max: periodic.limits.intervalMinutesMax,
        default: periodic.limits.intervalMinutesDefault,
      })
    : undefined;

  const touch = () => {
    setDirty(true);
  };

  const requestClose = () => {
    if (!dirty) {
      closeInstance(instanceId);
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('sub.discardTitle'),
        message: (t) => t('sub.discardMsg'),
        confirmLabel: (t) => t('sub.discard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          closeInstance(instanceId);
        },
      },
    });
  };

  const {
    start: startCreate,
    requestClose: requestOperationClose,
    activeOperation,
    operationBusy,
    starting,
    cancelling,
    closeLocked,
  } = useSubscriptionCreateDialogOperation({
    instanceId,
    onAdded,
    requestFormClose: requestClose,
    externalCloseLocked: isEdit && submitting,
  });

  const previewInput = JSON.stringify([url, ua, viaProxy, proxyPolicy]);
  const beginPreview = useInputRequest(previewInput);
  useEffect(() => { setPreviewMsg(null); setPreviewing(false); }, [previewInput]);

  const runPreview = async () => {
    const isCurrent = beginPreview();
    if (!isSubscriptionUrl(url)) {
      setErrUrl(true);
      return;
    }
    setPreviewing(true);
    setPreviewMsg(null);
    try {
      const r = await api.subscription.preview(url.trim(), {
        viaProxy: previewViaProxy,
        userAgent: ua.trim() || undefined,
      });
      if (!isCurrent()) return;
      if (r.ok) {
        setPreviewMsg({
          ok: true,
          text: t('sub.previewOk', {
            n: r.nodeCount ?? 0,
          }),
        });
      } else {
        const key = r.errorKind
          ? SUBSCRIPTION_ERROR_I18N_KEY[r.errorKind]
          : undefined;
        setPreviewMsg({
          ok: false,
          text: key ? subscriptionErrorDetail(r, t, 'sub.previewFail') : t('sub.previewFail'),
        });
      }
    } catch (e) {
      if (!isCurrent()) return;
      // IPC 原始诊断只进日志：预检提示须跨语言稳定，不能把 IpcError.message 直接塞进弹窗。
      console.error('[SubDialog] preview failed:', e);
      setPreviewMsg({ ok: false, text: t('sub.previewFail') });
    } finally {
      if (isCurrent()) setPreviewing(false);
    }
  };

  const beginEditSave = useInputRequest(JSON.stringify([name, url, ua, autoUpdate, viaProxy, proxyBindInterface, periodic.checked, periodic.interval]));
  const editProgress = useSubscriptionProgress(base?.id ?? '');
  const beginSaveRequest = useInputRequest(instanceId);
  const activeEdit = useRef<() => boolean>(() => false);
  const savePending = useRef<string | null>(null);
  const [, renderSavedAck] = useState(0);

  const handleSubmit = async () => {
    if (starting || cancelling || (isEdit ? (savePending.current !== null || activeEdit.current()) : operationBusy)) return;
    const nameEmpty = !name.trim();
    const urlBad = !isSubscriptionUrl(url);
    setErrName(nameEmpty);
    setErrUrl(urlBad);
    const periodicFields = periodic.commit();
    if (nameEmpty || urlBad || periodicFields === null) return;

    const isCurrentEdit = beginEditSave();
    const isCurrentRequest = beginSaveRequest();
    activeEdit.current = isCurrentEdit;
    let saved = false;
    const editRequestId = crypto.randomUUID();
    if (isEdit) savePending.current = editRequestId;
    let stopProgress: (() => void) | undefined;
    setSubmitting(true);
    try {
      if (isEdit && base) {
        const next: SubscriptionConfig = {
          ...base,
          name: name.trim(),
          url: url.trim(),
          autoUpdate,
          userAgent: ua.trim() || undefined,
          updateViaProxy: viaProxy,
          proxyBindInterface: proxyBindInterface || undefined,
          ...periodicFields,
        };
        stopProgress = await api.subscription.onUpdateProgressReady((frame) => {
          if (!isCurrentRequest() || savePending.current !== editRequestId
            || !isSavedEditProgress(frame, next.id, editRequestId)) return;
          saved = true;
          savePending.current = null;
          renderSavedAck((value) => value + 1);
        });
        // Unmount while listener registration was pending must not start a mutation.
        if (!isCurrentRequest()) return;
        const canAnnounce = configWriteFeedback();
        const result = await api.subscription.update(next, editRequestId);
        if (result.saved !== true || result.editRequestId !== editRequestId) throw new Error('subscription-edit-result-invalid');
        saved = true;
        await loadConfig(true);
        // Closing a view never cancels a native save; a stale reply cannot close newer edits.
        if (!isCurrentEdit() || result.publication === 'superseded' || result.refresh?.superseded) return;
        if (result.publication !== 'failed' && !result.refresh && canAnnounce()) toast.success(t('sub.updated'));
        if (result.publication === 'failed') toast.error(t('feedback.subscriptionSaved'), t('feedback.followupIncomplete'));
        if (result.refresh) presentSubscriptionRefreshResult(result.refresh, t);
        closeInstance(instanceId);
      } else {
        await startCreate({
          name: name.trim(),
          url: url.trim(),
          autoUpdate,
          userAgent: ua.trim() || undefined,
          updateViaProxy: viaProxy,
          proxyBindInterface: proxyBindInterface || undefined,
          ...periodicFields,
        });
      }
    } catch {
      if (!isCurrentEdit()) return;
      console.error('[SubDialog] save failed');
      toast.error(t(saved ? 'feedback.subscriptionSaved' : 'common.saveFailed'), saved ? t('feedback.followupIncomplete') : undefined);
    } finally {
      stopProgress?.();
      if (isCurrentRequest()) { savePending.current = null; activeEdit.current = () => false; setSubmitting(false); }
    }
  };

  return (
    <Modal
      titleId="sub-title"
      title={isEdit ? t('sub.editTitle') : t('sub.addTitle')}
      onClose={requestOperationClose}
      closeDisabled={closeLocked}
      icon={<SubIcon />}
      className="entry-form-dlg form-dialog-material"
      footer={
        <>
          <button type="button" className="btn ghost sm" onClick={() => void runPreview()} disabled={previewing || submitting || starting || cancelling || operationBusy} style={{ marginRight: 'auto' }}>
            {previewing ? <span className="spinner spin-inline" /> : null}
            {/* 键名故意避开 `sub.preview.*`（locale 里是预检失败错误文案的嵌套命名空间，
                同名会被 i18next 判定为对象而非字符串，控制台报 "returned an object instead of string"，
                按钮显示原始警告文本而非「预检」——实测发现，见 SubDialog 交付说明）。 */}
            <span>{t('sub.previewBtn')}</span>
          </button>
          <button type="button" className="btn ghost" onClick={requestOperationClose} disabled={closeLocked}>
            {t('common.cancel')}
          </button>
          <button type="button" className="btn flow" onClick={() => void handleSubmit()} disabled={(submitting && (!isEdit || savePending.current !== null || activeEdit.current())) || starting || cancelling || operationBusy}>
            {t('common.save')}
          </button>
        </>
      }
    >
      {submitting && isEdit && <p role="status">{subscriptionEditProgressText(editProgress, t)}</p>}
      {!isEdit && (activeOperation && !activeOperation.terminal ? (
        <p role="status">{subscriptionCreateProgressText(activeOperation, t)}</p>
      ) : starting && <p role="status">{t('common.loading')}</p>)}
      <div className="fld">
        <label className="fld-l" htmlFor="sub-name">
          <span>{t('sub.name')}</span> <span className="req-star">*</span>
        </label>
        <input
          id="sub-name"
          className="input"
          {...(focus === 'name' ? { 'data-autofocus': '' } : {})}
          value={name}
          onChange={(e) => {
            setName(e.target.value);
            setErrName(false);
            touch();
          }}
          placeholder={t('sub.namePh')}
        />
        {errName && <div className="err-line">{t('sub.errName')}</div>}
      </div>

      <div className="fld">
        <label className="fld-l" htmlFor="sub-url">
          <span>{t('sub.url')}</span> <span className="req-star">*</span>
        </label>
        <input
          id="sub-url"
          className="input mono"
          {...(focus === 'url' ? { 'data-autofocus': '' } : {})}
          value={url}
          onChange={(e) => {
            setUrl(e.target.value);
            setErrUrl(false);
            setPreviewMsg(null);
            touch();
          }}
          placeholder="https://example.com/sub?token=…"
        />
        {errUrl && <div className="err-line">{t('sub.errUrl')}</div>}
      </div>

      <div className="fld">
        <label className="fld-l fld-l-info" htmlFor="sub-ua">
          <span>{t('sub.ua')}</span>
          <span className="fld-opt"> {t('common.optional')}</span>
          <InfoIcon tip={t('sub.uaHint')} />
        </label>
        <input
          id="sub-ua"
          className="input mono"
          value={ua}
          onChange={(e) => {
            setUa(e.target.value);
            touch();
          }}
          placeholder={uaInfo.status === 'ready' && uaInfo.info.effectiveStatus === 'ready' ? uaInfo.info.fallbackUserAgent : t('sub.uaPh')}
          aria-describedby="sub-ua-info"
        />
        <SubscriptionUserAgentHint id="sub-ua-info" model={uaInfo} />
      </div>

      <Fold title={t('common.advanced')}>
        <div className="fld swt-row">
          <div className="swt-tx">
            <span className="swt-label">
              <b>{t('sub.autoUpdate')}</b>
              <InfoIcon tip={t('sub.autoUpdateHint')} />
            </span>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={autoUpdate}
            aria-label={t('sub.autoUpdate')}
            className={`swt${autoUpdate ? ' on' : ''}`}
            onClick={() => {
              setAutoUpdate((v) => !v);
              touch();
            }}
          />
        </div>

        {autoUpdate && (
          <div className="warn-line">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
              <path d="M12 9v4M12 17h.01M10.3 3.9L2 18a2 2 0 001.7 3h16.6a2 2 0 001.7-3L13.7 3.9a2 2 0 00-3.4 0z" />
            </svg>
            <span>{autoUpdateNotice}</span>
          </div>
        )}

        {/* per-sub「经代理更新」：全局策略 follow 时可设；proxy/direct 被全局覆盖 → 置灰并提示（对齐 上游）。 */}
        <div className="fld swt-row" style={{ marginTop: 14 }}>
          <div className="swt-tx">
            <span className="swt-label">
              <b>{t('sub.viaProxy')}</b>
              <InfoIcon
                tip={proxyPolicy === 'proxy'
                  ? t('sub.viaProxyOverrideProxy')
                  : proxyPolicy === 'direct'
                    ? t('sub.viaProxyOverrideDirect')
                    : t('sub.viaProxyHint')}
              />
            </span>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={viaProxy}
            aria-label={t('sub.viaProxy')}
            className={`swt${viaProxy ? ' on' : ''}`}
            disabled={proxyOverridden}
            onClick={() => {
              setViaProxy((v) => !v);
              touch();
            }}
          />
        </div>

        <div className="fld" style={{ marginTop: 14 }}>
          <div className="fld-l fld-l-info">
            <span>{t('sub.bindInterface')}</span>
            <InfoIcon tip={t('sub.bindInterfaceHint')} />
          </div>
          <Csel
            id="sub-bind-interface"
            ariaLabel={t('sub.bindInterface')}
            value={proxyBindInterface}
            onChange={(value) => {
              setProxyBindInterface(value);
              touch();
            }}
            options={interfaceOptions}
            disabled={interfaces.loading && interfaces.items.length === 0}
          />
          {interfaces.failed && <div className="err-line">{t('settings.network.interfaceListFailed')}</div>}
        </div>

        {/* 周期测速：每订阅一个开关，周期输入框跟着它。全局总开关关着时开关照常可拨、照常保存，
            只是多一行说明与就地打开全局开关的按钮。 */}
        <div className="fld swt-row" style={{ marginTop: 14 }}>
          <div className="swt-tx">
            <span className="swt-label">
              <b>{t('sub.periodicSpeedTest')}</b>
              <InfoIcon tip={t('sub.periodicSpeedTestHint')} />
            </span>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={periodic.checked}
            aria-label={t('sub.periodicSpeedTest')}
            className={`swt${periodic.checked ? ' on' : ''}`}
            onClick={() => {
              periodic.toggle();
              touch();
            }}
          />
        </div>
        {periodic.showGlobalOff && (
          <PeriodicGlobalOffHint busy={periodic.enablingGlobal} onEnable={periodic.enableGlobal} />
        )}
        {periodic.checked && (
          <div className="fld" style={{ marginTop: 14 }}>
            <label className="fld-l fld-l-info" htmlFor="sub-speed-interval">
              <span>{t('sub.speedTestInterval')}</span>
              <span className="fld-opt"> {t('common.optional')}</span>
              <InfoIcon tip={intervalRange ? `${intervalRange} ${t('sub.speedTestIntervalHint')}` : t('sub.speedTestIntervalHint')} />
            </label>
            <input
              id="sub-speed-interval"
              className="input"
              inputMode="numeric"
              value={periodic.interval}
              aria-invalid={periodic.intervalInvalid || undefined}
              onChange={(e) => {
                periodic.setInterval(e.target.value);
                touch();
              }}
              placeholder={periodic.limits ? String(periodic.limits.intervalMinutesDefault) : undefined}
            />
            {periodic.intervalInvalid && (
              <div className="err-line">{intervalRange ?? t('sub.speedTestIntervalInvalid')}</div>
            )}
          </div>
        )}
      </Fold>

      {previewMsg && (
        previewMsg.ok ? <div className="mesh-success">
              <svg viewBox="0 0 24 24" width={18} fill="none" stroke="currentColor" strokeWidth={2.6} style={{ color: 'hsl(var(--ok))' }}>
                <path d="M20 6L9 17l-5-5" />
              </svg>
              <div><b>{previewMsg.text}</b></div>
        </div> : <FeedbackNotice title={t('sub.previewFail')} detail={previewMsg.text} />
      )}
    </Modal>
  );
}

export function SubDialog({
  instanceId,
  subId,
  focus,
  onAdded,
}: {
  instanceId: string;
  subId?: string;
  focus?: 'name' | 'url';
  onAdded?: (subId: string) => void;
}) {
  const config = useEffectiveConfig();
  const base = subId ? config?.subscriptions?.find((s) => s.id === subId) : undefined;
  // R1：key 绑 subId + focus —— 切换编辑目标或聚焦落点 = 重挂 = 同步重新初始化（autoFocus 仅挂载生效，
  // 不进 key 的话「重命名」开着时再点「编辑 URL」不会重新聚焦）。
  return (
    <SubForm key={`${subId ?? 'new'}:${focus ?? ''}`} instanceId={instanceId} base={base} focus={focus} onAdded={onAdded} />
  );
}

export default SubDialog;
