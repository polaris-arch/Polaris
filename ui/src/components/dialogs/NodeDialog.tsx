import { configWriteFeedback } from '@/store/config-write-feedback';
import { visionTransportReason } from '@/domain/node-compatibility';
import { useInputRequest } from '@/hooks/use-input-request';
import { realityUtlsError } from '@/domain/utls';
/**
 * NodeDialog —— 节点添加/编辑弹窗（8 协议动态表单，原型 #node-dialog :2513-2547）。
 *
 * 数据驱动：ND_SPEC（node-spec.ts）+ FieldRenderer（FieldSpec.tsx）+ protoCodec 对称层（proto-codec.ts）。
 *
 * 淬火（polaris-node-form-hardening-requirements.md，逐条结构化）：
 *  - **R1 reset-race 根因整类消失**：无 radix/RHF。外层按 `key={serverId ?? 'new'}` 重挂内层 <NodeForm>——
 *    编辑另一节点 = 重新挂载；表单 state 用 `useState(初始化器)` **同步初始化**（挂载即带正确值），
 *    **代码库中不存在「挂载后 reset()」路径**。Csel 受控无懒挂 Portal，不产生伪 change。
 *  - **R2**：所有 number 走 FieldRenderer 单点分支；port 走同一 `parseNumberField`（空→undefined 非 0）。
 *  - **R3/R4**：fromConfig 边界归一（大小写/别名），见 proto-codec.ts。
 *  - **R5**：toConfig 以 base 起底保全非模型字段；对称性 + 往返单测见 proto-codec.test.ts。
 *
 * props 签名由 stub 冻结：`NodeDialog({ serverId })`（undefined=新增，defined=按 id 取 ServerConfig 预填）。
 * 提交走真后端：新增 `api.server.add` / 编辑 `api.server.update`（src-tauri/src/commands/server.rs）。
 *
 * **配置暂存灰度入口（P3）**：`handleSubmit` 里经 `editRoute('servers', …)` 分流——总开关开且未命中
 * 豁免/绕过时，交共享配置事务处理；否则走直落盘腿。
 * 开关默认关，故当前行为与接入前逐字节相同。判定只此一处，不得在别处再写第二个 if。
 * 脏态取消 → 嵌套 confirm（放弃更改，复用 D1 ConfirmDialog）。
 */

import { useContext, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from '@/lib/error-handler';
import { getEffectiveConfig, useAppStore, useEffectiveConfig, useEffectiveServers } from '@/store/app-store';
import { desktopTakeoverMode } from '@/domain/endpoint-routes';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { useStagingActive } from '@/store/use-staging-active';
import { configCanonicalText, editRoute } from '@/lib/staged-config';
import { api, IpcError } from '@/ipc';
import type { MeshInboundPolicy, ServerConfig } from '@/contracts/types';
import { Modal, ModalContext } from './Modal';
import { Csel, type CselGroup, type CselOption } from './Csel';
import { useDialogStore, type NodeAdded } from './dialog-store';
import {
  FormFields,
  FormSection,
  FormTabs,
  toCselOptions,
  parseNumberField,
  draftFromSpecs,
  type FormValue,
  type FormValues,
} from './FieldSpec';
import {
  PROTO_GROUP_ORDER,
  PROTO_OPTIONS,
  isMeshTunnelNodeProtocol,
  meshTunnelNodeProtocols,
  nodeFieldGroup,
  nodeFormGroups,
  nodeFormUsesTabs,
  protosInGroup,
  defaultPortPlaceholder,
  allFields,
  describeProbeResult,
  type NodeProto,
  type NodeFieldGroupId,
  type ProbeDisplay,
} from './node-spec';
import { protoCodec, ProtoCodecError } from './proto-codec';
import { blockedByMeshSingleton } from '@/domain/mesh-singleton-guard';
import { isAddresslessProtocol, tailcatSettingsError } from '@/domain/server-completeness';
import { INVALID_NODE_REASON_KEY } from '@/domain/invalid-node-reason';
import { desktopMeshFields, desktopSystemInterfaceRequested, meshTunnelDraftError, nodeFormPort } from './mesh-form-layout';
import { shellPlatformFromDataOs } from '@/components/screens/settings/settings-logic';
import { applyDetour, detourDraftValue, endpointDetourOptions } from './detour-options';
import { InfoIcon } from '@/components/InfoIcon';
import { buildNetworkInterfaceChoices, useNetworkInterfaces } from '@/hooks/use-network-interfaces';
import { MeshInboundPolicyEditor, applyMeshInboundPolicy, meshInboundPolicyError, normalizeMeshInboundPolicy } from './MeshInboundPolicyEditor';

const NODE_PROTOS = new Set<string>(PROTO_OPTIONS.map(([p]) => p));
function isNodeProto(p: string): p is NodeProto {
  return NODE_PROTOS.has(p);
}

function NodeIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
      <rect x="3" y="4" width="18" height="7" rx="1.5" />
      <rect x="3" y="13" width="18" height="7" rx="1.5" />
      <path d="M7 7.5h.01M7 16.5h.01" />
    </svg>
  );
}

