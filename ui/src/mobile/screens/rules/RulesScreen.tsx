import { useMeshRouteVersion } from '@/hooks/use-mesh-route-report';
import { reserveSheetFocusReturn } from '../../sheet-trigger';
import { IosPageActions } from '../../IosPageActions';
import { resetBuiltinRuleResources } from '@/domain/builtin-rule-repair';
import { isIosInnerFlatPortrait } from '../../ios-inner-portrait';
import { MobileToolbarSearchField, MobileToolbarSearchToggle, useMobileToolbarSearch } from '../../MobileToolbarSearch';
import { NavRulesIcon, PowerOutlineIcon } from '@/components/Icons';
import { FloatingActionCommandIcon, FloatingActions, FloatingActionDismiss, FloatingActionDock } from '@/shared/FloatingActions';
import { configWriteFeedback } from '@/store/config-write-feedback';
import { builtinRuleRepairErrorText, configSaveErrorText } from '@/domain/action-error-text';
import type { AutoSelectTarget } from '@/contracts/auto-select';
import { autoSelectChoice, autoSelectTargetLabel } from '@/domain/auto-select-choice';
import { autoSelectTarget } from '@/domain/auto-select-target';
import { appRuleDisabled } from '@/components/screens/app-policy/app-policy-logic';
/**
 * 移动端「分流」屏（IA spec §1.2 / §2.2）。
 *
 * 流量、DNS、网络场景、应用分流和资源共用这一入口。
 *
 * # 各分段的引用关系
 *
 * 分段之间共享以下配置和引用关系（收敛文档 §1.3）：
 *  · 流量与 DNS **是同一个组件文件**：`RulesScreen.tsx:69` 收 `plane` prop，桌面拆成两个侧栏项
 *    只是因为竖侧栏放得下。折成两个分段是**还原**，不是合并。
 *  · 流量与 DNS 规则都可引用同一批网络场景。
 *  · 应用分流写 `config.appRules`，而节点屏把 `customRules` 与 `appRules` **合起来**算
 *    「哪些节点被规则指名」；后端 route builder 也是并排消费。
 *  · 资源与规则是同一条引用关系的两端：规则行的「资源缺失」角标由资源集算，
 *    资源行的「被引用」徽章由规则集反算。分在两个一级 tab，等于让用户为查一条规则缺哪个资源跨 tab。
 *
 * # 容器 / 呈现分离
 *
 * 本文件**只做接线**：读 store、算派生量、发 IPC、持有屏级状态。各分段是纯呈现组件，
 * 门可以拿夹具直接渲染它们 —— 「测方法体」与「测接线」是两件事，分开才各自测得动。
 *
 * # 复用的是逻辑，不是组件
 *
 * `domain/*` 的纯函数、`store/*` 的 hook、`lib/*` 的工具**全部原样复用**（`useRuleDelete`、
 * `duplicateRulePayload`、`editRoute`、`stagedOnlyIds`、`missingResourceRuleIds`、
 * `meshOverlapRuleIds` …）。不能复用的只有桌面**组件**：它们的外观全落在 `prototype.css` /
 * `components.css` 上，那是契约 A1 禁止进入移动端的层叠链。
 *
 * ⚠️ **登记一条真实的重复**：下面的 `commitOrder` / `handleToggle` / `handleDuplicate` /
 * `handleRegionChange` 与桌面 `RulesScreen.tsx` 的同名函数是**逐条同义的第二份实现**。
 * 正确的收口是把它们抽进 `lib/`，两端共用 —— 但那是一次桌面侧改动，而本批的硬约束是
 * 「桌面屏只读不改」。抽取登记为后续线（设计文档 §7），在那之前这里每一条都刻意与桌面逐字同形，
 * 便于对差。
 */

import { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactElement, type RefObject } from 'react';
import { navigateMobile } from '../../navigate';
import { ruleResourceAutoStatus } from '@/components/screens/settings/settings-logic';
import { ruleResourceUpdatePolicyText } from '../../settings/rule-resource-update-policy';
import { useTranslation } from 'react-i18next';
import { api } from '@/ipc';
import type {
  AppRule,
  RegionRoutingConfig,
  Rule,
  RuleResourceListItem,
  RuleResourceProgress,
} from '@/contracts/types';
import { effectiveRegionRouting } from '@/domain/region-routing';
import { availableResourceTagSet, dnsResourceRules, missingResourceRuleIds, resourceRefs } from '@/domain/rule-resource-refs';
import { duplicateRulePayload } from '@/domain/rule-duplicate';
import { isRuleEffectEnabled, ruleDnsEffect, ruleRouteEffect, toggleRuleEffect } from '@/domain/rules';
import {
  BUILTIN_NETENV_DHCP_ID,
  criteriaSummary,
  isValidSsid,
  PROFILE_MATCH_KEYS,
  profileRefCounts,
  profileRowStatus,
  networkProfileWifiOverlaps,
  ruleProfileBadge,
} from '@/domain/network-profile';
import { netenvDnsDisplayName } from '@/components/dialogs/dns-action-options';
import { useResolvedProbes } from '@/components/screens/rules/network-profile-probes';
import type { MeshRouteReport } from '@/contracts/mesh-route-report';
import { asMeshRouteReport, meshRouteSummaryKey, MobileMeshRouteEvidence } from '../../MobileMeshRouteEvidence';
import { meshRouteRuleHints } from '../../mesh-route-context';
import { MobileInfo } from '../../MobileInfo';
import { isMeshNode } from '@/domain/endpoint-routes';
import { hasAppPresetMatch, mergeAppPresets } from '@/domain/app-rules-preset';
import { categoryLabel } from '@/domain/rule-resource-catalog';
import { resourceUpdateFeedback, resourceUpdateOutcome } from '@/domain/resource-update-outcome';
import { defaultOpenGroupIds, groupServersBySubscription } from '@/domain/server-grouping';
import type { CselGroup } from '@/components/dialogs/csel-logic';
import { getEffectiveConfig, useAppStore, useEffectiveConfig, useEffectiveRules, useEffectiveServers } from '@/store/app-store';
import { useAppPresetsStore } from '@/store/use-app-presets-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { useStagingActive } from '@/store/use-staging-active';
import { editRoute, stagedOnlyIds, type StagedEntry } from '@/lib/staged-config';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { useRuleDelete, useRuleDeleteConfirmation } from '@/lib/use-rule-delete';
import { resolveToastText, toast, type ToastText } from '@/lib/error-handler';
import { appPresetLabel } from '@/components/hover-cards/AppRuleHoverCard';
import { APP_CATEGORY_ALL, compareLabel, sortAppCategories } from '@/components/screens/app-policy/app-policy-logic';
import { DnsDefaultsRows } from '../../settings/DnsPage';
import { WriteErrorsContext } from '../../settings/write-feedback';
import { useConfig } from '@/components/screens/settings/use-config';
import { AddIcon, SegmentedTabs, SelectSheetTrigger, ViewSwitch } from './Primitives';
import { TrafficSegment, type RuleRowBinding } from './TrafficSegment';
import { DnsResourcePage, DnsSegment, type DnsResourceRow } from './DnsSegment';
import { AppsSegment, type AppRowModel, type AppView } from './AppsSegment';
import { appRuleForPick, type AppPolicyWritablePick } from './app-policy-write';
import { closeMobileForm, openMobileForm } from '../../forms/form-store';
import {
  dnsGroupReferences,
  dnsResourceReferenceText,
  dnsServerReferences,
  isProtectedDnsServer,
} from '@/components/dialogs/dns-resource-logic';
import { ResourcesSegment, type ResourceRowModel, type ResourceSource } from './ResourcesSegment';
import { NetworkProfilesPage, type NetworkProfileRowModel } from './NetworkProfilesPage';
import './rules-screen.css';

type Segment = 'traffic' | 'dns' | 'network-profiles' | 'apps' | 'resources';
type DnsTab = 'rules' | 'servers' | 'groups';

/** The category sheet is a sibling of the command panel; bind its owning dock without moving the sheet. */
function BindAppDockDismiss({ handle }: { handle: RefObject<(() => HTMLButtonElement | void) | null> }): null {
  const dismiss = useContext(FloatingActionDismiss);
  useLayoutEffect(() => {
    if (dismiss === null) return;
    handle.current = dismiss;
    return () => { if (handle.current === dismiss) handle.current = null; };
  }, [dismiss, handle]);
  return null;
}

const RES_DEL_PREFIX = 'res-del:';
/** DNS 服务器 / 分组删除的二次确认 key（与桌面 `DnsPolicyWorkspace` 同前缀）。 */
const DNS_SRV_DEL_PREFIX = 'dns-server:';
const DNS_GRP_DEL_PREFIX = 'dns-group:';
/** 自定义应用删除的二次确认 key（与桌面 `AppPolicyScreen` 同前缀）。 */
const APP_REMOVE_PREFIX = 'app-remove:';
/** 「重置内置资源」的二次确认 key（与桌面同名，全仓 confirm 站点登记表按它对账）。 */
const GEO_RESET_KEY = 'geo-reset';

/** 应用分类表（桌面 `AppPolicyScreen.tsx:86-93` 那张，逐值同）。 */
const APP_CATEGORY_KEYS = [APP_CATEGORY_ALL, 'video', 'social', 'ai', 'tools', 'game'] as const;

const APP_POLICY_PORTRAIT = '(orientation: portrait)';
type AppPolicyLayout = 'default' | 'portrait-single' | 'inner-wide';

function useAppPolicyLayout(screenRef: RefObject<HTMLElement | null>): AppPolicyLayout {
  const [layout, setLayout] = useState<AppPolicyLayout>('default');
  useLayoutEffect(() => {
    const screen = screenRef.current;
    if (!screen) return;
    const root = document.documentElement;
    const orientation = window.matchMedia(APP_POLICY_PORTRAIT);
    const measure = () => {
      if (root.dataset.foldPosture === 'tabletop') {
        setLayout('default');
        return;
      }
      if (isIosInnerFlatPortrait()) {
        const minimum = parseFloat(getComputedStyle(screen).getPropertyValue('--app-policy-inner-min'));
        setLayout(Number.isFinite(minimum) && screen.clientWidth >= minimum ? 'inner-wide' : 'portrait-single');
        return;
      }
      setLayout(orientation.matches ? 'portrait-single' : 'default');
    };
    const size = new ResizeObserver(measure);
    const posture = new MutationObserver(measure);
    size.observe(screen);
    posture.observe(root, { attributes: true, attributeFilter: ['data-fold-posture', 'data-mobile-os'] });
    orientation.addEventListener('change', measure);
    window.addEventListener('polaris-ios-viewport-change', measure);
    measure();
    return () => {
      size.disconnect();
      posture.disconnect();
      orientation.removeEventListener('change', measure);
      window.removeEventListener('polaris-ios-viewport-change', measure);
    };
  }, [screenRef]);
  return layout;
}

