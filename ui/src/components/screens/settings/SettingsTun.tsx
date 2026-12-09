import { inboundExcludeIdentity, bypassEntryIdentity, isValidBypassEntry, isValidInboundExcludeEntry } from '@/domain/list-entries';
import type { UseConfigResult } from './use-config';
/**
 * SettingsTun —— TUN 子页（原型 [data-sec="tun"] L2221-2266）。
 *
 * 四块：
 *  1. TUN 接管：MTU + 自动路由 + 严格路由 + NAT 类型 + IPv6（+ FakeIP 联动提示）
 *     + <details> 三平台机制（原生元素，靠 [open] 驱动折叠箭头，非自绘按钮）
 *     没有协议栈选项：TUN stack 随 sing-box 1.15.0-alpha.3 弃用已整体移除，内核一律走 sing-tun 新栈。
 *  2. 排除网段（route_exclude / bypassLANList CIDR）
 *  3. 入网来源排除（inboundExcludeCidrs）+ Linux 提示（当前预览已报告忽略条数时只显示预览告警）
 *  4. 局域网网关（契约 L102）：邻居短名解析 neighborDomains（TUN + Linux/macOS）
 *     + TUN MAC 过滤 macFilterMode/macFilterList（仅 Linux）
 *
 * 配置落在 config.tunConfig（TunModeConfig）+ config.enableIPv6；FakeIP 入口同时写 v2 DNS 默认动作
 * 与 legacy dnsConfig 镜像。
 */

import { useEffect, useMemo, useState } from 'react';
import type { TFunction } from 'i18next';
import { useTranslation } from 'react-i18next';

import type { UserConfig, TunModeConfig, UdpNatType } from '@/contracts/types';
import { injectedList, injectedRecord } from '@/domain/effective-config';
import { isValidMacAddress, isValidNeighborDomain } from '@/domain/neighbor';
import { MTU_MAX, MTU_MIN, parseMtuInput } from '@/domain/tun-mtu';
import { useNavStore } from '@/store/nav-store';
import { Fold } from '@/components/Fold';
import { InfoIcon } from '@/components/InfoIcon';
import {
  Phead,
  SetBlock,
  SetRow,
  SetRowGroup,
  Switch,
  Select,
  TextInput,
  Button,
} from './Primitives';
import { api } from '@/ipc';
import { useAppStore } from '@/store/app-store';
import type { TunExclusionNote, TunExclusionPreview } from '@/contracts/tun-exclusion-preview';
import type { TunnelConflictReport } from '@/contracts/tunnel-conflict-report';
import type { MeshRouteReport } from '@/contracts/mesh-route-report';
import { TunnelConflictBlock } from './TunnelConflictBlock';
import { MeshRouteEvidenceBlock } from './MeshRouteEvidenceBlock';
import { CoexSnapshotBlock } from './CoexSnapshotBlock';
import { createLatestReportLoader, type ReportLoadState } from './latest-report-loader';
import { ListEditor } from './ListEditor';
import { bypassLanState, shellPlatformFromDataOs } from './settings-logic';

export interface SettingsTunProps {
  config: UserConfig;
  update: UseConfigResult['update'];
}

/**
 * NAT 类型档。`'default'` 是**只存在于这颗控件里**的哨兵，落库时映射回 `udpNatType: undefined`
 * （删键）—— 同 `macFilterMode` 的 `'off'` 档，理由也同：Csel 的 value 是字符串，表达不了 undefined。
 *
 * 值的顺序即「松 → 严」，与 desc 里那句排序说法必须一致。label 走 i18n key：「受限锥」这类档名
 * 是要翻译的，不是跨语种同形的产品名。
 */
const NAT_TYPE_OPTIONS: { value: UdpNatType | 'default'; key: string }[] = [
  { value: 'default', key: 'settings.tun.natTypeDefault' },
  { value: 'fullCone', key: 'settings.tun.natTypeFullCone' },
  { value: 'restrictedCone', key: 'settings.tun.natTypeRestricted' },
  { value: 'portRestrictedCone', key: 'settings.tun.natTypePortRestricted' },
];

/**
 * 清单里是否存在「非空但不合法」的条目。
 *
 * 空白条目**不报错**：那是 ListEditor 的编辑中间态（刚点「添加」得到的空行），对它报错会让用户
 * 每次点添加都先挨一句红字（同 `SettingsDns` 自定义 DoH 上游那条提示的取舍）。
 */