/** Own keyboard Escape before the browser's possibly non-cancelable dialog cancel. */
function NodeEscapeGuard({ instanceId, busy, onClose }: {
  instanceId: string;
  busy: boolean;
  onClose: () => void;
}) {
  const anchor = useRef<HTMLSpanElement>(null);
  const modal = useContext(ModalContext);
  useLayoutEffect(() => {
    const dialog = anchor.current?.closest('dialog');
    if (!dialog || !modal) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing
        || event.keyCode === 229 || !dialog.open) return;
      const { stack } = useDialogStore.getState();
      if (stack[stack.length - 1]?.instanceId !== instanceId) return;
      event.preventDefault();
      if (event.repeat) return;
      const closeSelect = modal.cselCloseRef.current;
      if (closeSelect) closeSelect();
      else if (!busy) onClose();
    };
    dialog.addEventListener('keydown', onKeyDown);
    return () => dialog.removeEventListener('keydown', onKeyDown);
  }, [instanceId, busy, onClose, modal]);
  return <span ref={anchor} hidden />;
}

interface NodeFormProps {
  instanceId: string;
  base?: ServerConfig;
  serverId?: string;
  servers: ServerConfig[];
  initialProto?: NodeProto;
  onAdded?: NodeAdded;
}

function NodeForm({ instanceId, base, serverId, servers, initialProto, onAdded }: NodeFormProps) {
  const { t } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((s) => s.closeInstance);
  const loadConfig = useAppStore((s) => s.loadConfig);
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);
  const isEdit = serverId !== undefined;
  const [openedWith] = useState(base);

  // 同步初始化（R1）：挂载即带正确值，绝不挂载后 reset。
  const initProto: NodeProto =
    base && isNodeProto(base.protocol) ? base.protocol : initialProto ?? 'vless';
  const [proto, setProto] = useState<NodeProto>(initProto);
  const [name, setName] = useState(base?.name ?? '');
  const [address, setAddress] = useState(base?.address ?? '');
  const [portInput, setPortInput] = useState(initProto === 'ikev2-client' && base?.port === 0 ? undefined : base?.port?.toString());
  const portStr = portInput ?? (proto === 'ikev2-client' ? '' : '443');
  const [detour, setDetour] = useState(detourDraftValue(base));
  const [bindInterface, setBindInterface] = useState(base?.bindInterface ?? '');
  const config = useEffectiveConfig((value) => value);
  const proxyModeType = useAppStore((s) => desktopTakeoverMode(s.proxyStatus, s.config?.proxyModeType));
  const interfaces = useNetworkInterfaces();
  const [draft, setDraft] = useState<FormValues>(() =>
    base && isNodeProto(base.protocol)
      ? protoCodec[base.protocol].fromConfig(base)
      : draftFromSpecs(allFields(initProto)),
  );
  const [meshPolicy, setMeshPolicy] = useState<MeshInboundPolicy | undefined>(base?.meshInboundPolicy);

  const [dirty, setDirty] = useState(false);
  const [errName, setErrName] = useState(false);
  const [errAddr, setErrAddr] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [formTab, setFormTab] = useState('connection');
  const [revealGroup, setRevealGroup] = useState<NodeFieldGroupId | null>(null);

  // C10：custom 协议内核兼容性 probe（`kernel:probeOutbound`）——套 `SubDialog.previewing`/
  // `previewMsg` 同一形态，非本弹窗首创。`probeResult` 只在协议为 custom 时被读，但状态放这里
  // （而非拆子组件）与本文件其余「协议特定但状态挂在 NodeForm 顶层」的既有写法（如 `detour`）一致。
  const [probing, setProbing] = useState(false);
  const [probeResult, setProbeResult] = useState<ProbeDisplay | null>(null);
  const probeInput = JSON.stringify([proto, draft.outbound, draft.isEndpoint === true]);
  const beginProbe = useInputRequest(probeInput);
  useEffect(() => { setProbeResult(null); setProbing(false); }, [probeInput]);
  // Tailcat 客户端公钥（D5）：只是展示态，由后端从私钥推导；私钥一改就作废，不落盘、不进日志。
  const [tcPublicKey, setTcPublicKey] = useState('');
  const [tcKeyBusy, setTcKeyBusy] = useState(false);
  const keyRevision = useRef(0);
  useEffect(() => () => { keyRevision.current += 1; }, []);

  const setField = (k: string, v: FormValue) => {
    keyRevision.current += 1;
    setTcKeyBusy(false);
    setDraft((d) => ({ ...d, [k]: v }));
    setDirty(true);
    if (revealGroup) setRevealGroup(null);
    // 编辑过 JSON 后，上一次探测结果已经对不上新文本——清掉比留着一条可能早已过期的「支持/不支持」
    // 更诚实。只在 outbound 字段上生效：其它协议的字段编辑与 probe 结果无关。
    if (k === 'outbound') setProbeResult(null);
    if (k === 'privateKey') setTcPublicKey('');
  };

  const changeProto = (next: NodeProto) => {
    keyRevision.current += 1;
    setTcKeyBusy(false);
    setProto(next);
    if ((proto === 'ikev2-client' || next === 'ikev2-client') && portInput?.trim() === '') setPortInput(undefined);
    setMeshPolicy(undefined);
    // 换协议：公共字段（名/址/端口/detour）保留在各自 state；协议特定字段重置为新协议默认。
    setDraft(draftFromSpecs(allFields(next)));
    setDirty(true);
    setProbeResult(null); // 换出 custom 协议后旧探测结果同样失效。
    setTcPublicKey('');
    setFormTab('connection');
    setRevealGroup(null);
  };

  /**
   * 测内核兼容性：JSON 语法先在本地校验（invoke 前置守卫——非法 JSON 传不过 `serde_json::Value`
   * 反序列化，与其让 Tauri 底层抛一个用户看不懂的 IPC 反序列化错误，不如本地先拦、给一句能懂的提示）；
   * 语法过了才真调后端 `sing-box check`。结果统一经 [`describeProbeResult`] 映射成展示态。
   */
  const runCompatProbe = async () => {
    const isCurrent = beginProbe();
    const raw = typeof draft.outbound === 'string' ? draft.outbound : '';
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      setProbeResult({ kind: 'invalidJson' });
      return;
    }
    setProbing(true);
    setProbeResult(null);
    try {
      const r = await api.proxy.probeOutbound(parsed, draft.isEndpoint === true);
      if (!isCurrent()) return;
      if (!r.ok && !r.indeterminate) {
        console.error(
          '[NodeDialog] custom outbound compatibility rejected:',
          r.errorPath ?? 'unclassified',
        );
      }
      setProbeResult(describeProbeResult(r));
    } catch (e) {
      if (!isCurrent()) return;
      // IPC 本身失败不是内核给出的兼容性判定；诊断只进日志，弹窗走稳定本地化兜底。
      console.error('[NodeDialog] custom outbound probe failed:', e);
      setProbeResult({
        kind: 'indeterminate',
      });
    } finally {
      if (isCurrent()) setProbing(false);
    }
  };

  /**
   * Tailcat 客户端密钥（D5）：私钥空 ⇒ 后端生成新密钥对并回填私钥；私钥已填 ⇒ 只推导公钥给用户交给服务端。
   * 公钥推导走后端（`runtime/x25519.rs`，与 sing-box 同一算法、逐字节对拍），前端不复刻 X25519。
   * 失败只记不含密钥的 IPC 错误（后端文案不回显输入）。
   */
  const runTailcatKeypair = async () => {
    const current = typeof draft.privateKey === 'string' ? draft.privateKey.trim() : '';
    const revision = ++keyRevision.current;
    setTcKeyBusy(true);
    try {
      const r = await api.server.tailcatKeypair(current || undefined);
      if (keyRevision.current !== revision) return;
      if (!current) {
        setDraft((value) => ({ ...value, privateKey: r.privateKey }));
        setDirty(true);
      }
      setTcPublicKey(r.publicKey);
    } catch (e) {
      if (keyRevision.current === revision) toast.error(t('node.tcKeyFailed'), e instanceof Error ? e.message : undefined);
    } finally {
      if (keyRevision.current === revision) setTcKeyBusy(false);
    }
  };

  // 普通代理与组网隧道是两套互斥入口。编辑时也沿用节点所属入口，不再把 OpenConnect/OpenVPN
  // 混回普通协议分类。
  const protoLabel = new Map<string, string>(PROTO_OPTIONS.map(([v, l]) => [v, l]));
  const meshTunnelForm = isMeshTunnelNodeProtocol(initProto);
  const protoGroups: CselGroup[] = meshTunnelForm
    ? [{
        label: t('meshJoin.tunnels'),
        options: meshTunnelNodeProtocols().map((v) => ({ value: v, label: protoLabel.get(v) ?? v })),
      }]
    : PROTO_GROUP_ORDER.map((g) => ({
        label: t(`node.protoGroup.${g}`),
        options: protosInGroup(g).map((v) => ({ value: v, label: protoLabel.get(v) ?? v })),
      })).filter((g) => g.options.length > 0);

  const detourOpts = toCselOptions(
    endpointDetourOptions(servers, base?.id, t('node.detourDirect'), base?.detour),
    detour,
  );

  const requestClose = () => {
    if (!dirty) {
      closeInstance(instanceId);
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('node.discardTitle'),
        message: (t) => t('node.discardMsg'),
        confirmLabel: (t) => t('node.discard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          closeInstance(instanceId);
        },
      },
    });
  };

  const handleSubmit = async () => {
    if (isEdit) {
      const current = getEffectiveConfig()?.servers.find((node) => node.id === serverId);
      const saved = useStagedConfigStore.getState().latestSavedConfig;
      const savedNode = saved?.servers.find((node) => node.id === serverId);
      const opened = configCanonicalText(openedWith);
      if (!openedWith || configCanonicalText(current) !== opened
          || (stagingEnabled && saved && configCanonicalText(savedNode) !== opened)) {
        toast.warning(t('home.stagedConflictTitle'), { description: t('home.pendingHotConflict') });
        return;
      }
    }
    const nameEmpty = !name.trim();
    const port = nodeFormPort(proto, portStr, draft);
    // 无地址协议（Tor / Tailcat，D8）不收地址行，也就不校验它；落盘写空地址 + 0 端口（同 TS 登录建节点）。
    const addressless = isAddresslessProtocol(proto);
    const addrEmpty = !addressless && (!address.trim() || port === undefined);
    setErrName(nameEmpty);
    setErrAddr(addrEmpty);
    if (nameEmpty || addrEmpty) return;

    // 把用户带到出错分组：页签协议切页（basic/transport 合成「连接」页），单页协议展开对应折叠段。
    const revealFormGroup = (group: NodeFieldGroupId) => {
      if (nodeFormUsesTabs(proto)) {
        setFormTab(group === 'basic' || group === 'transport' ? 'connection' : group);
      } else {
        setRevealGroup(group);
      }
    };

    const meshError = meshTunnelDraftError(proto, draft);
    if (meshError) {
      revealFormGroup(meshError.group);
      toast.error(
        meshError.key === 'json'
          ? t('node.meshTunnelJsonInvalid')
          : t('node.meshTunnelRequired')
      );
      return;
    }
    const policy = normalizeMeshInboundPolicy(meshPolicy);
    const policyError = isMeshTunnelNodeProtocol(proto) ? meshInboundPolicyError(policy, proto, [], systemInterface) : null;
    if (policyError) {
      revealFormGroup('routing');
      toast.error(t(policyError));
      return;
    }

    setSubmitting(true);
    try {
      const meta: ServerConfig = {
        id: base?.id ?? '',
        name: name.trim(),
        protocol: proto,
        address: addressless ? '' : address.trim(),
        port: addressless ? 0 : (port as number),
      };
      if (detour) meta.detour = detour;
      if (!base?.subscriptionId && bindInterface) meta.bindInterface = bindInterface;
      if (base) {
        meta.createdAt = base.createdAt;
        meta.subscriptionId = base.subscriptionId;
        meta.providerName = base.providerName;
      }
      // 同协议编辑 → base 起底保全非模型字段（R5）；改型/新增 → 干净 base 防旧协议残留。
      const codecBase =
        base && base.protocol === proto ? { ...base, ...meta } : meta;
      const full = protoCodec[proto].toConfig(draft, codecBase);
      const utlsError = realityUtlsError(full) ?? (visionTransportReason(full) ? 'nodes.invalidVisionTransport' : undefined);
      if (utlsError) {
        setFormTab('connection');
        toast.error(t('common.saveFailed'), t(utlsError));
        return;
      }

      if (isMeshTunnelNodeProtocol(proto)) applyMeshInboundPolicy(full, policy);
      if (base?.subscriptionId || !bindInterface) delete full.bindInterface;
      else full.bindInterface = bindInterface;
      applyDetour(full, detour);

      // Tailcat 的 key/DERP 形态门与生成侧、store 落盘门同一判据（`tailcatSettingsError` 镜像 Rust
      // `tailcat_emit_check`）。不在这里拦，节点会被 store 的 sanitize 静默丢掉 —— 用户看到的是「保存了但没了」。
      const tailcatReason = full.protocol === 'tailcat' ? tailcatSettingsError(full.tailcatSettings) : null;
      if (tailcatReason) {
        setFormTab('connection');
        toast.error(t('common.saveFailed'), t(INVALID_NODE_REASON_KEY[tailcatReason]));
        return;
      }

      // 组网单例硬闸门（与 WgDialog / ImportDialog / 克隆同一真值）。
      // **今天在本弹窗恒不命中**：`PROTO_OPTIONS`（node-spec.ts:36）不含 wireguard/tailscale，
      // 故 `full.protocol` 取不到这两个值。留着不是防御性冗余，而是把「凡直调 server:add 者皆过闸」
      // 这条不变量钉在**每一条**腿上——协议表增补一行就会让本腿变成活腿，届时没人会想起来补闸门。
      if (blockedByMeshSingleton(full, servers, t, base?.id)) return; // submitting 由下方 finally 复位

      // 配置暂存灰度入口（P3 只接这一个）。`editRoute` 是**唯一**闸门：总开关关 / W-0 豁免 /
      // W-1·2·3 绕过任一命中都返 'direct'，走下面那条与今天逐字节相同的直落盘腿。
      // 节点是实体边界最清晰的一族：表单提交的就是**整个** ServerConfig，天然满足重放所要求的
      // 「幂等整体替换」，不需要为暂存改造表单。
      if (editRoute('servers', stagingEnabled) === 'staged') {
        // 新增时前端自铸 id：后端 `ensure_server_id` 只在落盘那一刻补 id，而暂存条目现在就需要一个
        // 稳定的实体寻址键（同一节点重复编辑要覆盖同一条）。带 id 提交后端照收（`ensure_server_id`
        // 见 id 非空即放行）。
        const entityId = full.id !== '' ? full.id : crypto.randomUUID();
        const result = await submitEdit({
          id: `server:${entityId}`,
          kind: 'server',
          label: `${isEdit ? t('node.editTitle') : t('node.addTitle')} ${meta.name}`,
          entityPath: ['servers', entityId],
          nextValue: { ...full, id: entityId },
        });
        if (result === 'ignored') return;
        closeInstance(instanceId);
        if (!isEdit) onAdded?.(full.protocol);
        return;
      }

      const canAnnounce = configWriteFeedback();
      if (isEdit && base) {
        await api.server.update(full);
      } else {
        const { id: _id, ...rest } = full;
        await api.server.add(rest);
      }
      // 写后端即刷 store（同 WgDialog/TsSettingsDialog/SubDialog/WarpDialog）：store.servers 只由
      // loadConfig/saveConfig 写，不刷则节点网格、规则弹窗「目标出站」下拉、detour 下拉都看不到本次改动。
      await loadConfig(true);
      closeInstance(instanceId);
      if (!isEdit) onAdded?.(full.protocol);
      if (canAnnounce()) toast.success(t('common.savedNamedValue', { action: t(isEdit ? 'node.editTitle' : 'node.addTitle'), name: full.name }));
    } catch (e) {
      if (proto === 'ikev2-client') {
        console.error('[NodeDialog] IKEv2 save failed:', e instanceof ProtoCodecError || e instanceof IpcError ? e.code : 'unknown');
      } else {
        console.error('[NodeDialog] save failed:', e);
      }
      const codecGroup = e instanceof ProtoCodecError && e.field ? nodeFieldGroup(proto, e.field) : null;
      if (codecGroup) revealFormGroup(codecGroup);
      const detail = e instanceof ProtoCodecError
        ? t(`node.codecError.${e.code}`, e.code === 'customJsonInvalid' ? {} : { detail: e.detail ?? '' })
        : t('errors.operationFailed');
      toast.error(t('common.saveFailed'), detail);
    } finally {
      setSubmitting(false);
    }
  };

  const savedSystemInterface = openedWith?.protocol === proto
    && (proto === 'openconnect' ? openedWith.openconnectSettings?.system : openedWith.openvpnClientSettings?.system) === true;
  const groups = nodeFormGroups(proto).map(group => group.id === 'routing' ? {
    ...group,
    fields: desktopMeshFields(group.fields, shellPlatformFromDataOs(), proxyModeType, savedSystemInterface, 'sysIface'),
  } : group);
  const usesTabs = nodeFormUsesTabs(proto);
  const basicFields = groups.find((group) => group.id === 'basic')?.fields ?? [];
  const connectionFields = groups
    .filter((group) => group.id === 'basic' || group.id === 'transport')
    .flatMap((group) => group.fields);
  const routingFields = groups.find((group) => group.id === 'routing')?.fields ?? [];
  const systemInterface = desktopSystemInterfaceRequested(routingFields, proxyModeType, draft.sysIface === true, 'sysIface');
  const advancedFields = groups.find((group) => group.id === 'advanced')?.fields ?? [];
  const middleGroups = groups.filter((group) => group.id !== 'basic' && group.id !== 'advanced');
  const groupTitle = (group: NodeFieldGroupId) =>
    group === 'transport'
      ? t('node.formGroup.transport')
      : group === 'routing'
        ? t('node.formGroup.routing')
        : group === 'advanced'
          ? t('node.formGroup.advanced')
          : t('node.formGroup.basic');

  const detourField = (
    <div className="fld">
      <div className="fld-l fld-l-info">
        <span>{t('node.chainVia')}</span>
        <InfoIcon tip={proto === 'tailcat' ? t('node.tcChainHint') : t('node.chainHint')} />
      </div>
      <Csel
        id="nd-detour"
        ariaLabel={t('node.chainVia')}
        value={detour}
        onChange={(v) => {
          setDetour(v);
          setDirty(true);
        }}
        options={detourOpts}
      />
    </div>
  );
  const subscriptionInterface = base?.subscriptionId
    ? config?.subscriptions?.find((sub) => sub.id === base.subscriptionId)?.proxyBindInterface
      ?? config?.networkInterfaces?.proxy
      ?? ''
    : '';
  const effectiveInterfaceValue = base?.subscriptionId ? subscriptionInterface : bindInterface;
  const interfaceOptions: CselOption[] = buildNetworkInterfaceChoices(
    interfaces.items,
    effectiveInterfaceValue,
    {
      defaultLabel: base?.subscriptionId
        ? t('node.bindInterfaceInheritedAuto')
        : t('node.bindInterfaceInherit'),
      unavailable: (value) => t('settings.network.interfaceUnavailable', { name: value }),
      down: t('settings.network.interfaceDown'),
    },
  );
  const bindInterfaceField = (
    <div className="fld">
      <div className="fld-l fld-l-info">
        <span>{t('node.bindInterface')}</span>
        <InfoIcon tip={base?.subscriptionId ? t('node.bindInterfaceSubscriptionHint') : t('node.bindInterfaceHint')} />
      </div>
      <Csel
        id="nd-bind-interface"
        ariaLabel={t('node.bindInterface')}
        value={effectiveInterfaceValue}
        onChange={(value) => {
          setBindInterface(value);
          setDirty(true);
        }}
        options={interfaceOptions}
        disabled={!!base?.subscriptionId || (interfaces.loading && interfaces.items.length === 0)}
      />
      {interfaces.failed && <div className="err-line">{t('settings.network.interfaceListFailed')}</div>}
    </div>
  );

  const tailcatKeyField = proto === 'tailcat' ? (
    <div className="fld">
      <div className="fld-l fld-l-info">
        <span>{t('node.tcPublicKey')}</span>
        <InfoIcon tip={t('node.tcPublicKeyHint')} />
      </div>
      <div style={{ display: 'grid', gridTemplateColumns: '1fr auto', gap: 10 }}>
        <input
          className="input mono"
          readOnly
          value={tcPublicKey}
          aria-label={t('node.tcPublicKey')}
        />
        <button
          type="button"
          className="btn ghost sm"
          onClick={() => void runTailcatKeypair()}
          disabled={tcKeyBusy}
        >
          {typeof draft.privateKey === 'string' && draft.privateKey.trim()
            ? t('node.tcDerivePublic')
            : t('node.tcGenerate')}
        </button>
      </div>
    </div>
  ) : undefined;

  return (
    <Modal
      titleId="nd-title"
      title={
        isEdit
          ? t('node.editTitle')
          : initialProto
            ? t('meshJoin.title')
            : t('node.addTitle')
      }
      onClose={requestClose}
      closeDisabled={submitting}
      icon={<NodeIcon />}
      className="entry-form-dlg form-dialog-material"
      footer={
        <>
          <button type="button" className="btn ghost" onClick={requestClose} disabled={submitting}>
            {t('common.cancel')}
          </button>
          <button
            type="button"
            className="btn flow"
            onClick={() => void handleSubmit()}
            disabled={submitting}
          >
            {t('common.save')}
          </button>
        </>
      }
    >
      <NodeEscapeGuard instanceId={instanceId} busy={submitting} onClose={requestClose} />
      {/* 协议 */}
      <div className="fld">
        <div className="fld-l">
          {t('node.protocol')}
        </div>
        <Csel
          id="nd-proto"
          ariaLabel={t('node.protocol')}
          value={proto}
          onChange={(v) => changeProto(v as NodeProto)}
          options={protoGroups}
        />
      </div>

      {/* 备注名 */}
      <div className="fld">
        <label className="fld-l" htmlFor="nd-name">
          <span>{t('node.label')}</span> <span className="req-star">*</span>
        </label>
        <input
          id="nd-name"
          className="input"
          value={name}
          onChange={(e) => {
            setName(e.target.value);
            setDirty(true);
            setErrName(false);
          }}
          placeholder={t('node.labelPh')}
        />
        {errName && <div className="err-line">{t('node.errName')}</div>}
      </div>

      {/* 地址 / 端口（无地址协议不渲染，D8） */}
      {!isAddresslessProtocol(proto) && (
        <div className="fld">
          <label className="fld-l">
            <span>{t('node.serverPort')}</span> <span className="req-star">*</span>
          </label>
          <div style={{ display: 'grid', gridTemplateColumns: '1fr 96px', gap: 10 }}>
            <input
              className="input"
              value={address}
              onChange={(e) => {
                setAddress(e.target.value);
                setDirty(true);
                setErrAddr(false);
              }}
              placeholder="example.com"
              aria-label={t('node.server')}
            />
            <input
              className="input mono"
              inputMode="numeric"
              value={portStr}
              onChange={(e) => {
                // R2：port 复用 parseNumberField 的空→undefined 语义（此处存原始串以允许退格删空，提交时校验）。
                const raw = e.target.value;
                if (raw === '' || parseNumberField(raw) !== undefined) {
                  setPortInput(raw);
                  setDirty(true);
                  setErrAddr(false);
                }
              }}
              placeholder={defaultPortPlaceholder(proto, draft.ikeTransport)}
              aria-label={t('node.port')}
            />
          </div>
          {errAddr && (
            <div className="err-line">{t('node.errAddr')}</div>
          )}
        </div>
      )}

      {/* 复杂协议按任务切页；basic + transport 合并成「连接」，不让 UUID/凭据单独占一页。
          轻量协议仍保持连续单页 + 高级折叠，避免为了格式统一制造空洞页签。 */}
      {usesTabs ? (
        <FormTabs
          id="node-form"
          ariaLabel={t('node.formGroup.aria')}
          tabs={[
            {
              id: 'connection',
              label: t('node.formGroup.connection'),
              fields: connectionFields,
              children: tailcatKeyField,
            },
            ...(routingFields.length > 0
              ? [{ id: 'routing', label: t('node.formGroup.routing'), fields: routingFields,
                  children: isMeshTunnelNodeProtocol(proto)
                    ? <MeshInboundPolicyEditor
                        idPrefix="node"
                        value={meshPolicy}
                        systemInterfaceRequested={systemInterface}
                        onChange={(next) => { setMeshPolicy(next); setDirty(true); }}
                      />
                    : undefined }]
              : []),
            {
              id: 'advanced',
              label: t('node.formGroup.advanced'),
              fields: advancedFields,
              children: <>{detourField}{bindInterfaceField}</>,
            },
          ]}
          active={formTab}
          onSelect={setFormTab}
          values={draft}
          onChange={setField}
        />
      ) : (
        <>
          <FormFields fields={basicFields} values={draft} onChange={setField} />
          {middleGroups.map((group) => (
            <FormSection
              key={group.id}
              title={groupTitle(group.id)}
              fields={group.fields}
              values={draft}
              onChange={setField}
            />
          ))}
          <FormSection
            title={groupTitle('advanced')}
            fields={advancedFields}
            values={draft}
            onChange={setField}
            collapsible
            forceOpen={revealGroup === 'advanced'}
          >
            {detourField}
            {bindInterfaceField}
          </FormSection>
        </>
      )}

      {/* C10：custom 协议内核兼容性 probe——只有 custom 协议的原始 JSON 才需要问「内核认不认识这个
          outbound」，其余代理协议走本仓自建的 builder，协议合法性由表单本身的必填/枚举
          约束兜底，没有「核认不认识」这一档风险。 */}
      {proto === 'custom' && (
        <div className="fld">
          <button
            type="button"
            className="btn ghost sm"
            onClick={() => void runCompatProbe()}
            disabled={probing || !(typeof draft.outbound === 'string' && draft.outbound.trim())}
          >
            {probing
              ? t('node.customProbe.testing')
              : t('node.customProbe.test')}
          </button>
          {probeResult?.kind === 'invalidJson' && (
            <div className="err-line">
              {t('node.customProbe.invalidJson')}
            </div>
          )}
          {probeResult?.kind === 'supported' && (
            <div className="form-feedback">{t('node.customProbe.supported')}</div>
          )}
          {probeResult?.kind === 'indeterminate' && (
            <div className="form-feedback">
              {t('node.customProbe.indeterminate')}
            </div>
          )}
          {probeResult?.kind === 'unsupported' && (
            <>
              <div className="err-line">
                {probeResult.keyPath
                  ? t('node.customProbe.unsupportedWithPath', {
                      // 插值变量名保持 `path`（locale 里是 `{{path}}`）；源字段叫 `keyPath` 的理由见 node-spec.ts。
                      path: probeResult.keyPath,
                    })
                  : t('node.customProbe.unsupported')}
              </div>
            </>
          )}
        </div>
      )}

    </Modal>
  );
}

export function NodeDialog({ instanceId, serverId, initialProto, onAdded }: { instanceId: string; serverId?: string; initialProto?: NodeProto; onAdded?: NodeAdded }) {
  // 展示面：编辑基准 + 单例槽判据。读盘的话「改完再打开」看到的是改前的旧值。
  const servers = useEffectiveServers();
  const base = serverId ? servers.find((s) => s.id === serverId) : undefined;
  // R1：key 绑定 serverId —— 切换编辑目标 = 重挂 = 同步重新初始化，杜绝挂载后 reset。
  return (
    <NodeForm
      key={`${serverId ?? 'new'}:${initialProto ?? ''}`}
      instanceId={instanceId}
      base={base}
      serverId={serverId}
      servers={servers}
      initialProto={initialProto}
      onAdded={onAdded}
    />
  );
}

export default NodeDialog;