export function MobileRulesScreen(): ReactElement {
  const actionDock = useContext(FloatingActionDock);
  const mobileOs = typeof document === 'undefined' ? undefined : document.documentElement.dataset.mobileOs;
  const isIOS = mobileOs === 'ios';
  const { t, i18n } = useTranslation();
  /** 薄封装：分段是纯呈现组件，不该各自持有 i18next 实例。 */
  const tr = useCallback(
    (key: string, vars?: Record<string, unknown>): string => t(key, vars ?? {}) as string,
    [t],
  );

  const [segment, setSegment] = useState<Segment>('traffic');
  const workspaceTabs = useRef<HTMLDivElement>(null);
  const focusResourceTab = useRef(false);
  useLayoutEffect(() => {
    if (segment !== 'resources' || !focusResourceTab.current) return;
    focusResourceTab.current = false;
    // The keyboard-activated notice unmounts; keep focus in the newly selected workspace.
    const tab = workspaceTabs.current?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]');
    tab?.focus({ preventScroll: true });
    tab?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }, [segment]);
  const [dnsTab, setDnsTab] = useState<DnsTab>('rules');
  const directActions = useRef<HTMLDivElement>(null);
  const directFocus = useRef<{ node: HTMLButtonElement; owner: string; key: string } | null>(null);
  const actionOwner = segment === 'dns' ? `dns:${dnsTab}` : segment;
  useLayoutEffect(() => {
    const previous = directFocus.current;
    if (!isIOS || !previous || previous.owner !== actionOwner) {
      directFocus.current = null;
      return;
    }
    if (previous.node.isConnected) return;
    const frame = requestAnimationFrame(() => {
      if (directFocus.current !== previous || document.activeElement !== document.body) return;
      directFocus.current = null;
      const button = directActions.current?.querySelector<HTMLButtonElement>(`button[data-ios-page-action="${CSS.escape(previous.key)}"]`);
      if (button && !button.disabled && button.getClientRects().length &&
          getComputedStyle(button).visibility === 'visible' && !button.closest('[inert], [aria-hidden="true"]')) {
        button.focus({ preventScroll: true });
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [actionDock, actionOwner, isIOS]);
  const [sheetRuleId, setSheetRuleId] = useState<string | null>(null);

  const config = useEffectiveConfig();
  const servers = useEffectiveServers();
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);
  const loadConfig = useAppStore((s) => s.loadConfig);
  /* 核起停会改变引擎算出来的 force-route 段集（未运行时报告是空的），故列进下面那条拉取的依赖。 */
  const meshRouteVersion = useMeshRouteVersion();
  const confirmation = useConfirmTwice();
  const { armed, confirmTwice } = confirmation;

  /**
   * 写失败的**行内**回显（键 → 提示文案）。资源操作延迟取词，已显示的提示随界面语言更新。
   *
   * 立项时移动端没有 toast 宿主：`lib/error-handler.ts:62-71` 的默认实现只 `console.*`，真实实现
   * 由桌面 `Toaster.tsx` 注入而它只挂在 `AppShell` 上 ⇒ 这一屏每一次写失败都是「开关弹回去、
   * 什么都不说」——W10/W14 那批真机缺陷的原样复现。
   * （宿主 2026-09-06 已补上，见 `mobile/MobileToaster.tsx`；本表照旧，理由见 `Primitives.tsx`
   * 的 `InlineError` 头注：这一屏一次可以有好几处并发的写，行内说「是哪一颗」。）
   *
   * 键就是「哪个控件失败了」：`rule:<id>` / `order:<plane>` / `regionRouting` / `proxyMode` /
   * `appRoutingEnabled` / `appRule:<appId>` / `res:<id>` / `res:all` / `dnsres:<id>` / `np:<场景 id>`。
   * 落到那个控件旁边，不是屏顶。
   * **每次重试先清**，否则上一次的红字会挂在一个已经成功的控件旁边。
   */
  const [writeErrorMessages, setWriteErrors] = useState<Record<string, ToastText>>({});
  const reportWriteError = useCallback((key: string, text: ToastText) => {
    setWriteErrors((prev) => ({ ...prev, [key]: text }));
  }, []);
  const clearWriteError = useCallback((key: string) => {
    setWriteErrors((prev) => {
      if (!(key in prev)) return prev;
      const next = { ...prev };
      delete next[key];
      return next;
    });
  }, []);
  const writeErrors = useMemo(
    () => Object.fromEntries(Object.entries(writeErrorMessages).map(([key, text]) => [key, resolveToastText(text)])),
    [writeErrorMessages, i18n.language],
  );
  const errorOf = useCallback((key: string): string | undefined => writeErrors[key], [writeErrors]);

  const proxyMode = config?.proxyMode ?? 'smart';
  const isSmartMode = proxyMode === 'smart';
  const modeInactive = !isSmartMode;

  /* ═══════════ 规则（流量 / DNS 两个平面共用一条派生链）═══════════ */

  const routeRules = useEffectiveRules('route');
  const dnsRules = useEffectiveRules('dns');
  const diskRouteRules = useAppStore((s) => s.rules);
  const diskDnsRules = useAppStore((s) => s.dnsRules);
  const deleteRouteRule = useRuleDelete('route');
  const deleteDnsRule = useRuleDelete('dns');

  /** 乐观重排：先落本地，失败回拉。不落就会「拖完瞬间弹回原位」，表现成拖拽完全无效。 */
  const [optimisticOrder, setOptimisticOrder] = useState<Partial<Record<'route' | 'dns', string[]>>>({});

  const orderedOf = useCallback(
    (plane: 'route' | 'dns'): Rule[] => {
      const all = plane === 'dns' ? dnsRules : routeRules;
      const planeRules = all.filter((rule) =>
        plane === 'dns' ? ruleDnsEffect(rule) !== null : ruleRouteEffect(rule) !== null,
      );
      const persisted = config?.[plane === 'dns' ? 'dnsRuleOrder' : 'routeRuleOrder'] ?? [];
      const byId = new Map(planeRules.map((rule) => [rule.id, rule]));
      const out: Rule[] = [];
      for (const id of optimisticOrder[plane] ?? persisted) {
        const rule = byId.get(id);
        if (rule) {
          out.push(rule);
          byId.delete(id);
        }
      }
      out.push(...planeRules.filter((rule) => byId.has(rule.id)));
      return out;
    },
    [routeRules, dnsRules, config, optimisticOrder],
  );

  /**
   * 持久顺序或规则集变了 ⇒ 丢掉乐观顺序（桌面 `RulesScreen.tsx:87` 同一条）。
   * 不丢的话它会**永久**遮住持久顺序：暂存条目被撤销、或另一处改了顺序，列表都不会跟着回来。
   */
  const persistedRouteOrder = (config?.routeRuleOrder ?? []).join('\u0000');
  const persistedDnsOrder = (config?.dnsRuleOrder ?? []).join('\u0000');
  useEffect(
    () => setOptimisticOrder({}),
    [persistedRouteOrder, persistedDnsOrder, routeRules, dnsRules],
  );

  const routeOrdered = useMemo(() => orderedOf('route'), [orderedOf]);
  const dnsOrdered = useMemo(() => orderedOf('dns'), [orderedOf]);
  const activeRulePlane = (segment === 'dns' && dnsTab !== 'rules') || sheetRuleId === null ? undefined
    : segment === 'traffic' ? 'route' : segment === 'dns' ? 'dns' : undefined;
  const { armedRule, confirmRuleDelete } = useRuleDeleteConfirmation(
    confirmation, activeRulePlane, activeRulePlane === 'dns' ? dnsOrdered : routeOrdered,
  );

  const serverNameById = useMemo(() => {
    const m = new Map<string, string>();
    servers.forEach((s) => m.set(s.id, s.name));
    return m;
  }, [servers]);

  const dnsServerNameById = useMemo(() => {
    const names = new Map<string, string>();
    for (const server of config?.dnsServers ?? []) {
      const name =
        server.id === 'builtin-domestic'
          ? tr('settings.dns.builtinDomesticName')
          : server.id === 'builtin-remote'
            ? tr('settings.dns.builtinRemoteName')
            : server.id === 'builtin-bootstrap'
              ? tr('settings.dns.builtinBootstrapName')
              : server.name;
      names.set(server.id, name);
    }
    // 内置「当前网络 DHCP 下发的 DNS」不在 dnsServers 资源表里（生成器按需产出，spec D5）——
    // 不登记名字的话，选了它的 DNS 规则行上会印出保留 id `builtin-netenv-dhcp`（同桌面 `RulesScreen`）。
    names.set(BUILTIN_NETENV_DHCP_ID, netenvDnsDisplayName(t));
    return names;
  }, [config?.dnsServers, tr, t]);

  const dnsGroupNameById = useMemo(
    () => new Map((config?.dnsServerGroups ?? []).map((group) => [group.id, group.name])),
    [config?.dnsServerGroups],
  );

  /* ═══════════ 规则资源（角标输入 + 资源分段的列表本体，一次拉取两处用）═══════════ */

  const [resItems, setResItems] = useState<RuleResourceListItem[]>([]);
  const [resLoading, setResLoading] = useState(true);
  const [resError, setResError] = useState(false);
  const [resProgress, setResProgress] = useState<Record<string, RuleResourceProgress>>({});
  const [resUpdatingAll, setResUpdatingAll] = useState(false);
  const [resUpdatingIds, setResUpdatingIds] = useState<ReadonlySet<string>>(() => new Set());

  const reloadResources = useCallback(async () => {
    try {
      const list = await api.ruleResources.list();
      if (Array.isArray(list)) setResItems(list);
      setResError(!Array.isArray(list));
    } catch {
      setResError(true);
    } finally {
      setResLoading(false);
    }
  }, []);

  // 随 config 变化重拉：在资源分段删/恢复资源会改 config，规则行的「资源缺失」角标要即时反映。
  useEffect(() => {
    void reloadResources();
  }, [reloadResources, config]);

  useEffect(() => {
    let disposed = false;
    const timers = new Set<ReturnType<typeof setTimeout>>();
    const off = api.ruleResources.onProgress((p: RuleResourceProgress) => {
      if (disposed) return;
      setResProgress((prev) => ({ ...prev, [p.id]: p }));
      /*
       * `cancelled` 与 `done` / `error` 同属**终态**：三者都要清进度 + 重拉列表。
       * 漏掉清理 → 取消后那行永远停在进度条上（后端已经中止，界面却还在动 = 假进行中）。
       * 与桌面 `ResourcesScreen.tsx:114-142` 同一条腿、同一个 300ms。
       */
      if (p.status === 'done' || p.status === 'error' || p.status === 'cancelled') {
        const timer = setTimeout(() => {
          timers.delete(timer);
          if (disposed) return;
          setResProgress((prev) => {
            const next = { ...prev };
            delete next[p.id];
            return next;
          });
          void reloadResources();
        }, 300);
        timers.add(timer);
      }
    });
    return () => {
      disposed = true;
      off();
      for (const timer of timers) clearTimeout(timer);
      timers.clear();
    };
  }, [reloadResources]);

  const availableResTags = useMemo(() => availableResourceTagSet(resItems), [resItems]);

  const missingResRoute = useMemo(
    () => resLoading || resError ? new Set<string>() : missingResourceRuleIds(routeOrdered, availableResTags),
    [routeOrdered, availableResTags, resLoading, resError],
  );
  const missingResDns = useMemo(
    () => resLoading || resError ? new Set<string>() : missingResourceRuleIds(dnsOrdered, availableResTags),
    [dnsOrdered, availableResTags, resLoading, resError],
  );

  /* Use backend candidates, never the old report's ExactInline absorbed/covered claim. */
  const [meshRoute, setMeshRoute] = useState<{ report: MeshRouteReport | null; previous: boolean; legacy: boolean }>({
    report: null, previous: false, legacy: false,
  });
  const meshRouteEpoch = useRef(0);
  useEffect(() => {
    const epoch = ++meshRouteEpoch.current;
    setMeshRoute(previous => ({ ...previous, previous: previous.report !== null }));
    void api.config.meshRouteReport().then((raw: unknown) => {
      if (epoch !== meshRouteEpoch.current) return;
      const report = asMeshRouteReport(raw);
      setMeshRoute({ report, previous: false, legacy: report === null });
    }, () => {
      if (epoch !== meshRouteEpoch.current) return;
      setMeshRoute(previous => ({ ...previous, previous: true }));
    });
    return () => {
      meshRouteEpoch.current += 1;
    };
  }, [config, routeRules, meshRouteVersion]);

  const meshRuleHints = useMemo(() => {
    return meshRouteRuleHints(meshRoute.report, config, servers, routeRules, meshRoute.previous, isSmartMode);
  }, [isSmartMode, routeRules, meshRoute, config, servers]);

  const stagedOnlyRoute = useMemo(
    () => stagedOnlyIds(routeRules, diskRouteRules),
    [routeRules, diskRouteRules],
  );
  const stagedOnlyDns = useMemo(() => stagedOnlyIds(dnsRules, diskDnsRules), [dnsRules, diskDnsRules]);

  /* ═══════════ 写路径（与桌面逐条同形，见文件头注的重复登记）═══════════ */

  const commitOrder = useCallback(
    async (plane: 'route' | 'dns', ordered: Rule[]) => {
      const orderKey = plane === 'dns' ? 'dnsRuleOrder' : 'routeRuleOrder';
      clearWriteError(`order:${plane}`);
      const proposedOrder = ordered.map((rule) => rule.id);
      setOptimisticOrder((prev) => ({ ...prev, [plane]: proposedOrder }));
      // 顺序在条目模型里是**整集合的主键序列**，不是某个实体的字段；让它绕过暂存是错的 ——
      // 同一页面里「改规则」进暂存、「拖排序」直落盘，条上的「N 项待保存」就说不清列表现在是什么顺序，
      // 而顺序决定命中优先级。
      /*
       * 闸门的第一个实参必须是**键字面量**（`config-write-wiring.test.ts` 的 T3 形态判据）：
       * 传变量的话，静态分析说不出这次改的是哪个 config 键，去向判定就没人能核。
       * 故这里按平面分支写死两个键，而不是把 `orderKey` 传进去。
       */
      const orderStaged =
        plane === 'dns'
          ? editRoute('dnsRuleOrder', stagingEnabled) === 'staged'
          : editRoute('routeRuleOrder', stagingEnabled) === 'staged';
      if (orderStaged) {
        const result = await submitEdit({
          id: `order:${orderKey}`,
          kind: 'rule',
          label: tr('home.stagedRuleOrder'),
          entityPath: [orderKey],
          nextValue: proposedOrder,
        });
        if (result === 'ignored') {
          setOptimisticOrder((current) =>
            current[plane] === proposedOrder ? { ...current, [plane]: undefined } : current,
          );
        }
        return;
      }
      try {
        const canAnnounce = configWriteFeedback();
        await api.rules.reorder(proposedOrder, plane);
        if (canAnnounce()) toast.success(tr('rules.reorderOk'));
      } catch (err) {
        // 乐观更新的回滚是**静默**的：行弹回原位与「拖拽功能坏了」完全同形。
        // 排序决定命中优先级，用户以为改了实际没改 = 分流按旧优先级跑。必须报。
        console.error('[MobileRulesScreen] reorder failed:', err);
        setOptimisticOrder((prev) => ({ ...prev, [plane]: undefined }));
        toast.error(tr('rules.reorderFail'));
        reportWriteError(`order:${plane}`, tr('rules.reorderFail'));
      }
    },
    [stagingEnabled, submitEdit, tr, clearWriteError, reportWriteError],
  );

  const handleMove = useCallback(
    (plane: 'route' | 'dns', rule: Rule, to: 'up' | 'down' | 'top' | 'bottom') => {
      const list = plane === 'dns' ? dnsOrdered : routeOrdered;
      const from = list.findIndex((r) => r.id === rule.id);
      if (from === -1) return;
      const target =
        to === 'up' ? from - 1 : to === 'down' ? from + 1 : to === 'top' ? 0 : list.length - 1;
      // 边界外 = 空操作（面板里那两颗此时本就 disabled，这里是旁路防御，不发 IPC）。
      if (target < 0 || target >= list.length || target === from) return;
      const ordered = [...list];
      const [moved] = ordered.splice(from, 1);
      ordered.splice(target, 0, moved);
      setSheetRuleId(null);
      void commitOrder(plane, ordered);
    },
    [routeOrdered, dnsOrdered, commitOrder],
  );

  /**
   * 长按拖拽落点的提交（IA §4.13）。与 `handleMove` 是同一条写路径的两个入口 ——
   * 都算出完整的新顺序再交给 `commitOrder`，暂存 / 直落盘 / 乐观回滚三件事只有一份实现。
   */
  const handleReorder = useCallback(
    (plane: 'route' | 'dns', rule: Rule, toIndex: number) => {
      const list = plane === 'dns' ? dnsOrdered : routeOrdered;
      const from = list.findIndex((r) => r.id === rule.id);
      if (from === -1) return;
      const target = Math.min(Math.max(toIndex, 0), list.length - 1);
      if (target === from) return;
      const ordered = [...list];
      const [moved] = ordered.splice(from, 1);
      ordered.splice(target, 0, moved);
      void commitOrder(plane, ordered);
    },
    [routeOrdered, dnsOrdered, commitOrder],
  );

  const handleToggle = useCallback(
    async (plane: 'route' | 'dns', rule: Rule) => {
      const collectionKey = plane === 'dns' ? 'dnsRules' : 'trafficRules';
      const next = toggleRuleEffect(rule, plane);
      if (!next) return;
      clearWriteError(`rule:${rule.id}`);
      const stageRule =
        plane === 'dns'
          ? editRoute('dnsRules', stagingEnabled) === 'staged'
          : editRoute('trafficRules', stagingEnabled) === 'staged';
      if (stageRule) {
        void submitEdit({
          id: `rule:${next.id}`,
          kind: 'rule',
          label: `${tr('rules.editTitle')} ${next.remarks || next.type}`,
          entityPath: [collectionKey, next.id],
          nextValue: next,
        });
        return;
      }
      const prev = plane === 'dns' ? useAppStore.getState().dnsRules : useAppStore.getState().rules;
      const optimistic = prev.map((r) => (r.id === next.id ? next : r));
      useAppStore.setState(plane === 'dns' ? { dnsRules: optimistic } : { rules: optimistic });
      try {
        await api.rules.update(next, plane, rule);
      } catch (err) {
        // 开关弹回原位是静默的。停用了以为停用了、其实规则还在生效 → 必须报。
        console.error('[MobileRulesScreen] toggle failed:', err);
        useAppStore.setState((state) => {
          const current = plane === 'dns' ? state.dnsRules : state.rules;
          const original = prev.find((r) => r.id === next.id);
          const restored = current.map((r) => r === next && original ? original : r);
          return plane === 'dns' ? { dnsRules: restored } : { rules: restored };
        });
        toast.error(tr('rules.saveFailed'));
        // 只回滚不报，开关就是「弹回去了、什么都没说」——与「功能坏了」完全同形。
        reportWriteError(`rule:${rule.id}`, tr('rules.saveFailed'));
      }
    },
    [stagingEnabled, submitEdit, tr, clearWriteError, reportWriteError],
  );

  const handleDuplicate = useCallback(
    async (plane: 'route' | 'dns', rule: Rule) => {
      const collectionKey = plane === 'dns' ? 'dnsRules' : 'trafficRules';
      setSheetRuleId(null);
      clearWriteError(`rule:${rule.id}`);
      try {
        const payload = duplicateRulePayload(rule, tr('rules.copySuffix'));
        const stageRule =
          plane === 'dns'
            ? editRoute('dnsRules', stagingEnabled) === 'staged'
            : editRoute('trafficRules', stagingEnabled) === 'staged';
        if (stageRule) {
          // 前端自铸 id（后端只在落盘那一刻发 id，而条目现在就要一个稳定的实体寻址键）。
          const entityId = crypto.randomUUID();
          void submitEdit({
            id: `rule:${entityId}`,
            kind: 'rule',
            label: `${tr('rules.duplicate')} ${payload.remarks ?? payload.type}`,
            entityPath: [collectionKey, entityId],
            nextValue: { ...payload, id: entityId },
          });
          return;
        }
        const canAnnounce = configWriteFeedback();
        await api.rules.add(payload, plane);
        void loadConfig(true);
        if (canAnnounce()) toast.success(tr('rules.duplicated'));
      } catch (err) {
        console.error('[MobileRulesScreen] duplicate failed:', err);
        toast.error(tr('rules.saveFailed'));
        reportWriteError(`rule:${rule.id}`, tr('rules.saveFailed'));
      }
    },
    [stagingEnabled, submitEdit, loadConfig, tr, clearWriteError, reportWriteError],
  );

  const requestDeleteRule = useCallback(
    (plane: 'route' | 'dns', rule: Rule) => {
      clearWriteError(`rule:${rule.id}`);
      confirmRuleDelete(plane, rule, () => {
        void (async () => {
          try {
            if (await (plane === 'dns' ? deleteDnsRule : deleteRouteRule)(rule)) setSheetRuleId(null);
          } catch (err) {
            console.error('[MobileRulesScreen] delete failed:', err);
            toast.error(tr('rules.deleteFail'));
            // 删除的可见结果就是「这行消失」；静默失败与「按钮失灵」完全同形。
            reportWriteError(`rule:${rule.id}`, tr('rules.deleteFail'));
          }
        })();
      });
    },
    [confirmRuleDelete, deleteDnsRule, deleteRouteRule, tr, clearWriteError, reportWriteError],
  );

  const handleRegionChange = useCallback(
    async (next: RegionRoutingConfig) => {
      const cur = useAppStore.getState().config;
      if (!cur) return;
      clearWriteError('regionRouting');
      const prevRouting = effectiveRegionRouting(cur);
      const regionChanged = prevRouting.region !== next.region;
      const reverseChanged = prevRouting.reverse !== next.reverse;
      if (editRoute('regionRouting', stagingEnabled) === 'staged') {
        void submitEdit({
          id: 'setting:regionRouting',
          kind: 'setting',
          label: next.enabled ? tr(next.reverse ? 'home.stagedRegionProxy' : 'home.stagedRegionDirect', {
            region: tr(`rules.region.${next.region}`),
          }) : tr('home.stagedRegionOff'),
          entityPath: ['regionRouting'],
          nextValue: next,
        });
        return;
      }
      const canAnnounce = configWriteFeedback();
      try {
        await useAppStore.getState().saveConfig({ regionRouting: next });
      } catch (err) {
        // The control keeps the previous value when the write fails.
        console.error('[MobileRulesScreen] regionRouting save failed:', err);
        toast.error(tr('rules.saveFailed'));
        reportWriteError('regionRouting', tr('rules.saveFailed'));
        return;
      }
      // 按钮的选中态只说「选中了」，说不出「选中意味着什么」——这两条 toast 才是语义。
      if (!canAnnounce()) return;
      if (!reverseChanged && regionChanged) {
        const regionName =
          next.region === 'cn'
            ? tr('rules.region.cn')
            : next.region === 'ir'
              ? tr('rules.region.ir')
              : tr('rules.region.ru');
        toast.info(tr('rules.regionPicked', { region: regionName }));
      }
      if (reverseChanged) {
        if (next.reverse) toast.success(tr('rules.reverseOn'));
        else toast.info(tr('rules.reverseOff'));
      }
    },
    [stagingEnabled, submitEdit, tr, clearWriteError, reportWriteError],
  );

  const handleBackToSmart = useCallback(async () => {
    if (!getEffectiveConfig()) return;
    clearWriteError('proxyMode');
    try {
      const canAnnounce = configWriteFeedback();
      if (await useAppStore.getState().updateProxyMode('smart', tr('home.routingSmart')) === 'saved') {
        if (canAnnounce()) toast.success(tr('rules.backToSmartOk'));
      }
    } catch (err) {
      // 失败时那条模式警告仍留在原地 —— 不报的话与「按钮失灵」同形。
      console.error('[MobileRulesScreen] backToSmart failed:', err);
      toast.error(tr('rules.backToSmartFail'));
      reportWriteError('proxyMode', tr('rules.backToSmartFail'));
    }
  }, [tr, clearWriteError, reportWriteError]);

  /* ═══════════ 分段：应用 ═══════════ */

  const presets = useAppPresetsStore((s) => s.presets);
  const presetsFailed = useAppPresetsStore((s) => s.failed);
  const presetsLoading = useAppPresetsStore((s) => s.loading);
  const presetsLoaded = useAppPresetsStore((s) => s.loaded);
  const presetsPending = !config || presetsLoading || (!presetsLoaded && !presetsFailed);
  const loadPresets = useAppPresetsStore((s) => s.loadPresets);
  useEffect(() => {
    void loadPresets();
  }, [loadPresets]);

  const [appCategory, setAppCategory] = useState<string>(APP_CATEGORY_ALL);
  /* 排布档（卡片 / 列表）。与桌面同：纯组件状态，不落盘 —— 它是一个观看偏好，不是配置。 */
  const [preferredAppView, setAppView] = useState<AppView>('cards');
  const screenRef = useRef<HTMLElement>(null);
  const appPolicyLayout = useAppPolicyLayout(screenRef);
  const appSingleColumn = appPolicyLayout === 'portrait-single';
  const appView = appSingleColumn ? 'cards' : preferredAppView;
  const [appSearch, setAppSearch] = useState('');
  const toolbarSearch = useMobileToolbarSearch(appSearch, setAppSearch, segment === 'apps');
  /* 分类 `select-sheet` 的开合态。与本屏其余面板同一套：状态在容器，分段是纯呈现。 */
  const [appCategorySheet, setAppCategorySheet] = useState(false);
  const dismissAppDock = useRef<(() => HTMLButtonElement | void) | null>(null);
  const selectAppCategory = useCallback((next: string) => {
    // Run the ordinary close/reset first, then commit the selected category rather than resetting it.
    const launcher = dismissAppDock.current?.();
    setAppCategory(next);
    // The category sheet still traps focus during this event; focus its surviving launcher after close.
    if (launcher) requestAnimationFrame(() => launcher.focus({ preventScroll: true }));
  }, []);
  const resetSearch = toolbarSearch.reset;
  const resetAppDock = useCallback(() => {
    resetSearch();
    setAppCategory(APP_CATEGORY_ALL);
    setAppCategorySheet(false);
  }, [resetSearch]);
  useEffect(() => {
    if (segment !== 'apps') resetAppDock();
  }, [segment, resetAppDock]);
  /* 打开了策略面板的那一行。单点持有 —— 同屏两个面板同时开是误触面（与资源行同口径）。 */
  const [appPolicySheetId, setAppPolicySheetId] = useState<string | null>(null);

  const allPresets = useMemo(() => {
    // Older backups may contain desktop-only presets. Keep the list and its counts in sync.
    const custom = config?.customAppPresets?.filter((preset) => hasAppPresetMatch(
      preset.geositeTags ?? [], preset.geoipTags ?? [], mobileOs === 'android' ? preset.packageNames ?? [] : [],
    ));
    return mergeAppPresets(presets ?? [], custom);
  }, [presets, config?.customAppPresets, mobileOs]);
  /** 内置预设的 id 集合。自定义应用的 `labelKey` 就是用户填的名字本身，内置的才走 `rules.apps.*`。 */
  const builtinPresetIds = useMemo(() => new Set((presets ?? []).map((p) => p.id)), [presets]);
  const appRuleById = useMemo(() => {
    const m = new Map<string, AppRule>();
    for (const rule of config?.appRules ?? []) m.set(rule.appId, rule);
    return m;
  }, [config?.appRules]);

  /**
   * 应用策略的显示文案与配色 —— 与桌面 `appPolicyView`（`AppPolicyScreen.tsx:787-804`）**逐条同义**。
   * 两处易漂且都会显示错值：
   *  · `action==='proxy'` 但**没指定节点** = 快选「默认代理」的落盘形态 ⇒ 显示「跟随全局」，不是「默认代理」；
   *  · 指定了节点但节点**已删** ⇒ 显示「指定节点」，不是回落成别的词。
   */
  const appPolicyOf = useCallback(
    (rule: AppRule | undefined): { text: string; tone: AppRowModel['policyTone']; value: string } => {
      if (!rule) return { text: tr('appPolicy.followGlobal'), tone: 'follow', value: 'follow' };
      if (appRuleDisabled(rule)) return { text: tr('rules.disabledBadge'), tone: 'follow', value: 'disabled' };
      if (rule.action === 'direct') {
        return { text: tr('appPolicy.action.direct'), tone: 'direct', value: 'direct' };
      }
      if (rule.action === 'block') {
        return { text: tr('appPolicy.action.block'), tone: 'block', value: 'block' };
      }
      if (rule.targetAutoSelect) return { text: autoSelectTargetLabel(config, rule.targetAutoSelect, tr), tone: 'proxy', value: autoSelectChoice(rule.targetAutoSelect) };
      if (rule.targetServerId) {
        const name = serverNameById.get(rule.targetServerId);
        /* 节点已删时文案退回「指定节点」，但**值仍指向那个 id** —— 选择器据此在列表里勾它，
           勾不到就一个都不勾（那正是「这个节点没了」该有的表现），而不是错勾成跟随全局。 */
        return {
          text: name ?? tr('appPolicy.summary.node'),
          tone: 'proxy',
          value: `node:${rule.targetServerId}`,
        };
      }
      return { text: tr('appPolicy.followGlobal'), tone: 'proxy', value: 'follow' };
    },
    [serverNameById, tr, config],
  );

  const appCategories = useMemo(
    () =>
      sortAppCategories(
        APP_CATEGORY_KEYS.map((key) => ({ key, label: tr(`appPolicy.cat.${key}`) })),
        i18n.language,
      ),
    [tr, i18n.language],
  );

  const appGroups = useMemo(() => {
    const needle = appSearch.trim().toLowerCase();
    const rows: AppRowModel[] = [];
    for (const preset of allPresets) {
      if (appCategory !== APP_CATEGORY_ALL && preset.category !== appCategory) continue;
      const name = appPresetLabel(t, preset.labelKey, preset.id, !builtinPresetIds.has(preset.id));
      const packages = mobileOs === 'android' ? preset.packageNames?.join(' · ') : undefined;
      if (
        needle !== '' &&
        !name.toLowerCase().includes(needle) &&
        !(packages ?? '').toLowerCase().includes(needle)
      ) {
        continue;
      }
      const policy = appPolicyOf(appRuleById.get(preset.id));
      rows.push({
        id: preset.id,
        name,
        emoji: preset.emoji,
        iconUrl: preset.iconUrl,
        packages,
        geositeTags: preset.geositeTags,
        geoipTags: preset.geoipTags,
        policyText: policy.text,
        policyTone: policy.tone,
        policyValue: policy.value,
        /* 「是不是自定义」与显示名走**同一个判据**（`builtinPresetIds`）：另起一条会在
           内置表加载失败那一刻分叉 —— 那时每一条都会被判成自定义，于是每一条都长出删除键。 */
        isCustom: !builtinPresetIds.has(preset.id),
        category: preset.category,
      });
    }
    const byCat = new Map<string, AppRowModel[]>();
    for (const row of rows) {
      const bucket = byCat.get(row.category);
      if (bucket) bucket.push(row);
      else byCat.set(row.category, [row]);
    }
    return [...byCat.entries()]
      .map(([key, list]) => ({
        key,
        label: tr(`appPolicy.cat.${key}`),
        rows: [...list].sort((a, b) => compareLabel(a.name, b.name, i18n.language)),
      }))
      .sort((a, b) => compareLabel(a.label, b.label, i18n.language));
  }, [allPresets, mobileOs, appCategory, appSearch, appPolicyOf, appRuleById, builtinPresetIds, t, tr, i18n.language]);

  const appSummary = useMemo(() => {
    let follow = 0;
    let node = 0;
    let direct = 0;
    let block = 0;
    // 与桌面 `AppPolicyScreen.tsx:203-217` 逐条同义：**无显式规则 / 规则未启用 /
    // action=proxy 但未指定节点** 三种都归「跟随全局」（即视觉默认态），五路恒和为 total。
    for (const preset of allPresets) {
      const rule = appRuleById.get(preset.id);
      const action = rule?.enabled ? rule.action : undefined;
      if (action === 'direct') direct += 1;
      else if (action === 'block') block += 1;
      else if (action === 'proxy' && (rule?.targetServerId || rule?.targetAutoSelect)) node += 1;
      else follow += 1;
    }
    return { total: allPresets.length, follow, node, direct, block };
  }, [allPresets, appRuleById]);

  /** `undefined` = 开（兼容老配置）。与桌面 `AppPolicyScreen.tsx:117` 逐字同义 —— 写成 `=== true`
   *  会让老配置在移动端显示「总开关关闭」，而分流其实正在生效。 */
  const appMasterEnabled = config?.appRoutingEnabled !== false;
  const toggleAppMaster = useCallback(async () => {
    const next = !appMasterEnabled;
    const label = tr(next ? 'home.stagedAppRoutingOn' : 'home.stagedAppRoutingOff');
    clearWriteError('appRoutingEnabled');
    if (editRoute('appRoutingEnabled', stagingEnabled) === 'staged') {
      void submitEdit({
        id: 'setting:appRoutingEnabled',
        kind: 'setting',
        label,
        entityPath: ['appRoutingEnabled'],
        nextValue: next,
      });
      return;
    }
    try {
      const canAnnounce = configWriteFeedback();
      await useAppStore.getState().saveConfig({ appRoutingEnabled: next });
      if (canAnnounce()) toast.success(tr('common.savedValue', { value: label }));
    } catch (err) {
      console.error('[MobileRulesScreen] appRoutingEnabled save failed:', err);
      toast.error(tr('appPolicy.masterToggleFail'));
      reportWriteError('appRoutingEnabled', tr('appPolicy.masterToggleFail'));
    }
  }, [appMasterEnabled, stagingEnabled, submitEdit, tr, clearWriteError, reportWriteError]);

  /**
   * 策略选择器的候选：**一组策略 + 若干组按订阅折叠的节点**，与桌面 `PolicySelector` 同形
   * （`AppPolicyScreen.tsx:924-994`：`mm-lbl` 策略三项 + `mm-sep` + `ns-grp` 分组 + `mi ns-node`）。
   *
   * 分组与默认展开集复用 `domain/server-grouping` 的两个函数 —— 与规则表单的「目标出站」、
   * 桌面三处选择器读的是**同一份**判据。自建 / 组网组的 `name` 是占位符，按布尔本地化。
   */
  const appNodeGroups = useMemo(
    () => groupServersBySubscription(servers, config?.subscriptions ?? []),
    [servers, config?.subscriptions],
  );
  const appPolicyGroups: CselGroup[] = useMemo(
    () => [
      {
        label: tr('appPolicy.policy'),
        options: [
          { value: 'follow', label: tr('appPolicy.followGlobal') },
          { value: 'direct', label: tr('appPolicy.action.direct') },
          /* 动作标签轴：「阻断」恒 `--err`，走 `danger` 通道而不是在本屏刷一层红。 */
          { value: 'block', label: tr('appPolicy.action.block'), danger: true },
        ],
      },
      ...(config?.autoSelectEnabled ? [{ label: tr('autoSelect.auto'), options: [{ value: autoSelectChoice({ scope: 'global' }), label: autoSelectTargetLabel(config, { scope: 'global' }, tr) }] }] : []),
      ...appNodeGroups.map((group) => ({
        id: group.id,
        label: group.isManual
          ? tr('nodes.tab.manual')
          : group.isMesh
            ? tr('nodes.tab.mesh')
            : group.name,
        options: [ ...(config?.autoSelectEnabled && group.servers.length ? [{ value: autoSelectChoice(autoSelectTarget(group)), label: autoSelectTargetLabel(config, autoSelectTarget(group), tr) }] : []), ...group.servers.map((server) => ({
          value: `node:${server.id}`,
          label: server.name,
        }))],
      })),
    ],
    [appNodeGroups, tr, config],
  );
  /** 面板打开的那一行当前选中的节点（非节点档为 undefined ⇒ 全折叠，**不猜第一组**）。 */
  const appPolicyOpenGroups = useMemo(() => {
    const row = appGroups.flatMap((group) => group.rows).find((r) => r.id === appPolicySheetId);
    const nodeId = row?.policyValue.startsWith('node:') === true
      ? row.policyValue.slice(5)
      : undefined;
    return defaultOpenGroupIds(appNodeGroups, nodeId);
  }, [appGroups, appPolicySheetId, appNodeGroups]);

  /**
   * 落一档应用策略 —— 与桌面 `AppPolicyScreen.tsx:225 applyRule` / `:259 setAppPolicy` 同一条写路径
   * （`mutateConfigEntities` + `appRules` 暂存闸门）。
   *
   * 🔴 **落盘形态不在这里拼**，由 `./app-policy-write` 的 `appRuleForPick` 给：那是一条跨语言契约的
   * UI 端（`inbounds.rs:717` 是另一端），拼在这里就只剩「正则去认一段对象字面量」这一种判法。
   * 两处刻意的差别（`follow` 写成 proxy+无节点、`enabled` 恒 true）连同理由都写在那个模块里。
   *
   * 写入失败在对应应用行保留错误，写入成功使用全局 toast。
   */
  const handleAppPolicyPick = useCallback(
    async (appId: string, pick: AppPolicyWritablePick, targetServerId?: string | AutoSelectTarget) => {
      setAppPolicySheetId(null);
      clearWriteError(`appRule:${appId}`);
      const next: AppRule = appRuleForPick(appId, pick, targetServerId);
      const preset = allPresets.find((p) => p.id === appId);
      const name =
        preset != null
          ? appPresetLabel(t, preset.labelKey, preset.id, !builtinPresetIds.has(preset.id))
          : appId;
      const label = `${tr('home.stagedAppPolicy', { name })} · ${appPolicyOf(next).text}`;
      /* 配置暂存闸门：`appRules` 是 UserConfig 字段（Class B），条目按 **appId** 寻址。 */
      if (editRoute('appRules', stagingEnabled) === 'staged') {
        void submitEdit({
          id: `appRule:${appId}`,
          kind: 'appRule',
          label,
          entityPath: ['appRules', appId],
          nextValue: next,
        });
        return;
      }
      try {
        const canAnnounce = configWriteFeedback();
        await useAppStore
          .getState()
          .mutateConfigEntities([{ collection: 'appRules', entityId: appId, value: next }]);
        if (canAnnounce()) toast.success(tr('common.savedValue', { value: label }));
      } catch (err) {
        // 写失败时 store 未 patch ⇒ 触发器停在旧档，与「面板点了没反应」同形，必须报。
        console.error('[MobileRulesScreen] appRule save failed:', err);
        reportWriteError(`appRule:${appId}`, tr('appPolicy.policyUpdateFail'));
      }
    },
    [
      allPresets,
      builtinPresetIds,
      appPolicyOf,
      stagingEnabled,
      submitEdit,
      t,
      tr,
      clearWriteError,
      reportWriteError,
    ],
  );

  /**
   * 删除一个自定义应用。
   *
   * 🔴 **预设与它的 appRule 必须在同一个事务里删**（同桌面 `removeCustomApp`）：
   * 只删预设会在盘上留一条指向不存在应用的孤儿规则 —— 它不会报错、不会显示，
   * 而 route builder 照样按它发一条 `rule_set` 规则。暂存腿同理，两条条目共用一个 `groupId`。
   */
  const requestRemoveCustomApp = useCallback(
    (appId: string) => {
      clearWriteError(`appRule:${appId}`);
      const preset = allPresets.find((candidate) => candidate.id === appId);
      const name =
        preset != null
          ? appPresetLabel(t, preset.labelKey, preset.id, !builtinPresetIds.has(preset.id))
          : appId;
      const hasRule = appRuleById.has(appId);
      const label = tr('home.stagedAppRemove', { name });
      confirmTwice(`${APP_REMOVE_PREFIX}${appId}`, () => {
        if (editRoute('customAppPresets', stagingEnabled) === 'staged') {
          const groupId = `appRemove:${appId}`;
          const first: StagedEntry = {
            id: `appPreset:${appId}`,
            kind: 'appPreset',
            label,
            entityPath: ['customAppPresets', appId],
            nextValue: null,
            groupId,
          };
          const related: StagedEntry[] = hasRule
            ? [{
              id: `appRule:${appId}`,
              kind: 'appRule',
              label: tr('home.stagedAppRuleRemove', { name }),
              entityPath: ['appRules', appId],
              nextValue: null,
              groupId,
            }]
            : [];
          void submitEdit(first, ...related);
          return;
        }
        void (async () => {
          try {
            const canAnnounce = configWriteFeedback();
            await useAppStore.getState().mutateConfigEntities([
              { collection: 'customAppPresets', entityId: appId, value: null },
              ...(hasRule
                ? [{ collection: 'appRules' as const, entityId: appId, value: null }]
                : []),
            ]);
            if (canAnnounce()) toast.info(tr('common.savedValue', { value: label }));
          } catch (err) {
            console.error('[MobileRulesScreen] remove custom app failed:', err);
            reportWriteError(`appRule:${appId}`, tr('appPolicy.removeFail'));
          }
        })();
      });
    },
    [
      allPresets,
      appRuleById,
      builtinPresetIds,
      confirmTwice,
      stagingEnabled,
      submitEdit,
      t,
      tr,
      clearWriteError,
      reportWriteError,
    ],
  );

  /* ═══════════ 分段：资源 ═══════════ */

  const [resSource, setResSource] = useState<ResourceSource>('all');

  /**
   * 暂存里已被删除的资源要从展示面消失。后端列表反映的是**磁盘**与文件状态，而暂存删除还没落盘 ——
   * 不过滤的话，用户点了删、条上记了一笔「待保存」，行却还在，读作「删除没生效」。
   * 内置 geo 不在 `config.ruleResources` 里，恒保留（与桌面 `ResourcesScreen.tsx:148-157` 同）。
   */
  const effectiveResourceIds = useMemo(
    () => (config == null ? null : new Set((config.ruleResources ?? []).map((r) => r.id))),
    [config],
  );

  const { resourceGroups, resourceSourceCounts } = useMemo(() => {
    const counts = { all: 0, builtin: 0, external: 0 };
    const byCat = new Map<string, ResourceRowModel[]>();
    const dnsReferences = dnsResourceRules(config, dnsRules);
    for (const item of resItems) {
      if (
        effectiveResourceIds !== null &&
        item.builtin !== true &&
        !effectiveResourceIds.has(item.id)
      ) {
        continue;
      }
      counts.all++;
      counts[item.builtin === true ? 'builtin' : 'external']++;
      if (resSource === 'builtin' && item.builtin !== true) continue;
      if (resSource === 'external' && item.builtin === true) continue;
      const progress = resProgress[item.id];
      const refs = resourceRefs(
        item.id,
        routeRules,
        config?.appRules ?? [],
        presets ?? [],
        config?.customAppPresets,
        dnsReferences,
      );
      const row: ResourceRowModel = {
        id: item.id,
        name: item.name,
        builtin: item.builtin === true,
        references: refs.length,
        refDetails: refs,
        progress:
          progress?.status === 'downloading' || progress?.status === 'queued'
            ? (progress.percent ?? 0) / 100
            : undefined,
        failed: progress?.status === 'error',
        cancelled: progress?.status === 'cancelled',
        /* `data-contract.json#sources.rule-resources`（2026-09-06 登记）。原样透传，
           不在这里做「没有就填 0」那种补全 —— 格式化与缺席兜底都在分段里，只有一处。 */
        size: item.size,
        updatedAt: item.downloadedAt,
      };
      const key = categoryLabel(item.category, tr('resources.categoryCustom'));
      const bucket = byCat.get(key);
      if (bucket) bucket.push(row);
      else byCat.set(key, [row]);
    }
    return { resourceGroups: [...byCat.entries()].map(([key, rows]) => ({ key, label: key, rows })), resourceSourceCounts: counts };
  }, [resItems, resSource, resProgress, routeRules, dnsRules, config, presets, tr, effectiveResourceIds]);

  const handleUpdateAll = useCallback(async () => {
    if (resUpdatingAll || resUpdatingIds.size > 0) return;
    setResUpdatingAll(true);
    clearWriteError('res:all');
    toast.info(() => i18n.t('resources.updateAllStarted'), { key: 'resource-update-all', sticky: true });
    try {
      const feedback = resourceUpdateFeedback(
        resourceUpdateOutcome(await api.ruleResources.updateAll(), new Set(resItems.map((item) => item.id)).size), i18n.t,
      );
      if (feedback.tone === 'error') {
        toast.error(feedback.text, undefined, { key: 'resource-update-all' });
        reportWriteError('res:all', feedback.text);
      } else toast[feedback.tone](feedback.text, { key: 'resource-update-all' });
    } catch (err) {
      console.error('[MobileRulesScreen] updateAll failed:', err);
      const message = () => i18n.t('resources.updateAllFailed');
      toast.error(message, undefined, { key: 'resource-update-all' });
      reportWriteError('res:all', message);
    } finally {
      setResUpdatingAll(false);
      void reloadResources();
    }
  }, [reloadResources, i18n, clearWriteError, reportWriteError, resItems, resUpdatingAll, resUpdatingIds]);

  const handleUpdateOne = useCallback(
    async (id: string) => {
      const item = resItems.find((r) => r.id === id);
      if (!item) return;
      if (resUpdatingAll || resUpdatingIds.has(id)) return;
      setResUpdatingIds((prev) => new Set(prev).add(id));
      clearWriteError(`res:${id}`);
      try {
        // 内置与外置是**两条不同的更新腿**（内置按 name 走出厂源，外置按 id 重下）。
        const result = item.builtin === true
          ? await api.ruleResources.updateBuiltin(item.name)
          : await api.ruleResources.redownload(item.id);
        const feedback = resourceUpdateFeedback(resourceUpdateOutcome([result], 1), i18n.t);
        toast[feedback.tone](feedback.text);
        if (feedback.tone === 'error') reportWriteError(`res:${id}`, feedback.text);
      } catch (err) {
        console.error('[MobileRulesScreen] update failed:', err);
        const message = () => i18n.t('resources.updateFailed');
        toast.error(message);
        reportWriteError(`res:${id}`, message);
      } finally {
        setResUpdatingIds((prev) => { const next = new Set(prev); next.delete(id); return next; });
        void reloadResources();
      }
    },
    [resItems, reloadResources, i18n, clearWriteError, reportWriteError, resUpdatingAll, resUpdatingIds],
  );

  const handleCancelRes = useCallback(
    async (id: string) => {
      clearWriteError(`res:${id}`);
      try {
        // 后端返回被真正中断的传输数；0 = 下载在这次点击之前就已经结束（不是失败）。
        // **必须容忍 null 信封**（同桌面 `ResourcesScreen.tsx:259`）：不守的话正常回包解构就抛，
        // 一路走到 catch 报「取消失败」——报了个假失败。
        const result = await api.ruleResources.cancel(id);
        if (result?.cancelled === 0) toast.info(() => i18n.t('resources.cancelAlreadyDone'));
      } catch (err) {
        console.error('[MobileRulesScreen] cancel failed:', err);
        const message = () => i18n.t('resources.cancelFailed');
        toast.error(message);
        reportWriteError(`res:${id}`, message);
      } finally {
        void reloadResources();
      }
    },
    [reloadResources, i18n, clearWriteError, reportWriteError],
  );

  const handleDeleteRes = useCallback(
    (id: string) => {
      clearWriteError(`res:${id}`);
      confirmTwice(`${RES_DEL_PREFIX}${id}`, () => {
        /*
         * **暂存分流不能少**（桌面 `ResourcesScreen.tsx:220-230`）：`ruleResources` 是 Class B，
         * 命中暂存腿时只记一条「删除意图」（`nextValue: null`），真正的 unlink 留到 Apply。
         * 少了这一支 = 暂存开着也直接把盘上的规则文件删了，而条上一个字都没有 —— 而且
         * `config-write-wiring` 那道门是**按文件**查 `editRoute(...)==='staged'` 的，
         * 同文件别处有它就绿，抓不到这一处。
         */
        const item = resItems.find((r) => r.id === id);
        if (editRoute('ruleResources', stagingEnabled) === 'staged') {
          void submitEdit({
            id: `resource:${id}`,
            kind: 'resource',
            label: `${tr('common.delete')} ${item?.name ?? id}`,
            entityPath: ['ruleResources', id],
            nextValue: null,
          });
          return;
        }
        void (async () => {
          try {
            const canAnnounce = configWriteFeedback();
            await api.ruleResources.delete(id, true);
            if (canAnnounce()) toast.info(() => i18n.t('resources.deleteDone'));
          } catch (err) {
            console.error('[MobileRulesScreen] delete resource failed:', err);
            const message = () => i18n.t('resources.deleteFail');
            toast.error(message);
            reportWriteError(`res:${id}`, message);
          } finally {
            void reloadResources();
          }
        })();
      });
    },
    [
      confirmTwice,
      reloadResources,
      i18n,
      tr,
      clearWriteError,
      reportWriteError,
      resItems,
      stagingEnabled,
      submitEdit,
    ],
  );

  /**
   * 重置内置资源 —— 一键覆盖 geosite + geoip **两类全部**内置资源，故走原地二次确认。
   * 传 `'all'`：后端对无法识别的 tag 走两类全重置，传 `'geosite'` 会静默漏掉内置 GeoIP。
   */
  const handleResetBuiltin = useCallback(() => {
    clearWriteError('res:reset');
    confirmTwice(GEO_RESET_KEY, () => {
      void (async () => {
        try {
          const canAnnounce = configWriteFeedback();
          const outcome = await resetBuiltinRuleResources(useAppStore.getState().refreshProxyStatus);
          if (outcome === 'unconfirmed') toast.warning(() => i18n.t('resources.repairBuiltinUnconfirmed'));
          else if (outcome === 'online' && canAnnounce()) toast.success(() => i18n.t('resources.resetBuiltinDone'));
        } catch (err) {
          console.error('[MobileRulesScreen] resetBuiltin failed:', err);
          const message = () => builtinRuleRepairErrorText(err, i18n.t);
          toast.error(message);
          reportWriteError('res:reset', message);
        } finally {
          void reloadResources();
        }
      })();
    });
  }, [confirmTwice, reloadResources, i18n, clearWriteError, reportWriteError]);

  /* ═══════════ 二级页：DNS 服务器 / 分组 ═══════════ */

  /*
   * DNS 资源的读与写**都走设置页那条 `useConfig()` 漏斗**（与桌面 `DnsPolicyWorkspace` 1:1）：
   * 暂存 / 写盘 / 失败回滚只有一条路径，不在规则屏另造一套保存协议。
   *
   * ⚠️ 读也走它，不只是写：patch 的入参是「在**基准**上改一个字段的整份数组」。
   * 展示读一个源、写的基准取另一个源，就等于让基准跟着展示口径漂 —— 两个源今天恰好同值，
   * 不代表明天还同值（它们各自的合成时机不同）。同源是这条腿的前提，不是风格。
   */
  const {
    config: dnsConfig,
    update: updateConfig,
    loading: configLoading,
    error: configError,
    reload: reloadConfig,
  } = useConfig();

  /* 引用图与**写腿读同一个源**（`dnsConfig`）：展示读一个源、判据取另一个，
     两个源今天恰好同值不代表明天还同值（它们各自的合成时机不同）。 */
  const dnsServerRows = useMemo<DnsResourceRow[]>(
    () => dnsConfig == null ? [] :
      (dnsConfig.dnsServers ?? []).map((server) => ({
        id: server.id,
        name: dnsServerNameById.get(server.id) ?? server.name,
        description: tr(`settings.dns.serverType_${server.type}`),
        enabled: server.enabled !== false,
        /* 内置判据走共享的 `isProtectedDnsServer`，不用 `id.startsWith('builtin-')` 猜：
           那个前缀只是命名习惯，而「哪三个不许删」是一张白名单。 */
        builtin: isProtectedDnsServer(server.id),
        references: dnsServerReferences(dnsConfig, server.id),
      })),
    [dnsConfig, dnsServerNameById, tr],
  );

  const dnsGroupRows = useMemo<DnsResourceRow[]>(
    () => dnsConfig == null ? [] :
      (dnsConfig.dnsServerGroups ?? []).map((group) => ({
        id: group.id,
        name: group.name,
        description: tr(
          group.mode === 'race' ? 'settings.dns.groupRace' : 'settings.dns.groupFallback',
        ),
        enabled: group.enabled !== false,
        references: dnsGroupReferences(dnsConfig, group.id),
      })),
    [dnsConfig, tr],
  );

  /*
   * ⚠️ 两个开关都必须 `await` + `catch`，且要 `throwOnError: true`。
   * `useConfig().update` 的缺省行为是**自己把失败吞进 toast 并回滚**（`use-config.ts:356-374`）——
   * 而移动端的 toast 是个 console ⇒ 不 opt-in 抛错的话，开关会自己弹回去、一个字都没有。
   */
  const toggleDnsServer = useCallback(
    (id: string, next: boolean) => {
      clearWriteError(`dnsres:${id}`);
      void (async () => {
        try {
          await updateConfig(
            {
              dnsServers: (dnsConfig?.dnsServers ?? []).map((s) =>
                s.id === id ? { ...s, enabled: next } : s,
              ),
            },
            { throwOnError: true },
          );
        } catch (err) {
          console.error('[MobileRulesScreen] dns server toggle failed:', err);
          reportWriteError(`dnsres:${id}`, configSaveErrorText(err, tr));
        }
      })();
    },
    [updateConfig, dnsConfig?.dnsServers, clearWriteError, reportWriteError, tr],
  );

  const toggleDnsGroup = useCallback(
    (id: string, next: boolean) => {
      clearWriteError(`dnsres:${id}`);
      void (async () => {
        try {
          await updateConfig(
            {
              dnsServerGroups: (dnsConfig?.dnsServerGroups ?? []).map((g) =>
                g.id === id ? { ...g, enabled: next } : g,
              ),
            },
            { throwOnError: true },
          );
        } catch (err) {
          console.error('[MobileRulesScreen] dns group toggle failed:', err);
          reportWriteError(`dnsres:${id}`, configSaveErrorText(err, tr));
        }
      })();
    },
    [updateConfig, dnsConfig?.dnsServerGroups, clearWriteError, reportWriteError, tr],
  );

  /**
   * 删除一条 DNS 服务器 / 分组。**三道闸，顺序不可调**（逐条同桌面
   * `DnsPolicyWorkspace.tsx#requestDeleteDnsServer`）：
   *
   *  ① **内置保护** —— 三个内置服务器整条不许删（它们是引导链与两条默认解析腿的载体）。
   *     UI 上那一行本来就不画删除键，这里是旁路防御：「UI 拦住了」不等于「写路径拦住了」。
   *  ② **被引用则拒绝** —— 不是级联删、也不是弹窗问，而是**不删并说清被谁占着**。
   *     引用图走共享的 `dnsServerReferences` / `dnsGroupReferences`（`dns-resource-logic`），
   *     与行上那个引用数是同一份判据 ⇒ 角标显示 0 的行必然删得掉，显示 N 的必然删不掉。
   *     理由落**行内**（本屏机制：`reportWriteError`），不是屏顶飘一条。
   *  ③ **二次确认** —— `confirmTwice` + `.confirming` 类，与规则行 / 资源行同一条契约。
   */
  const requestDeleteDnsServer = useCallback(
    (id: string) => {
      if (isProtectedDnsServer(id)) return;
      clearWriteError(`dnsres:${id}`);
      const refs = dnsConfig == null ? [] : dnsServerReferences(dnsConfig, id);
      if (refs.length > 0) {
        reportWriteError(
          `dnsres:${id}`,
          tr('settings.dns.resourceInUseDesc', {
            refs: refs
              .map((reference) => dnsResourceReferenceText(reference, tr))
              .join(tr('common.listSeparator')),
          }),
        );
        return;
      }
      confirmTwice(`${DNS_SRV_DEL_PREFIX}${id}`, () => {
        void (async () => {
          try {
            await updateConfig(
              { dnsServers: (dnsConfig?.dnsServers ?? []).filter((server) => server.id !== id) },
              { throwOnError: true },
            );
          } catch (err) {
            console.error('[MobileRulesScreen] dns server delete failed:', err);
            reportWriteError(`dnsres:${id}`, configSaveErrorText(err, tr));
          }
        })();
      });
    },
    [dnsConfig, updateConfig, confirmTwice, tr, clearWriteError, reportWriteError],
  );

  const requestDeleteDnsGroup = useCallback(
    (id: string) => {
      clearWriteError(`dnsres:${id}`);
      const refs = dnsConfig == null ? [] : dnsGroupReferences(dnsConfig, id);
      if (refs.length > 0) {
        reportWriteError(
          `dnsres:${id}`,
          tr('settings.dns.resourceInUseDesc', {
            refs: refs
              .map((reference) => dnsResourceReferenceText(reference, tr))
              .join(tr('common.listSeparator')),
          }),
        );
        return;
      }
      confirmTwice(`${DNS_GRP_DEL_PREFIX}${id}`, () => {
        void (async () => {
          try {
            await updateConfig(
              {
                dnsServerGroups: (dnsConfig?.dnsServerGroups ?? []).filter(
                  (group) => group.id !== id,
                ),
              },
              { throwOnError: true },
            );
          } catch (err) {
            console.error('[MobileRulesScreen] dns group delete failed:', err);
            reportWriteError(`dnsres:${id}`, configSaveErrorText(err, tr));
          }
        })();
      });
    },
    [dnsConfig, updateConfig, confirmTwice, tr, clearWriteError, reportWriteError],
  );

  /* ═══════════ 网络场景（spec §6.1 / §6.2）═══════════ */

  /*
   * 场景集合的读与写同 DNS 资源那一条腿：`useConfig()` 漏斗（桌面 `NetworkProfilePanel` 同一条），
   * 展示与 patch 的基准同源。「当前 Wi-Fi 是否匹配」由后端报告，界面只显示。
   */
  const networkProfiles = useMemo(() => dnsConfig?.networkProfiles ?? [], [dnsConfig?.networkProfiles]);
  const [wifiPermissionRevision, setWifiPermissionRevision] = useState(0);
  const { resolved: resolvedProbes, wifiPermissionGranted } = useResolvedProbes(dnsConfig, wifiPermissionRevision);

  const networkProfileRows = useMemo<NetworkProfileRowModel[]>(
    () =>
      networkProfiles.map((profile) => {
        const refs = profileRefCounts(profile.id, routeRules, dnsRules);
        const summary = criteriaSummary(profile);
        const status = profileRowStatus(profile, resolvedProbes);
        return {
          id: profile.id,
          name: profile.name,
          enabled: profile.enabled,
          summary,
          refs: refs.route + refs.dns > 0
            ? tr('rules.networkProfile.refs', { route: refs.route, dns: refs.dns })
            : tr('resources.unreferenced'),
          unavailable: status.state === 'unavailable' ? tr(status.messageKey) : undefined,
          wifiOverlaps: networkProfileWifiOverlaps(profile, networkProfiles),
          match: status.state === 'ok'
            ? { state: status.match, text: tr(PROFILE_MATCH_KEYS[status.match]) }
            : undefined,
        };
      }),
    [networkProfiles, routeRules, dnsRules, resolvedProbes, tr],
  );

  const recheckWifiPermission = useCallback(() => setWifiPermissionRevision((revision) => revision + 1), []);

  /** 被拒不算异常：权限块自己换成提醒与「打开 Android 设置」；这里只回报真正的失败。 */
  async function requestProfileWifiPermission(): Promise<boolean | null> {
    const key = 'networkProfileWifiPermission';
    clearWriteError(key);
    try {
      const { granted } = await api.networkProfile.requestWifiPermission();
      if (granted) recheckWifiPermission();
      return granted === true;
    } catch {
      reportWriteError(key, tr('rules.networkProfile.wifiPermissionFailed'));
      return null;
    }
  }

  async function openProfileWifiSettings(): Promise<boolean> {
    const key = 'networkProfileWifiPermission';
    clearWriteError(key);
    try {
      await api.networkProfile.openWifiLocationSettings();
      return true;
    } catch {
      reportWriteError(key, tr('rules.networkProfile.wifiSettingsOpenFailed'));
      return false;
    }
  }

  /** 启停一个场景。与 DNS 资源开关同一条理由：`await` + `throwOnError`，失败落在这一行上。 */
  const toggleNetworkProfile = useCallback(
    (id: string, next: boolean) => {
      clearWriteError(`np:${id}`);
      void (async () => {
        try {
          await updateConfig(
            { networkProfiles: networkProfiles.map((p) => (p.id === id ? { ...p, enabled: next } : p)) },
            { throwOnError: true },
          );
        } catch (err) {
          console.error('[MobileRulesScreen] network profile toggle failed:', err);
          reportWriteError(`np:${id}`, tr('common.saveFailed'));
        }
      })();
    },
    [updateConfig, networkProfiles, clearWriteError, reportWriteError, tr],
  );

  /**
   * 删除一个场景。叠一层确认面板，正文说清后果：有规则在用 ⇒「N 条规则将停止生效」
   * （spec §6.2；规则本身不动，悬空引用按 fail-closed 不生成，§3.4-2）；没人用 ⇒「未引用」（同 DNS 资源口径）。
   */
  const requestDeleteNetworkProfile = useCallback(
    (id: string) => {
      const profile = networkProfiles.find((p) => p.id === id);
      if (profile === undefined) return;
      clearWriteError(`np:${id}`);
      const refs = profileRefCounts(id, routeRules, dnsRules);
      const inUse = refs.route + refs.dns;
      const confirmId = openMobileForm({
        kind: 'confirm',
        payload: {
          title: (tr) => `${tr('common.delete')} ${profile.name}`,
          message: (tr) => inUse > 0 ? tr('rules.networkProfile.deleteRefsWarn', { count: inUse }) : tr('resources.unreferenced'),
          confirmLabel: (tr) => tr('common.delete'),
          danger: true,
          onConfirm: () => {
            closeMobileForm(confirmId);
            void (async () => {
              try {
                await updateConfig(
                  { networkProfiles: networkProfiles.filter((p) => p.id !== id) },
                  { throwOnError: true },
                );
              } catch (err) {
                console.error('[MobileRulesScreen] network profile delete failed:', err);
                reportWriteError(`np:${id}`, tr('common.saveFailed'));
              }
            })();
          },
        },
      });
    },
    [networkProfiles, routeRules, dnsRules, updateConfig, clearWriteError, reportWriteError, tr],
  );

  const writeDnsDefault = useCallback(async (id: string, patch: Parameters<typeof updateConfig>[0]) => {
    clearWriteError(id);
    try {
      await updateConfig(patch, { throwOnError: true });
    } catch (err) {
      reportWriteError(id, configSaveErrorText(err, tr));
    }
  }, [clearWriteError, reportWriteError, tr, updateConfig]);

  /** `hostsFirst` 的「未命中后的服务器」那一行（桌面 `DnsPolicyWorkspace.tsx:256-267`）。 */
  const dnsDefaultFallbackText = useMemo(() => {
    const action = config?.dnsDefaults?.unmatchedAction;
    if (action?.type !== 'hostsFirst') return undefined;
    const fb = action.fallback;
    if (!fb) return tr('rules.dnsResolverInherit');
    if (fb.type === 'server')
      return tr('rules.dnsActionServer', {
        name: dnsServerNameById.get(fb.serverId) ?? fb.serverId,
      });
    if (fb.type === 'group')
      return tr('rules.dnsActionGroup', { name: dnsGroupNameById.get(fb.groupId) ?? fb.groupId });
    if (fb.type === 'reject') return tr('rules.dnsActionReject');
    if (fb.type === 'predefined') return tr('rules.dnsActionPredefined');
    if (fb.type === 'fakeIp') return tr('rules.dnsActionFakeIp');
    return tr('rules.dnsResolverInherit');
  }, [config?.dnsDefaults, dnsServerNameById, dnsGroupNameById, tr]);

  /* ═══════════ 规则行绑定 ═══════════ */

  /* 规则行徽标的场景表取**展示面**（暂存中新建的场景也要认得，同桌面 `RulesScreen`）；
     探测源取后端解析结果（与二级页同一份拉取）。 */
  const badgeProfiles = useMemo(() => config?.networkProfiles ?? [], [config?.networkProfiles]);

  const openRuleResources = useCallback((keyboard: boolean) => {
    focusResourceTab.current = keyboard;
    setSheetRuleId(null);
    setSegment('resources');
  }, [setSegment]);

  const bindRows = useCallback(
    (plane: 'route' | 'dns', list: Rule[]): RuleRowBinding[] =>
      list.map((rule) => {
        const route = ruleRouteEffect(rule);
        const dnsEffect = ruleDnsEffect(rule);
        const targetServerId = route?.action === 'proxy' ? route.targetServerId : undefined;
        const dnsAction = dnsEffect?.action;
        const dnsActionName =
          dnsAction?.type === 'server'
            ? dnsServerNameById.get(dnsAction.serverId)
            : dnsAction?.type === 'group'
              ? dnsGroupNameById.get(dnsAction.groupId)
              : dnsAction?.type === 'hostsFirst'
                ? dnsServerNameById.get(dnsAction.hostsServerId)
                : undefined;
        return {
          rule,
          enabled: isRuleEffectEnabled(rule, plane === 'dns' ? dnsEffect : route),
          targetNodeName: route?.action === 'proxy' && route.targetAutoSelect
            ? autoSelectTargetLabel(config, route.targetAutoSelect, tr)
            : targetServerId ? serverNameById.get(targetServerId) : undefined,
          dnsActionName,
          targetMissing: !!targetServerId && !serverNameById.has(targetServerId),
          stagedOnly: (plane === 'dns' ? stagedOnlyDns : stagedOnlyRoute).has(rule.id),
          onOpenResources: openRuleResources,
          hasMissingResource: (plane === 'dns' ? missingResDns : missingResRoute).has(rule.id),
          hasMeshOverlap: plane === 'route' && meshRuleHints.ids.has(rule.id),
          meshOverlapUnknown: plane === 'route' && meshRuleHints.unknown,
          meshOverlapPrevious: plane === 'route' && meshRoute.previous,
          routeInactive: plane === 'route' && modeInactive && route !== null,
          networkProfileBadge: ruleProfileBadge(rule, badgeProfiles, resolvedProbes),
          deleteConfirming: plane === activeRulePlane && rule === armedRule,
          sheetOpen: sheetRuleId === rule.id,
          onOpenSheet: (r) => setSheetRuleId(r ? r.id : null),
          onToggle: (r) => void handleToggle(plane, r),
          onMove: (r, to) => handleMove(plane, r, to),
          onReorder: (r, toIndex) => handleReorder(plane, r, toIndex),
          onDuplicate: (r) => void handleDuplicate(plane, r),
          onDelete: (r) => requestDeleteRule(plane, r),
          /* 编辑开表单宿主那一层（`forms/RuleFormPanel`）。表单读 **effective** 规则、
             提交走共享的 `submitRule` ⇒ 暂存分流与校验只有一份实现。 */
          onEdit: (r) => {
            setSheetRuleId(null);
            openMobileForm({ kind: 'rule', ruleId: r.id, initialPlane: plane });
          },
        };
      }),
    [
      config,
      serverNameById,
      dnsServerNameById,
      dnsGroupNameById,
      stagedOnlyRoute,
      stagedOnlyDns,
      missingResRoute,
      missingResDns,
      openRuleResources,
      meshRuleHints,
      modeInactive,
      badgeProfiles,
      resolvedProbes,
      activeRulePlane,
      armedRule,
      sheetRuleId,
      handleToggle,
      handleMove,
      handleReorder,
      handleDuplicate,
      requestDeleteRule,
      tr,
    ],
  );

  const trafficRows = useMemo(() => bindRows('route', routeOrdered), [bindRows, routeOrdered]);
  const dnsRows = useMemo(() => bindRows('dns', dnsOrdered), [bindRows, dnsOrdered]);

  /* ═══════════ 渲染 ═══════════ */

  const segments = [
    { id: 'traffic' as const, label: tr('mobileRules.seg.traffic'), count: trafficRows.length },
    { id: 'dns' as const, label: tr('mobileRules.seg.dns'), count: dnsRows.length },
    { id: 'network-profiles' as const, label: tr('mobileRules.seg.networkProfiles'), count: networkProfiles.length },
    { id: 'apps' as const, label: tr('mobileRules.seg.apps'), count: presetsFailed ? '—' : presetsPending ? '…' : appSummary.total },
    { id: 'resources' as const, label: tr('mobileRules.seg.resources'), count: resItems.length },
  ];

  const isDnsServers = dnsTab === 'servers';
  const dnsResourceAction = isDnsServers ? 'settings.dns.addServer' : 'settings.dns.addGroup';
  const appCategoryOptions = appCategories.map(({ key, label }) => ({ id: key, label }));
  const headActions = segment === 'resources' ? null : (
    <div ref={segment === 'apps' ? undefined : directActions}
      onFocusCapture={isIOS && segment !== 'apps' ? event => {
        const target = event.target;
        if (target instanceof HTMLButtonElement && target.dataset.iosPageAction) {
          directFocus.current = { node: target, owner: actionOwner, key: target.dataset.iosPageAction };
        }
      } : undefined}
      onBlurCapture={isIOS && segment !== 'apps' ? event => {
        if (event.relatedTarget && event.relatedTarget !== document.body) directFocus.current = null;
      } : undefined}
      className={segment === 'apps' ? 'mr-acts mr-ap-dock floating-action-tiles' : 'mr-acts'} data-ios-page-actions="" data-ios-page-id={segment}
      data-ios-page-target={segment === 'dns' ? dnsTab : undefined}
      data-app-policy-inner-wide={segment === 'apps' && appPolicyLayout === 'inner-wide' ? '' : undefined}>
      {segment === 'apps' && (
        <>
          <BindAppDockDismiss handle={dismissAppDock} />
          <MobileToolbarSearchField search={toolbarSearch} label={tr('appPolicy.search')} placeholder="" />
          <MobileToolbarSearchToggle search={toolbarSearch} label={tr('common.search')} showLabel
            icon={<FloatingActionCommandIcon kind={toolbarSearch.open ? 'closeSearch' : 'search'} />} />
          <SelectSheetTrigger
            label={tr('appPolicy.categoryFilter')}
            options={appCategoryOptions}
            value={appCategory}
            valueLabel={appCategory === APP_CATEGORY_ALL ? tr('appAdd.category') : undefined}
            leadingIcon={<NavRulesIcon aria-hidden="true" />}
            open={appCategorySheet}
            onOpen={() => setAppCategorySheet(true)}
          />
          {!appSingleColumn && <ViewSwitch view={appView} onChange={setAppView} label={tr('appPolicy.viewAria')}
            cardsLabel={tr('appPolicy.view.cards')} listLabel={tr('appPolicy.view.list')} inActionPanel />}
          <button type="button" id="mr-app-master" className="mr-btn ghost mr-ap-dock-command"
            role="switch" aria-checked={appMasterEnabled} aria-label={tr('appPolicy.masterTip')}
            onClick={() => void toggleAppMaster()}>
            <PowerOutlineIcon />
            <span>{tr('sidebar.appPolicy')}</span>
            <i className="floating-action-switch-mark" aria-hidden="true" />
          </button>
          <button type="button" className="mr-btn ghost mr-ap-dock-command" data-ios-page-action="add"
            aria-label={tr('appPolicy.addApp')} onClick={() => {
              const launcher = dismissAppDock.current?.();
              if (launcher) reserveSheetFocusReturn(launcher);
              openMobileForm({ kind: 'app-add' });
            }}>
            <AddIcon /><span>{tr('appPolicy.addApp')}</span>
          </button>
        </>
      )}
      {segment === 'network-profiles' && (
        <button type="button" className="mr-btn flow icon" data-ios-page-action="add"
          aria-label={tr('rules.networkProfile.add')} onClick={() => openMobileForm({ kind: 'network-profile' })}>
          <AddIcon />
        </button>
      )}
      {(segment === 'traffic' || segment === 'dns') && (
        <button type="button" className="mr-btn flow icon"
          aria-label={tr(segment === 'dns' && dnsTab !== 'rules' ? dnsResourceAction : 'rules.addNew')}
          data-ios-page-action="add"
          onClick={() => segment === 'dns' && dnsTab !== 'rules'
            ? openMobileForm(isDnsServers ? { kind: 'dns-server' } : { kind: 'dns-group' })
            : openMobileForm({ kind: 'rule', initialPlane: segment === 'dns' ? 'dns' : 'route' })}>
          <AddIcon />
        </button>
      )}
    </div>
  );

  return (
    <section ref={screenRef} className="mr-screen" data-app-policy-inner-wide={segment === 'apps' && appPolicyLayout === 'inner-wide' ? '' : undefined} data-rules-view={segment} data-dns-view={segment === 'dns' ? dnsTab : undefined} aria-label={tr('mobileNav.rules')}>
      {/* 分段卡跟随页面滚动；浮动命令由外壳单独承载。 */}
      <div ref={workspaceTabs} className="mr-top">
        <div className="mr-head">
          <div className="mr-head-tx">
            <h1 className="mr-title m-sr-only">{tr('mobileNav.rules')}</h1>
          </div>
          {segment === 'apps'
            ? actionDock
              ? <FloatingActions key={segment} showCollapseIcon onCollapse={resetAppDock}>{headActions}</FloatingActions>
              : <IosPageActions key={segment} page={segment} fallback={headActions} onCollapse={resetAppDock}>{headActions}</IosPageActions>
            : headActions && <FloatingActions direct={headActions} />}
        </div>
        <SegmentedTabs
          items={segments}
          active={segment}
          onSelect={(id) => {
            setSheetRuleId(null);
            setSegment(id);
          }}
          label={tr('mobileNav.rules')}
        />
      </div>

      {segment === 'traffic' && (
        <TrafficSegment
          t={tr}
          modeInactive={modeInactive}
          regionRouting={effectiveRegionRouting(config ?? {})}
          onRegionChange={(next) => void handleRegionChange(next)}
          onBackToSmart={() => void handleBackToSmart()}
          rows={trafficRows}
          meshInfo={servers.some(isMeshNode) ? <MobileInfo
            title={tr('mobileMeshRouteEvidence.title')}
            summary={tr(meshRouteSummaryKey(meshRoute.report, undefined, meshRoute.previous, meshRoute.legacy,
              meshRuleHints.contextMismatch))}
            details={<MobileMeshRouteEvidence report={meshRoute.report} previous={meshRoute.previous}
              legacy={meshRoute.legacy} contextMismatch={meshRuleHints.contextMismatch}
              nameOf={(id) => meshRuleHints.contextMismatch ? id : serverNameById.get(id) ?? id} />}
          /> : null}
          errorOf={errorOf}
        />
      )}

      {segment === 'dns' && (
        <section className="mr-dns-workspace" aria-label={tr('rules.dnsWorkspace.ariaLabel')}>
          <div className="mr-dns-tabs">
            <SegmentedTabs<DnsTab>
              label={tr('rules.dnsWorkspace.ariaLabel')}
              active={dnsTab}
              items={[
                { id: 'rules', label: tr('mobileRules.dnsRulesTab') },
                { id: 'servers', label: tr('mobileRules.dnsServersTab') },
                { id: 'groups', label: tr('rules.dnsWorkspace.groupsTab') },
              ]}
              onSelect={(next) => { setSheetRuleId(null); setDnsTab(next); }}
            />
          </div>
          {dnsTab === 'rules' ? (
            <DnsSegment
              t={tr}
              rows={dnsRows}
              defaultControls={dnsConfig ? (
                <WriteErrorsContext.Provider value={writeErrors}>
                  <DnsDefaultsRows config={dnsConfig} ruleCard write={writeDnsDefault} />
                </WriteErrorsContext.Provider>
              ) : <p className="mr-note">{configError ?? tr('common.loading')}</p>}
              defaultFallbackText={dnsDefaultFallbackText}
              systemPaneAbsentReason={tr('mobileRules.dnsSystemPaneAbsent')}
              errorOf={errorOf}
            />
          ) : (
            <div className="mr-dns-resource-screen">
              <DnsResourcePage
                t={tr}
                rows={isDnsServers ? dnsServerRows : dnsGroupRows}
                emptyText={tr(
                  isDnsServers ? 'mobileRules.dnsServersEmpty' : 'rules.dnsWorkspace.groupsEmpty',
                )}
                enableLabel={tr(isDnsServers ? 'settings.dns.serverEnabled' : 'settings.dns.groupEnabled')}
                onToggle={isDnsServers ? toggleDnsServer : toggleDnsGroup}
                onEdit={(id) =>
                  openMobileForm(isDnsServers ? { kind: 'dns-server', serverId: id } : { kind: 'dns-group', groupId: id })
                }
                onDelete={isDnsServers ? requestDeleteDnsServer : requestDeleteDnsGroup}
                deleteConfirmingId={
                  armed?.startsWith(isDnsServers ? DNS_SRV_DEL_PREFIX : DNS_GRP_DEL_PREFIX) === true
                    ? armed.slice((isDnsServers ? DNS_SRV_DEL_PREFIX : DNS_GRP_DEL_PREFIX).length)
                    : null
                }
                errorOf={errorOf}
              />
            </div>
          )}
        </section>
      )}

      {segment === 'network-profiles' && (
        <>
          <NetworkProfilesPage
            t={tr}
            loadState={dnsConfig != null ? 'ready' : configError != null ? 'error' : configLoading ? 'loading' : 'error'}
            requestWifiPermission={mobileOs === 'android' && wifiPermissionGranted === false &&
              networkProfiles.some((profile) => profile.enabled && profile.match?.ssids?.some(isValidSsid))
              ? requestProfileWifiPermission : undefined}
            openWifiSettings={openProfileWifiSettings}
            recheckWifiPermission={recheckWifiPermission}
            rows={networkProfileRows}
            onRetry={() => void reloadConfig()}
            onToggle={toggleNetworkProfile}
            onEdit={(id) => openMobileForm({ kind: 'network-profile', profileId: id })}
            onDelete={requestDeleteNetworkProfile}
            errorOf={errorOf}
          />
        </>
      )}

      {segment === 'apps' && (
        <AppsSegment
          t={tr}
          summary={appSummary}
          presetsPending={presetsPending}
          presetsFailed={presetsFailed}
          activeSearch={appSearch.trim().length > 0 && allPresets.some(
            (preset) => appCategory === APP_CATEGORY_ALL || preset.category === appCategory,
          )}
          masterEnabled={appMasterEnabled}
          isSmartMode={isSmartMode}
          onBackToSmart={() => void handleBackToSmart()}
          categories={appCategories}
          category={appCategory}
          onCategoryChange={selectAppCategory}
          groups={appGroups}
          platformNote={tr(isIOS ? 'mobileRules.appRoutingMatchNoteIos' : 'mobileRules.appRoutingMatchNote')}
          isIOS={isIOS}
          view={appView}
          masterError={errorOf('appRoutingEnabled')}
          categorySheetOpen={appCategorySheet}
          onCategorySheetClose={() => setAppCategorySheet(false)}
          policySheetAppId={appPolicySheetId}
          onPolicySheetOpen={setAppPolicySheetId}
          onPolicySheetClose={() => setAppPolicySheetId(null)}
          policyGroups={appPolicyGroups}
          policyOpenGroups={appPolicyOpenGroups}
          onPolicyPick={(appId, pick, targetServerId) =>
            void handleAppPolicyPick(appId, pick, targetServerId)
          }
          onRemoveCustom={requestRemoveCustomApp}
          removeConfirmingId={
            armed?.startsWith(APP_REMOVE_PREFIX) === true
              ? armed.slice(APP_REMOVE_PREFIX.length)
              : null
          }
          errorOf={errorOf}
        />
      )}

      {segment === 'resources' && (
        <ResourcesSegment
          dockPageActions={actionDock !== null}
          t={tr}
          source={resSource}
          onSourceChange={setResSource}
          loading={resLoading}
          error={resError}
          groups={resourceGroups}
          sourceCounts={resourceSourceCounts}
          updatingAll={resUpdatingAll || resUpdatingIds.size > 0}
          updatingIds={resUpdatingIds}
          onUpdateAll={() => void handleUpdateAll()}
          onResetBuiltin={handleResetBuiltin}
          onCancelResetBuiltin={confirmation.reset}
          resetConfirming={armed === GEO_RESET_KEY}
          errorOf={errorOf}
          onUpdateOne={(id) => void handleUpdateOne(id)}
          onCancel={(id) => void handleCancelRes(id)}
          onDelete={handleDeleteRes}
          deleteConfirmingId={
            armed?.startsWith(RES_DEL_PREFIX) === true ? armed.slice(RES_DEL_PREFIX.length) : null
          }
          onCatalog={() => openMobileForm({ kind: 'res-catalog' })}
          onUrlDownload={() => openMobileForm({ kind: 'res-url' })}
          autoUpdatePolicy={config ? ruleResourceUpdatePolicyText(config, tr) : tr('common.loading')}
          autoUpdateStatus={config ? ruleResourceAutoStatus(config) : null}
          onAutoUpdateSettings={() => {
            clearWriteError('res:settings');
            if (!navigateMobile('settings', 'update')) {
              reportWriteError('res:settings', () => i18n.t('resources.autoUpdateUnavailable'));
            }
          }}
        />
      )}

    </section>
  );
}