function hasInvalidEntry(
  list: readonly string[],
  isValid: (v: string) => boolean,
): boolean {
  return list.some((v) => v.trim() !== '' && !isValid(v));
}

/** The actual inputs of the backend preview, plus observable running/mesh generations. */
export function tunPreviewIdentity(config: UserConfig, observationKey: string, generation: string): string {
  const { language: _language, uiTheme: _theme, ...savedBuilderInput } = config;
  return JSON.stringify([savedBuilderInput, observationKey, generation]);
}

function ignoredLinuxCount(note: TunExclusionNote): number | undefined {
  return note.exclusion?.reason === 'linuxIgnoredInbound'
    ? note.exclusion.count
    : note.linuxIgnoredInboundCount;
}

function describeExclusion(note: TunExclusionNote, t: TFunction, language: string): string {
  const ignored = ignoredLinuxCount(note);
  if (ignored !== undefined) {
    return `${t('settings.tun.inboundLinuxNote')} ${t('settings.tun.inboundLinuxIgnoredCount', { n: ignored })}`;
  }
  const detail = note.exclusion;
  if (detail) {
    const n = new Intl.NumberFormat(language).format(detail.count);
    // CIDRs are always LTR, including when embedded in a Persian sentence.
    const cidrs = new Intl.ListFormat(language).format(detail.cidrs.map(cidr => `\u2066${cidr}\u2069`));
    switch (detail.reason) {
      case 'inboundLoopback': return t('settings.tun.previewInboundLoopback', { n, cidrs });
      case 'invalidInbound': return t('settings.tun.previewInvalidInbound', { n });
      case 'meshOverlap': return t('settings.tun.previewMeshOverlap', { n, cidrs });
      case 'macLanOverlap': return t('settings.tun.previewMacLanOverlap', { n, cidrs });
      case 'customRuleOverlap': return t('settings.tun.previewCustomRuleOverlap', { n, cidrs });
      case 'invalidLanBypass': return t('settings.tun.previewInvalidLanBypass', { n });
      case 'lanBypassLoopback': return t('settings.tun.previewLanBypassLoopback', { n, cidrs });
    }
  }
  return t('settings.tun.previewUnknownNotice');
}

