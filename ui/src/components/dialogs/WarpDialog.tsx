/**
 * WarpDialog —— Cloudflare WARP 接入/编辑弹窗（原型 #warp-dialog :2867，warpSetMode :4974）。
 *
 * **单例槽**：WARP 至多一个节点（`domain/warp.ts#findWarpNode`）。两提交路径共用一个弹窗：
 *  - **注册态**（edit 假）：`api.server.registerWarp(license?)`（REAL：X25519 keypair + Cloudflare 匿名注册）
 *    → 拿 `WarpWireGuardDraft` 草稿 → 用名称与少量高级项覆盖后 `api.server.add` 落为 WireGuard 节点
 *    （registerWarp 本身只返草稿不落盘，见 warp.rs / warp.ts 头注释 + server.rs:320）。
 *  - **编辑态**（edit 真）：预填现有 WARP 节点；WARP+ 许可经 `api.server.applyWarpLicense`（REAL，原地升级免重建），
 *    普通名称与高级参数改动沿用节点配置保存路径。
 *
 * 名称/许可保持连续任务流，低频 WireGuard 参数只放一个高级折叠区，不为内部字段强造分组。
 * 参数继续走 D2 FieldSpec 表 + FieldRenderer（§1.4 多字段驱动，复用节点表单同一渲染器）。
 * R1：`key` 绑编辑目标 id（见导出包装）+ useState 同步初始化。
 */

import { configWriteFeedback } from '@/store/config-write-feedback';
import { useCallback, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from '@/lib/error-handler';
import { getEffectiveConfig, useAppStore, useEffectiveServers } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { useStagingActive } from '@/store/use-staging-active';
import { editRoute, splitStagedOnly, stagedOnlyIds } from '@/lib/staged-config';
import { api } from '@/ipc';
import type { ServerConfig, WireGuardSettings } from '@/contracts/types';
import { findWarpNode } from '@/domain/warp';
import { registerWarpIfSlotFree } from '@/domain/mesh-singleton-guard';
import { Modal } from './Modal';
import {
  FormSection,
  type FormValue,
  type FormValues,
  type SelectOption,
} from './FieldSpec';
import { applyDetour, endpointDetourOptions, DETOUR_NONE } from './detour-options';
import {
  WARP_DEFAULT_NAME,
  planWarpSubmit,
  warpAdvancedSpec,
  warpDraftFromNode,
  type WarpPlan,
} from './warp-spec';
// 表单 → WireGuardSettings 的整段接线共用 `wg-logic.ts`；WARP 内部的路由/接入模式也在提交边界收口，
// 不能只靠「界面没展示」来假定旧配置里不存在。
import { buildWarpSettings, workersInputInvalid } from './wg-logic';
import { applyOnDemand } from './on-demand-field';
import { useDialogStore } from './dialog-store';
import { InfoIcon } from '@/components/InfoIcon';
import { buildNetworkInterfaceChoices, useNetworkInterfaces } from '@/hooks/use-network-interfaces';
import { abandonWarpRegistration, executeWarpRegistration, type WarpRegistrationSession } from './warp-registration';

function WarpIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
      <circle cx="12" cy="12" r="9" />
      <path d="M3 12h18M12 3a14 14 0 000 18M12 3a14 14 0 010 18" />
    </svg>
  );
}

/* 字段表 / 端点解析 / 提交前校验住在 `./warp-spec`（零 React，两个客户端共用；见那份文件头注）。
   桌面「多 VPN 兼容」批新加的 `ON_DEMAND_FIELD` 与草稿里的 `onDemand` 初值已随表搬进那份文件。 */
interface WarpFormProps {
  instanceId: string;
  editNode?: ServerConfig;
  servers: ServerConfig[];
}