export default function SettingsTun({ config, update }: SettingsTunProps) {
  const { t, i18n } = useTranslation();
  const navigate = useNavStore((s) => s.navigate);
  // 排除网段清单与「网络」页旁路清单同源于 bypassLANList，故同受 bypassLAN 总开关管辖（见下方块注释）。
  const bypassLan = bypassLanState(config);
  // 生效值由 `config:get` 边界注入（Rust `effective_view::ensure_effective_config`）——
  // 这里**不许**写 `?? {…}` 兜底：那份兜底就是与内核默认分叉的第二真值源。见 domain/effective-config 模块头。
  const tun = injectedRecord<TunModeConfig>(config.tunConfig, 'tunConfig');

  function patchTun(patch: Partial<TunModeConfig>, options?: Parameters<typeof update>[1]) {
    return update({ tunConfig: { ...tun, ...patch } }, options);
  }

  // 折叠段计数与编辑器清单取同一个数组，防「计数说 3 条、点开是 0 条」的分叉。
  // 两条都走 injectedList：缺席是**边界故障**（报错 + 空清单），不是"用前端的默认顶上"。
  // `inboundExcludeCidrs` 的生效默认就是空——官方 Tailscale 的 `100.64.0.0/10` 只作 placeholder
  // 建议值，不作默认：自建控制面的前缀可任意配（如 `32.0.0.0/24`），默认填官方段既排错了段、
  // 又让 UI 看起来"已经配好了"。
  const bypassList = injectedList(config.bypassLANList, 'bypassLANList');
  const inboundExcludeCidrs = injectedList(
    tun.inboundExcludeCidrs,
    'tunConfig.inboundExcludeCidrs'
  );

  // MTU 输入草稿。**不能每键落库**：输入 4064 的中途会经过 "4"/"40"/"406"，逐键提交就是逐键
  // 写盘 + 逐键判非法（"4" 越界标红），且中间那几个值都会真的进配置。故本地持草稿，失焦/回车才提交。
  // 生效排除面预览：**跑真 builder 读回**，不在前端另算一份（判据由代码持有）。
  // 依赖键只取真正影响排除面的输入，避免 config 引用每变一次就打一次 IPC。
  const [previewResult, setPreviewResult] = useState<{ key: string; report: TunExclusionPreview } | null>(null);
  const observationKey = useAppStore((s) => JSON.stringify(
    Object.entries(s.tailscaleStatuses).sort(([a], [b]) => a.localeCompare(b)).map(([id, status]) => [id,
      status?.tailscaleIPs ?? null,
      status?.details?.userGroups?.map(group => group.peers.map(peer => peer.details?.tailscaleIPs ?? null)) ?? null,
      status?.peers?.map(peer => peer.details?.tailscaleIPs ?? null) ?? null,
    ]),
  ));
  const previewGeneration = useAppStore((s) => JSON.stringify([
    s.proxyStatus?.running, s.proxyStatus?.startTime,
  ]));
  const savedConfig = useAppStore((s) => s.config);
  const previewKey = savedConfig ? tunPreviewIdentity(savedConfig, observationKey, previewGeneration) : 'saved-config-unavailable';
  const preview = previewResult?.key === previewKey ? previewResult.report : null;
  useEffect(() => {
    let cancelled = false;
    api.config
      .tunExclusionPreview()
      .then((next) => {
        if (!cancelled) setPreviewResult({ key: previewKey, report: next });
      })
      .catch(() => {
        if (!cancelled) setPreviewResult(null);
      });
    return () => {
      cancelled = true;
    };
  }, [previewKey]);

  /* 两份只读报告 —— 都不在前端另算一份，跑后端真判据读回来（同上面那条预览的理由）。
   *
   * `null` 一律读作「还没拿到 / 读失败」，**绝不**折成「没有冲突」。桌面三平台均有探测，
   * 未支持平台仍由后端报告；展示按报告状态分支，不从平台名推断结论。
   *
   * 拉取时机：
   *  - 外来隧道冲突：跟着运行世代重拉；后台探测未提供完成事件，允许用户手动回读当前快照。
   *  - 组网路由证据：后端读取当前运行/持久化快照；已保存配置或核起停改变时重拉，
   *    不跟随每一帧 Tailscale 状态轮询，用户也可手动刷新。 */
  const proxyRunning = useAppStore((s) => s.proxyStatus?.running ?? false);
  const proxyStartTime = useAppStore((s) => s.proxyStatus?.startTime);
  const [tunnelConflictState, setTunnelConflictState] = useState<ReportLoadState<TunnelConflictReport>>({
    report: null, loading: true, error: false,
  });
  const tunnelConflictLoader = useMemo(() => createLatestReportLoader(
    () => api.config.tunnelConflictReport(),
    setTunnelConflictState,
  ), []);
  useEffect(() => {
    tunnelConflictLoader.refresh();
    return () => tunnelConflictLoader.invalidate();
  }, [tunnelConflictLoader, proxyRunning, proxyStartTime]);

  // SettingsPage's `config` includes staged replay. Saved config only triggers refreshes and
  // resolves displayed names; the report's own R version and load evidence determine its scope.
  // savedConfig above is also the authoritative preview input.
  // This command returns one backend-produced running/persisted evidence snapshot. Refresh only
  // when the saved config or core generation changes, plus explicit user refresh; never derive
  // ownership from the staged SettingsPage draft or poll each mesh status frame.
  const [meshRouteState, setMeshRouteState] = useState<ReportLoadState<MeshRouteReport>>({
    report: null,
    loading: true,
    error: false,
  });
  const meshRouteLoader = useMemo(() => createLatestReportLoader(
    () => api.config.meshRouteReport(),
    setMeshRouteState,
  ), []);
  useEffect(() => {
    meshRouteLoader.refresh();
    return () => meshRouteLoader.invalidate();
  }, [meshRouteLoader, savedConfig, proxyRunning, proxyStartTime]);

  const [mtuDraft, setMtuDraft] = useState(tun.mtu === undefined ? '' : String(tun.mtu));
  const [mtuInvalid, setMtuInvalid] = useState(false);
  // 外部改动（配置回显、导入备份、另一处改了 tunConfig）要同步进草稿，否则框里留着陈旧值。
  useEffect(() => {
    setMtuDraft(tun.mtu === undefined ? '' : String(tun.mtu));
    setMtuInvalid(false);
  }, [tun.mtu]);

  /** 清空 = 回到自动：**删键**而不是写 `undefined`，落盘才是真缺席（见 contracts/types.ts 的注释）。 */
  function commitMtu() {
    const parsed = parseMtuInput(mtuDraft);
    if (parsed.invalid) {
      setMtuInvalid(true);
      return;
    }
    setMtuInvalid(false);
    if (parsed.mtu === tun.mtu) return;
    const next: TunModeConfig = { ...tun };
    if (parsed.mtu === undefined) delete next.mtu;
    else next.mtu = parsed.mtu;
    void update({ tunConfig: next });
  }

  /**
   * NAT 类型落库。回到「跟随内核默认」走**删键**而不是写 `undefined` —— 与 `commitMtu` 同一条理由：
   * `patchTun` 的 `{...tun, ...patch}` 会把 `undefined` 当成一个存在的键铺进对象，落盘后是
   * `"udpNatType": null` 而不是缺席，Rust 侧 `Option` 反序列化虽仍是 `None`、但配置文件与「从未设过」
   * 不再逐字节相同（金样与 diff 都看得见）。
   */
  function commitNatType(v: UdpNatType | 'default') {
    const next: TunModeConfig = { ...tun };
    if (v === 'default') delete next.udpNatType;
    else next.udpNatType = v;
    void update({ tunConfig: next });
  }

  const isTun = config.proxyModeType === 'tun';
  const interceptLabel = isTun
    ? 'TUN'
    : config.proxyModeType === 'systemProxy'
      ? t('settings.tun.interceptSystemProxy')
      : t('settings.tun.interceptManual');
  // 局域网网关（契约 L102）：邻居短名解析仅 Linux/macOS 内核有实现，MAC 过滤仅 Linux；均只在 TUN 下有义。
  // 平台取不到时本块 **fail-closed（不渲染）**：这里判定的是「内核层是否真支持」——Windows 上邻居解析器
  // 根本没有实现（`neighbor_resolver_stub.go` 直接 ErrInvalid）、MAC 过滤发射即 FATAL，错判成可用 =
  // 让用户填一份永不生效的清单，比少显示一个块糟得多（同 RuleDialog 的取向）。
  const platform = shellPlatformFromDataOs();
  const previewExplainsLinuxInboundExclusion = platform === 'lin' && preview?.tunActive
    && preview.notes.some((note) => ignoredLinuxCount(note) !== undefined);
  const showsLanGateway = isTun && (platform === 'lin' || platform === 'mac');
  const neighborDomains = tun.neighborDomains ?? [];
  const macFilterList = tun.macFilterList ?? [];
  // IPv6 开启但 FakeIP 关闭时，节点若不支持 IPv6 可能连不上——提示一键开 FakeIP（仅 TUN 下有意义）
  const fakeIpEnabled = (config.configSchemaVersion ?? 0) >= 2 && config.dnsDefaults
    ? config.dnsDefaults.unmatchedAction?.type === 'fakeIp'
    : (config.dnsConfig?.enableFakeIp ?? true);
  const showIpv6Hint = isTun && !!config.enableIPv6 && !fakeIpEnabled;

  return (
    <section className="screen neutral-action-material" data-sec="tun">
      <Phead title="TUN" sub={t('settings.tun.pageSub')} />

      <SetBlock className="tun-anchor">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
          <path d="M12 3l7 3v6c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V6z" />
        </svg>
        <span id="tun-anchor-tx">{t('settings.tun.currentIntercept', { mode: interceptLabel })}</span>
        {/* 原型 `goto-home-intercept`（:4052）不是「只导航」：落地首页后还要在接管方式分段控件上
            冒一枚「在此切换接管方式」浮标。**先落意图再导航**，顺序反了首页会在意图落库前挂载完。 */}
        <a
          role="button"
          tabIndex={0}
          onClick={() => {
            navigate('home');
          }}
        >
          {t('settings.tun.switchOnHome')}
        </a>
      </SetBlock>

      {/* 1. TUN 接管 */}
      <SetBlock header={t('settings.tun.takeoverBlock')}>
        {/* MTU 留空 = 不下发，由内核按运行环境取默认（Polaris 不持有平台 → MTU 表，见 Rust
            `TunModeConfig::mtu`），故占位符只说「内核默认」、不写数字。 */}
        <SetRow
          label="MTU"
          tip={t('settings.tun.mtuDesc')}
        >
          <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: '4px' }}>
            <TextInput
              id="tun-mtu"
              type="text"
              inputMode="numeric"
              className="mono"
              value={mtuDraft}
              placeholder={t('settings.tun.mtuAutoPlaceholder')}
              onChange={(e) => {
                setMtuDraft(e.target.value);
                setMtuInvalid(false);
              }}
              onBlur={commitMtu}
              onKeyDown={(e) => {
                if (e.key === 'Enter') e.currentTarget.blur();
              }}
              aria-label="MTU"
              aria-invalid={mtuInvalid || undefined}
              style={{ width: '150px' }}
            />
            {mtuInvalid && (
              <div className="err-line" style={{ marginTop: 0 }}>
                {t('settings.tun.mtuInvalid', { min: MTU_MIN, max: MTU_MAX })}
              </div>
            )}
          </div>
        </SetRow>
        <SetRow
          label={t('settings.tun.autoRoute')}
          tipLabel={t('common.viewDetails', { title: t('settings.tun.autoRoute') })}
          tip={[
            t('settings.tun.autoRouteDesc'),
            `Windows — ${t('settings.tun.detRouteWin')}`,
            `macOS — ${t('settings.tun.detRouteMac')}`,
            `Linux — ${t('settings.tun.detRouteLinux')}`,
          ].join(' · ')}
        >
          <Switch checked={tun.autoRoute} ineffective={!isTun}
            tip={!isTun ? t('settings.tun.requiresTun') : undefined} onChange={(v) => patchTun({ autoRoute: v })} />
        </SetRow>
        {platform !== 'mac' && (
          <SetRow
            id="set-strict-route"
            label={t('settings.tun.strictRoute')}
            tip={t('settings.tun.strictRouteDesc')}
            desc={platform === 'win' && tun.strictRoute ? t('settings.tun.strictRouteWindowsRisk') : undefined}
          >
            <Switch checked={tun.strictRoute} ineffective={!isTun}
              tip={!isTun ? t('settings.tun.requiresTun') : undefined} onChange={(v) => patchTun({ strictRoute: v })} />
          </SetRow>
        )}
        {/* NAT 类型：内核侧是 udp_mapping × udp_filtering 两个字段，这里刻意收成**一颗**下拉。
            两个字段各 3 个取值 = 9 种组合，只有 4 种对应真实 NAT 语义，逐字段暴露等于把 5 个必然无意义
            的格子摆给用户，而用户认得的词是「NAT 类型」不是 udp_mapping。同页 macFilterMode 已是同一
            形态（一颗下拉 → include/exclude 两个互斥内核字段），这里跟它，不另起一套。
            映射表 SoT 在 Rust（builder/inbounds.rs `udp_nat_behaviors`），前端只传档名——照抄一份到
            这里就会有两份表，且没有任何门守它们相等。
            宽度 190 而非邻居的 150：ru 的「Ограниченный конус」在 150px 下会被 .csv 的 ellipsis 截断，
            而档名被截断正是这颗控件唯一要避免的事（选项看不全 = 选不对）。 */}
        <SetRow label={t('settings.tun.natType')} tip={t('settings.tun.natTypeDesc')}>
          <Select
            id="tun-nat-type"
            value={tun.udpNatType ?? 'default'}
            onChange={(e) => commitNatType(e.target.value as UdpNatType | 'default')}
            aria-label={t('settings.tun.natType')}
            style={{ width: '190px' }}
          >
            {NAT_TYPE_OPTIONS.map((o) => (
              <option key={o.value} value={o.value}>
                {t(o.key)}
              </option>
            ))}
          </Select>
        </SetRow>
        <SetRowGroup>
          <SetRow
            label={t('settings.general.enableIPv6')}
            align="start"
            tip={t('settings.network.enableIPv6Desc')}
            desc={
              showIpv6Hint ? (
                <div className="ipv6-hint">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                    <circle cx="12" cy="12" r="9" />
                    <path d="M12 8v5M12 16h.01" />
                  </svg>
                  <span>{t('settings.network.ipv6NodeFakeIpHint')}</span>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() =>
                      void update({
                        dnsConfig: {
                          ...(config.dnsConfig ?? { domesticDns: '', foreignDns: '', enableFakeIp: true }),
                          enableFakeIp: true,
                          fakeIpTunAutoEnable: false,
                        },
                        ...((config.configSchemaVersion ?? 0) >= 2
                          ? {
                              dnsDefaults: {
                                ...config.dnsDefaults,
                                directServerId: config.dnsDefaults?.directServerId ?? 'builtin-domestic',
                                proxyServerId: config.dnsDefaults?.proxyServerId ?? 'builtin-remote',
                                unmatchedAction: { type: 'fakeIp' as const },
                              },
                            }
                          : {}),
                      })
                    }
                  >
                    <span>{t('settings.network.enableFakeIpAction')}</span>
                  </Button>
                </div>
              ) : undefined
            }
          >
            {/* 当前配置组合的风险与修复动作常驻；IPv6 的静态解释已收进标题旁信息提示。 */}
            <Switch
              id="ipv6-swt"
              checked={!!config.enableIPv6}
              onChange={(v) => {
                void update({ enableIPv6: v });
              }}
              aria-label={t('settings.general.enableIPv6')}
            />
          </SetRow>
        </SetRowGroup>
      </SetBlock>

      {/* 2. 排除网段 */}
      <SetBlock header={t('settings.tun.routeExcludeBlock')}>
        {/*
          route_exclude 无独立 config 字段：内核侧 TUN route_exclude_address 由
          bypass_lan_cidrs(effective_bypass_lan(config)) 从 bypassLANList 的 CIDR 子集派生
          （见 crates/config-engine/.../inbounds.rs + system_proxy_bypass.rs）。故本编辑器与
          「网络」页系统代理旁路列表同源于 bypassLANList（单一清单，systemProxyBypass 已并入），
          读当前值 + 经 update 持久化，不再丢弃用户输入。

          同源也意味着同受 bypassLAN 总开关管辖：总开关关闭时 effective_bypass_lan 返回空清单，
          route_exclude 随之为空 → 此处清单一条都不生效，故与「网络」页同样隐藏（隐藏而非禁用：
          不生效的可编辑清单是误导）。总开关本体只放在「网络 · 系统代理」一处（单一控制点），
          这里仅给出指引，避免两处开关互相打架。
        */}
        {/* 折叠体在 showList 门控**内侧**：总开关关掉时整块换成下面的 plat-warn 提示，
            不会留一个点开是空壳的折叠标题。 */}
        {bypassLan.showList ? (
          <Fold
            id="fold-route-exclude"
            title={t('settings.tun.routeExcludeFold')}
            tip={`${t('settings.tun.routeExcludeHint')} ${t('settings.tun.sharedListBold')}${t('settings.tun.sharedListRest')}`}
            count={bypassList.length}
          >
            <ListEditor
              id="cidr-list"
              validateEntry={isValidBypassEntry}
              entryIdentity={bypassEntryIdentity}
              invalidEntryMessage={t('settings.network.bypassEntryInvalid')}
              keepBlankRowsLocal
              value={bypassList}
              onChange={(next, _ids, _sources, _context, listEdit) =>
                  update({ bypassLANList: next }, { listEdit, throwOnError: true })}
              placeholder="172.16.0.0/12"
              ariaLabel="CIDR"
              addLabel={t('settings.tun.addCidr')}
              importLabel={t('common.bulkImport')}
            />
          </Fold>
        ) : (
          <div className="plat-warn" id="cidr-bypass-off-note" style={{ display: 'flex' }}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
              <circle cx="12" cy="12" r="9" />
              <path d="M12 8v5M12 16h.01" />
            </svg>
            <span>
              {t('settings.advanced.bypassLANOffNote')}
            </span>
          </div>
        )}
      </SetBlock>

      <SetBlock>
        <Fold
          id="fold-inbound-exclude"
          title={t('settings.tun.inboundExcludeFold')}
          tip={t('settings.tun.inboundExcludeHint')}
          count={inboundExcludeCidrs.length}
        >
          {platform === 'lin' && !previewExplainsLinuxInboundExclusion && (
            <div id="inbound-lin-warn" className="plat-warn" style={{ margin: 0 }}>
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                <circle cx="12" cy="12" r="9" />
                <path d="M12 8v5M12 16h.01" />
              </svg>
              <span>{t('settings.tun.inboundLinuxNote')}</span>
            </div>
          )}
          <ListEditor
            id="inbound-cidr-list"
            validateEntry={isValidInboundExcludeEntry}
            entryIdentity={inboundExcludeIdentity}
            invalidEntryMessage={t('settings.tun.inboundExcludeEntryInvalid')}
            keepBlankRowsLocal
            value={inboundExcludeCidrs}
            onChange={(next, _ids, _sources, _context, listEdit) =>
              patchTun({ inboundExcludeCidrs: next }, { listEdit, throwOnError: true })}
            placeholder="100.64.0.0/10"
            ariaLabel="CIDR"
            addLabel={t('settings.tun.addCidr')}
            importLabel={t('common.bulkImport')}
          />
        </Fold>
      </SetBlock>

      {/* 3.5 生效排除面 —— 上面两张表在**本平台**到底有没有进内核，只有这里说了算。
          win32 两张都进 TUN、darwin 只进「连入来源排除」、Linux 一张都不进；这件事此前
          界面上完全看不出来，用户只能靠试（2026-09-08 现场就栽在往 mac 的 bypassLANList
          里填 tailnet 网段上）。故此处**不解释规则、直接给结果**：后端跑真 builder，把交给
          内核的那一份读回来 —— 没有第二份计算可漂。 */}
      <SetBlock header={<span className="sr-title">
        <span>{t('settings.tun.effectiveExcludeBlock')}</span>
        <InfoIcon tip={t('settings.tun.effectiveExcludeHint')} />
      </span>}>
        <div className="card-sub">{t('settings.tun.effectiveExcludeScope')}</div>
        {preview === null ? (
          <div className="card-sub">{t('settings.tun.effectiveExcludeUnavailable')}</div>
        ) : !preview.tunActive ? (
          <div className="card-sub">{t('settings.tun.effectiveExcludeNotTun')}</div>
        ) : preview.effective.length === 0 ? (
          // 空态**如实显示成空**。这正是本面板要终结的那类谎：此前折叠计数显示 1 条、内核 0 条。
          <div className="card-sub">{t('settings.tun.effectiveExcludeEmpty')}</div>
        ) : (
          <ul className="cidr-eff-list">
            {preview.effective.map((cidr) => (
              <li key={cidr} className="mono">
                {cidr}
              </li>
            ))}
          </ul>
        )}
        {preview !== null && preview.notes.length > 0 && (
          <div className="plat-warn" style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
            {preview.notes.map((note, i) => (
              <span key={`${note.level}-${i}`}>
                {describeExclusion(note, t, i18n.resolvedLanguage ?? i18n.language)}
              </span>
            ))}
          </div>
        )}
      </SetBlock>

      {/* 外来隧道与当前组网路由证据分别由后端报告；新报告保留运行代/加载证据及
          unknown，不能从前端配置推断实际承载。旧 endpoint 报告仅保留兼容 API。
          ⚠️ force-route 规则并不只在 TUN 模式发射（route.rules 对任何入站都生效），它落在本页
          是因为形态与「生效排除面」同源（后端跑真判据读回来），不是因为它属于 TUN。 */}
      <CoexSnapshotBlock />
      <div data-testid="tunnel-conflict-report">
        <TunnelConflictBlock report={tunnelConflictState.report} headerAction={
          <Button variant="ghost" size="sm" disabled={tunnelConflictState.loading}
            onClick={() => tunnelConflictLoader.refresh()}>
            {t(tunnelConflictState.loading ? 'common.loading' : 'common.refresh')}
          </Button>
        } />
      </div>
      <MeshRouteEvidenceBlock
        report={meshRouteState.report}
        loading={meshRouteState.loading}
        error={meshRouteState.error}
        onRefresh={() => meshRouteLoader.refresh()}
        servers={savedConfig?.servers ?? []}
      />

      {/* 4. 局域网网关（契约 L102）——本机作 LAN 网关时的 sing-box 1.14 设备识别簇。
          平台门控走**组件层**（不渲染），而非 CSS 隐藏：这两项在不支持的平台上不是「样式问题」，
          而是内核根本没有实现（Windows 无邻居解析器；MAC 过滤发射即 FATAL）。
          条目校验（MAC 形状 / 后缀前导点）由构建期负责：`inbounds.rs:306-330` 过滤非法 MAC、
          `dns.rs:357-367` 归一化后缀并去重，故此处不重复一套前端校验。 */}
      {showsLanGateway && (
        <SetBlock
          id="set-lan-gateway"
          header={
            <>
              <span className="sr-title">
                {t('settings.advanced.lanGateway')}
                <InfoIcon
                  tip={platform === 'lin'
                    ? t('settings.advanced.lanGatewayPrerequisite')
                    : t('settings.advanced.lanShortNameHint')}
                  triggerLabel={t('common.viewDetails', { title: t('settings.advanced.lanGateway') })}
                />
              </span>
            </>
          }
        >
          {/* neighborDomains → dns-local 的 neighbor_domain（builder/dns.rs:355-378） */}
          <SetRowGroup>
            <Fold
              className="set-row-details"
              id="fold-neighbor-domains"
              title={t('settings.advanced.neighborDomains')}
              tip={t('settings.advanced.neighborDomainsHint')}
              count={neighborDomains.length}
            >
              <ListEditor
                id="neighbor-domain-list"
                validateEntry={isValidNeighborDomain}
                value={neighborDomains}
                onChange={(next) => patchTun({ neighborDomains: next })}
                placeholder=".lan"
                ariaLabel={t('settings.advanced.neighborDomains')}
                addLabel={t('settings.tun.addSuffix')}
                importLabel={t('common.bulkImport')}
              />
              {/* 内联校验：生成期 `builder/dns.rs:355-378` 只做 `normalize_neighbor_domain`（补前导点）+ 去重，
                  形状本身不判——脏后缀会一路带到内核 init。此前 UI 也不判，用户对此零反馈。 */}
              {hasInvalidEntry(neighborDomains, isValidNeighborDomain) && (
                <div className="err-line">{t('settings.advanced.neighborDomainInvalid')}</div>
              )}
            </Fold>
          </SetRowGroup>

          {/* MAC 过滤仅 Linux，且内核要求 auto_route 开启（inbounds.rs:306 `&& auto_route`）。
              autoRoute 关闭时这个下拉是死控件 → 走本仓「假可用」惯例：disabled + tip 说明原因（统一 tooltip 引擎），
              而不是照常可点然后静默不生效。 */}
          {platform === 'lin' && (
            <SetRowGroup>
              <SetRow
                id="set-mac-filter"
                label={t('settings.advanced.macFilter')}
                tip={t('settings.advanced.macFilterDesc')}
              >
                <Select
                  id="mac-filter-mode"
                  value={tun.macFilterMode ?? 'off'}
                  disabled={!tun.autoRoute}
                  tip={!tun.autoRoute ? t('settings.advanced.macFilterHint') : undefined}
                  onChange={(e) =>
                    patchTun({
                      macFilterMode:
                        e.target.value === 'off' ? undefined : (e.target.value as 'include' | 'exclude'),
                    })
                  }
                  aria-label={t('settings.advanced.macFilter')}
                  style={{ width: '150px' }}
                >
                  <option value="off">{t('settings.advanced.macFilterOff')}</option>
                  <option value="include">{t('settings.advanced.macFilterInclude')}</option>
                  <option value="exclude">{t('settings.advanced.macFilterExclude')}</option>
                </Select>
              </SetRow>
              {/* 清单只在模式已选时渲染：模式 off 时内核完全不消费 macFilterList（inbounds.rs:306
                  以 mac_filter_mode 为入口），留个可编辑清单同样是误导。 */}
              {tun.macFilterMode && (
                <Fold
                  className="set-row-details"
                  id="fold-mac-filter"
                  title={t('settings.advanced.macFilter')}
                  tip={t('settings.advanced.macFilterHint')}
                  count={macFilterList.length}
                >
                  <ListEditor
                    id="mac-filter-list"
                    validateEntry={isValidMacAddress}
                    value={macFilterList}
                    onChange={(next) => patchTun({ macFilterList: next })}
                    placeholder="00:11:22:33:44:55"
                    ariaLabel="MAC"
                    addLabel={t('settings.tun.addMac')}
                    importLabel={t('common.bulkImport')}
                  />
                  {/* 内联校验：生成期 `builder/inbounds.rs:341-350` 用 `is_valid_mac_address` **静默过滤**
                      坏条目 —— 全填错时整个 include/exclude 段不发射，用户看到的是「设了 MAC 过滤但没生效」
                      且没有任何提示。这里用同一个谓词（`domain/neighbor.ts`，与 Rust 侧同口径）当场标出。 */}
                  {hasInvalidEntry(macFilterList, isValidMacAddress) && (
                    <div className="err-line">{t('settings.advanced.macInvalid')}</div>
                  )}
                </Fold>
              )}
            </SetRowGroup>
          )}
        </SetBlock>
      )}
    </section>
  );
}