function WarpForm({ instanceId, editNode, servers }: WarpFormProps) {
  const { t } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((state) => state.closeInstance);
  const close = useCallback(() => closeInstance(instanceId), [closeInstance, instanceId]);
  const loadConfig = useAppStore((s) => s.loadConfig);
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);
  const stagedEntries = useStagedConfigStore((s) => s.entries);
  /** staged-only 差集的两个入参（展示面 effective + 操作面磁盘镜像），判据与节点卡同一函数。 */
  const diskServers = useAppStore((s) => s.servers);
  const stagedOnly = useMemo(() => stagedOnlyIds(servers, diskServers), [servers, diskServers]);
  const isEdit = editNode != null;
  const pendingRemoval = !findWarpNode(servers) && !!findWarpNode(diskServers);
  const interfaces = useNetworkInterfaces();

  // 前置代理候选。此前是「除自身外的全部节点」—— 其中的 WG/TS 节点在生成侧会被
  // `is_mesh_protocol` 那一支直接丢弃（选了等于没选）。收口到与 `WgDialog` /
  // `TsSettingsDialog` 同一个函数，排除判据一处定义、三处生效。
  const detourOpts = endpointDetourOptions(servers, editNode?.id, t('node.detourDirect'));

  // R1 同步初始化。默认名与草稿缺省都取自 `warp-spec`（两端共用，不在这里再写一份）。
  const [name, setName] = useState(editNode?.name ?? WARP_DEFAULT_NAME);
  const [plan, setPlan] = useState<WarpPlan>('free');
  const [license, setLicense] = useState('');
  const [draft, setDraft] = useState<FormValues>(() => warpDraftFromNode(editNode));
  const interfaceOpts: SelectOption[] = buildNetworkInterfaceChoices(
    interfaces.items,
    typeof draft.bindInterface === 'string' ? draft.bindInterface : '',
    {
      defaultLabel: t('node.bindInterfaceInherit'),
      unavailable: (value) => t('settings.network.interfaceUnavailable', { name: value }),
      down: t('settings.network.interfaceDown'),
    },
  ).map(({ value, label, disabled }) => [value, label, disabled]);
  const spec = warpAdvancedSpec(detourOpts, t('warp.endpointAuto'), interfaceOpts);

  const [errName, setErrName] = useState(false);
  const [errLicense, setErrLicense] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [done, setDone] = useState(false);
  const [dirty, setDirty] = useState(false);
  const registration = useRef<WarpRegistrationSession>({});

  const setField = (k: string, v: FormValue) => {
    setDraft((d) => ({ ...d, [k]: v }));
    setDirty(true);
  };
  const requestClose = () => {
    if (submitting) return;
    if ((!dirty && !registration.current.draft) || done || registration.current.saved) {
      close();
      return;
    }
    const discardMessage = registration.current.draft ? 'warp.discardRegisteredMsg' : 'warp.discardMsg';
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('warp.discardTitle'),
        message: (t) => t(discardMessage),
        confirmLabel: (t) => t('warp.discard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          void abandonWarpRegistration(registration.current, (deviceId, token) => api.server.deregisterWarp(deviceId, token))
            .catch(() => toast.error(t('warp.deregisterQueueFailed')));
          close();
        },
      },
    });
  };

  // 表单值 → WireGuardSettings 覆盖片段（注册草稿/编辑基础之上叠加）。实现在 `wg-logic.ts`：
  // 与 WG 那条同名否决并排放，且作为纯函数可被 `wg-logic.test.ts` 直接上牙。
  const settingsOverride = (base: Partial<WireGuardSettings>): WireGuardSettings =>
    buildWarpSettings(base, draft);

  const currentDetour = typeof draft.detour === 'string' ? draft.detour : DETOUR_NONE;

  const doRegister = async (endpointOverride: { host: string; port: number } | null) => {
    // 单例闸**前置到 CF 请求之前**：registerWarp 在 Cloudflare 侧真建一台匿名设备（远端副作用、
    // 本地拦不回来）。接入区卡片只在「打开弹窗那一刻」无 WARP 时才给入口，弹窗停留期间槽位可能被
    // 克隆/导入/WgDialog 抢走 —— 那时先打请求再拦 = 白烧一台孤儿设备。闸不过：toast + 返回 null，零请求。
    return executeWarpRegistration(registration.current, {
      register: () => registerWarpIfSlotFree(
        async () => (await api.config.get()).servers,
        () => getEffectiveConfig()?.servers ?? null,
        t,
        () => api.server.registerWarp(plan === 'plus' ? license.trim() : undefined),
      ),
      mintId: () => crypto.randomUUID(),
      build: (draftResp, id) => {
        const settings = settingsOverride({
          privateKey: draftResp.privateKey,
          localAddress: draftResp.localAddress,
          peerPublicKey: draftResp.peerPublicKey,
          reserved: draftResp.reserved,
          warpDevice: draftResp.warpDevice,
        });
        const server: ServerConfig = {
          id,
          name: name.trim(),
          protocol: 'wireguard',
          address: endpointOverride?.host ?? draftResp.address,
          port: endpointOverride?.port ?? draftResp.port,
          wireguardSettings: settings,
        };
        applyDetour(server, currentDetour);
        applyOnDemand(server, draft.onDemand);
        const bindInterface = String(draft.bindInterface ?? '').trim();
        if (bindInterface) server.bindInterface = bindInterface;
        return server;
      },
      save: (server) => api.server.add(server),
      refresh: () => loadConfig(true),
      readback: async () => (await api.config.get()).servers ?? [],
    });
  };

  const doEdit = async (ep: { host: string; port: number }) => {
    if (!editNode) return;
    const upgradeLicense = plan === 'plus' ? license.trim() : '';
    // 远端许可证升级保持独立调用，普通节点编辑使用共享配置保存。
    const route = upgradeLicense ? 'direct' : editRoute('servers', stagingEnabled);
    if (route === 'direct' && splitStagedOnly(
      'warp.edit', [editNode.id], stagedOnly, stagedEntries, 'servers',
    ).blocked.length > 0) {
      toast.info(t('home.stagedOnlyBlocked'));
      return;
    }
    if (upgradeLicense) {
      const r = await api.server.applyWarpLicense(editNode.id, upgradeLicense);
      if (!r.ok) {
        toast.error(t(r.error === 'no-credentials' ? 'warp.errNoCreds' : 'warp.errLicense'));
        return;
      }
    }
    const settings = settingsOverride(editNode.wireguardSettings ?? {});
    const server: ServerConfig = {
      ...editNode,
      name: name.trim(),
      address: ep.host,
      port: ep.port,
      wireguardSettings: settings,
    };
    applyDetour(server, currentDetour);
    applyOnDemand(server, draft.onDemand);
    const bindInterface = String(draft.bindInterface ?? '').trim();
    if (bindInterface) server.bindInterface = bindInterface;
    else delete server.bindInterface;
    if (route === 'staged') {
      const label = `${t('warp.editTitle')} ${server.name}`;
      const result = await submitEdit({
        id: `server:${server.id}`,
        kind: 'server',
        label,
        entityPath: ['servers', server.id],
        nextValue: server,
      });
      if (result !== 'ignored') close();
      return;
    }
    const canAnnounce = configWriteFeedback();
    await api.server.update(server);
    void loadConfig(true);
    close();
    if (canAnnounce()) toast.success(t('common.savedNamedValue', { action: t('warp.editTitle'), name: server.name }));
  };

  const handleSubmit = async () => {
    if (submitting || pendingRemoval) return;
    if (done) {
      close();
      return;
    }
    /* 三档拒绝走**共用**判据 `planWarpSubmit`（`warp-spec.ts`），移动端消费的是同一个函数 ——
       两端各写一份 `if` 必然在某天对同一份输入给出不同结论。 */
    const plan_ = planWarpSubmit({
      name,
      plan,
      license,
      endpointRaw: String(draft.endpoint ?? ''),
      isEdit,
    });
    if (plan_.reject === 'name') {
      setErrName(true);
      return;
    }
    if (plan_.reject === 'license') {
      setErrLicense(true);
      return;
    }
    // M6：端点解析失败必须内联报错并保持弹窗打开，不得静默回退旧地址后假装提交成功。
    if (plan_.reject === 'endpoint') {
      toast.error(t('warp.errEndpoint'));
      return;
    }
    if (workersInputInvalid(draft.workers)) {
      toast.error(t('wg.errWorkers'));
      return;
    }
    const ep = plan_.endpoint;
    setSubmitting(true);
    try {
      if (isEdit) {
        await doEdit(ep!);
      } else {
        const registered = await doRegister(ep);
        if (registered) {
          setDone(true);
        }
      }
    } catch (e) {
      console.error('[WarpDialog] save failed:', e);
      toast.error(t('common.saveFailed'));
    } finally {
      setSubmitting(false);
    }
  };

  const primaryLabel = done
    ? t('common.done')
    : isEdit
      ? t('common.save')
      : t('warp.register');

  return (
    <Modal
      titleId="warp-dlg-title"
      title={isEdit || pendingRemoval ? t('warp.editTitle') : t('warp.addTitle')}
      titleHelp={!isEdit && !pendingRemoval && !done && (
        <InfoIcon tip={t('warp.note')} triggerLabel={t('common.viewDetails', { title: t('warp.addTitle') })} />
      )}
      onClose={requestClose}
      closeDisabled={submitting}
      icon={<WarpIcon />}
      className="entry-form-dlg"
      footer={
        <>
          <button type="button" className="btn ghost" disabled={submitting} onClick={requestClose}>
            {t('common.cancel')}
          </button>
          {!pendingRemoval && <button type="button" className="btn flow" onClick={() => void handleSubmit()} disabled={submitting}>
            {submitting && <span className="spinner spin-inline" style={{ marginRight: 6 }} />}
            {primaryLabel}
          </button>}
        </>
      }
    >
      {pendingRemoval ? <p role="status">{t('home.stagedOnlyBlocked')}</p> : !done && (
        <>
          {registration.current.server && <p className="card-sub">{t('warp.registeredLocked')}</p>}
          <fieldset disabled={submitting || !!registration.current.server} style={{ border: 0, padding: 0, margin: 0, minWidth: 0 }}>
          <div className="fld">
            <label className="fld-l" htmlFor="warp-name">
              {t('warp.name')}
            </label>
            <input
              id="warp-name"
              className="input"
              value={name}
              onChange={(e) => {
                setName(e.target.value);
                setErrName(false);
                setDirty(true);
              }}
            />
            {errName && <div className="err-line">{t('warp.errName')}</div>}
          </div>

          <div className="fld">
            <label className="fld-l">{t('warp.plan')}</label>
            <div className="seg2" role="group" aria-label={t('warp.plan')}>
              <button
                type="button"
                className={plan === 'free' ? 'on' : ''}
                onClick={() => {
                  setPlan('free');
                  setErrLicense(false);
                  setDirty(true);
                }}
              >
                {t('warp.planFree')}
              </button>
              <button
                type="button"
                className={plan === 'plus' ? 'on' : ''}
                onClick={() => {
                  setPlan('plus');
                  setDirty(true);
                }}
              >
                WARP+
              </button>
            </div>
          </div>

          {plan === 'plus' && (
            <div className="fld">
              <label className="fld-l fld-l-info" htmlFor="warp-license">
                <span>{t('warp.licenseLabel')}</span>
                <InfoIcon tip={t('warp.licenseHint')} />
              </label>
              <input
                id="warp-license"
                className="input mono"
                value={license}
                onChange={(e) => {
                  setLicense(e.target.value);
                  setErrLicense(false);
                  setDirty(true);
                }}
                placeholder="xxxxxxxx-xxxxxxxx-xxxxxxxx"
              />
              {errLicense && <div className="err-line">{t('warp.errLicense2')}</div>}
            </div>
          )}
          <FormSection
            title={t('node.formGroup.advanced')}
            fields={spec}
            values={draft}
            onChange={setField}
            collapsible
          />

          </fieldset>
          {submitting && !isEdit && (
            <div className="ts-status">
              <span className="spinner spin-inline" />
              <span>{t('warp.registering')}</span>
            </div>
          )}
        </>
      )}

      {done && (
        <div className="mesh-success">
          <svg viewBox="0 0 24 24" width={18} fill="none" stroke="currentColor" strokeWidth={2.6} style={{ color: 'hsl(var(--ok))' }}>
            <path d="M20 6L9 17l-5-5" />
          </svg>
          <div>
            <b>{t('warp.doneTitle')}</b>
            <div className="card-sub" style={{ marginTop: 3 }}>
              {t('warp.doneSub')}
            </div>
          </div>
        </div>
      )}
    </Modal>
  );
}

export function WarpDialog({ instanceId, edit }: { instanceId: string; edit?: boolean }) {
  // 展示面：编辑基准 + WARP 单例槽判据（含暂存节点更保守：暂存里已有 WARP 时不再发远端注册）。
  const servers = useEffectiveServers();
  const editNode = edit ? findWarpNode(servers) : undefined;
  // R1：key 绑「edit + 目标节点 id」—— 注册态↔编辑态切换重挂重init。
  return <WarpForm instanceId={instanceId} key={editNode?.id ?? (edit ? 'edit' : 'new')} editNode={editNode} servers={servers} />;
}

export default WarpDialog;
