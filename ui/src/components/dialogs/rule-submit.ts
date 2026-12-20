import { getStagingActive } from '@/store/use-staging-active';
import { autoSelectTargetFromChoice } from '@/domain/auto-select-choice';
import type { TFunction } from 'i18next';
import type {
  Rule,
  RuleAction,
  RuleCondition,
  RuleDnsAnswerMode,
  RuleDnsResolver,
} from '@/contracts/types';
import { api, IpcError } from '@/ipc';
import { configCanonicalText, editRoute, type EditRetry, type StagedEntry, type SubmitStagedEdit } from '@/lib/staged-config';
import { effectiveCollection, getEffectiveConfig, useAppStore } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { toast } from '@/lib/error-handler';
import { ANDROID_APP_RULE_TYPE, isAndroidApplicationId, isRuleTypeDnsEffectSupported, ruleConditions, ruleTypeNameKey, validateRule } from '@/domain/rules';
import { conditionValues, invalidCondValues, type Cond } from './rule-cond';
/* 🔴 两个符号都从纯 `.ts` 取。`splitDnsRecordLines` 此前 import 自 `./RuleDnsEffect`（`.tsx`），
   而本模块是移动端规则表单复用的提交腿 —— 那条边会把整份桌面 DNS 字段组件拖进移动端闭包。 */
import { dnsActionFromChoice, splitDnsRecordLines } from './dns-action-options';
import { currentRuleOrder, insertRuleInOrder, type RulePlacement } from '@/domain/rule-placement';

export interface RuleSubmitArgs {
  t: TFunction;
  conds: readonly Cond[];
  /** Original Android route values, keyed by the unchanged read-only draft object. */
  readOnlyConditions?: ReadonlyMap<Cond, RuleCondition>;
  /** Defined for Android traffic rules, including when the installed app list is unavailable. */
  installedAndroidApps?: ReadonlySet<string>;
  name: string;
  setErrName: (v: boolean) => void;
  /** 可选呈现回调：只报告前端已确定的校验失败区域，不改变提交判据。 */
  onValidationError?: (section: 'basic' | 'cond') => void;
  /** 生效网络：'' = 任何网络（不写 `networkProfileId`）。 */
  networkProfileId: string;
  /** Insertion is a creation intent, never part of editing or serialized Rule data. */
  placement?: RulePlacement;
  logic: 'and' | 'or';
  target: string;
  dnsAction: string;
  dnsFallbackAction: string;
  dnsResolver: RuleDnsResolver;
  dnsAnswerMode: RuleDnsAnswerMode;
  dnsPredefinedRcode: string;
  dnsPredefinedAnswer: string;
  dnsPredefinedNs: string;
  dnsPredefinedExtra: string;
  isEdit: boolean;
  base?: Rule;
  /**
   * 这条规则属于哪个面 —— **plane 这件事在参数袋里只有这一个来源**。
   *
   * 原先另有 `dnsEnabled` / `routeEnabled` 两个布尔，唯一调用方本就是从本字段派生出它们
   * （`RuleDialog`：`routeEnabled = initialPlane === 'route'`）。三者可互相矛盾而类型层拦不住：
   * `dnsEnabled:true` 配 `initialPlane:'route'` 会把 `effects.dns` 写进 `trafficRules`。
   * 派生腿收进函数体内，那种组合在结构上就构造不出来。
   */
  initialPlane: 'route' | 'dns';
  stagingEnabled: boolean;
  submitEdit: SubmitStagedEdit;
  close: (outcome: 'submitted' | 'saved') => void;
  loadConfig: (force: boolean) => Promise<unknown> | void;
  setSubmitting: (v: boolean) => void;
  /** Exact mounted input revision owns asynchronous pre-submit admission. */
  isCurrent?: () => boolean;
  /** A sheet opened after dispatch does not invalidate the saving form's receipt. */
  ownsReceipt?: () => boolean;
}

/**
 * 规则表单提交 —— 校验 + route/DNS 二选一 effects 组装 + 暂存/落盘二选一，从 `RuleForm` 外提。
 *
 * Route 与 DNS 的唯一耦合点在这里，且**判别式只有一条**：`initialPlane`。`effects.route`/
 * `effects.dns` 二选一、`collectionKey`、暂存路由三处全部从它派生，不再各写一遍三元。
 */
export async function submitRule(args: RuleSubmitArgs): Promise<void> {
  const {
    t,
    conds,
    readOnlyConditions,
    installedAndroidApps,
    name,
    setErrName,
    onValidationError,
    networkProfileId,
    placement,
    logic,
    target,
    dnsAction,
    dnsFallbackAction,
    dnsResolver,
    dnsAnswerMode,
    dnsPredefinedRcode,
    dnsPredefinedAnswer,
    dnsPredefinedNs,
    dnsPredefinedExtra,
    isEdit,
    base,
    initialPlane,
    stagingEnabled,
    submitEdit,
    close,
    loadConfig,
    setSubmitting,
    isCurrent = () => true,
    ownsReceipt = isCurrent,
  } = args;

  /** 面的三个派生量（唯一来源 `initialPlane`）：两条 effects 腿的开关 + 落点集合键。 */
  const routeEnabled = initialPlane === 'route';
  const dnsEnabled = initialPlane === 'dns';
  const androidApps = routeEnabled && installedAndroidApps !== undefined;
  const collectionKey = dnsEnabled ? 'dnsRules' : 'trafficRules';
  const orderKey = dnsEnabled ? 'dnsRuleOrder' : 'routeRuleOrder';
  // Preserve the existing default: named network rules first, other new rules appended.
  const insertion: RulePlacement | undefined = isEdit ? undefined
    : placement ?? (networkProfileId ? { kind: 'first' } : undefined);

  // 名称必填：与 SubDialog / NodeDialog / WarpDialog / WgDialog / AppAddDialog 同一口径（errName +
  // .err-line），此前本表单是全仓唯一放行空名的 —— 空 remarks 会让规则列表的标题回落成裸类型名
  // （`ruleTitle()`：无 remarks 就显 `domain` / `ruleSet`），多条同类型规则在列表和 hover 卡上
  // 完全无法区分，而排序又直接决定命中优先级。
  const nameEmpty = !name.trim();
  setErrName(nameEmpty);
  const filled = conds.filter((c) => conditionValues(c).length);
  const missingApp = androidApps && conds.some((c) => c.t === ANDROID_APP_RULE_TYPE && !filled.includes(c));
  // Dropping an empty AND condition would expand the rule to unrelated traffic.
  const partialAnd = logic === 'and' && filled.length > 0 && filled.length < conds.length;
  if (missingApp || partialAnd || !filled.length) {
    const reason = missingApp ? 'mobileRules.appConditionRequired' : partialAnd ? 'rules.errIncompleteAnd' : 'rules.errNoCond';
    toast.error(t('rules.invalidHead'), t(reason));
    onValidationError?.(nameEmpty ? 'basic' : 'cond');
    return;
  }
  if (nameEmpty) {
    onValidationError?.('basic');
    return;
  }
  const rconds: RuleCondition[] = [];
  const editable: RuleCondition[] = [];
  const editableDrafts: Cond[] = [];
  for (const c of filled) {
    const saved = routeEnabled && isEdit && c.t === ANDROID_APP_RULE_TYPE ? readOnlyConditions?.get(c) : undefined;
    const condition = saved ?? { type: c.t, values: conditionValues(c) };
    rconds.push(condition);
    if (!saved) {
      editable.push(condition);
      editableDrafts.push(c);
    }
  }
  const multi = rconds.length > 1;
  if (dnsEnabled && rconds.some((condition) => !isRuleTypeDnsEffectSupported(condition.type))) {
    toast.error(t('rules.invalidHead'), t('rules.errDnsCondition'));
    onValidationError?.('cond');
    return;
  }

  const previous = isEdit && base ? ruleConditions(base) : [];
  if (androidApps) {
    const previousApps = new Set(previous.filter((condition) => condition.type === ANDROID_APP_RULE_TYPE)
      .flatMap((condition) => condition.values.map((id) => id.trim())));
    const rejectedApp = editable.some((condition) => condition.type === ANDROID_APP_RULE_TYPE &&
      condition.values.some((value) => !isAndroidApplicationId(value) ||
        (!installedAndroidApps.has(value) && !previousApps.has(value.trim()))));
    if (rejectedApp) {
      toast.error(t('rules.invalidHead'), t('mobileRules.appNotInstalled'));
      onValidationError?.('cond');
      return;
    }
  }
  const newValues = (type: 'ruleSet' | 'domainRegex') => {
    const saved = previous.filter(c => c.type === type).flatMap(c => c.values);
    return rconds.filter(c => c.type === type).flatMap(c => c.values).filter(v => !saved.includes(v));
  };
  // 下载地址只用于查找资源。旧地址仍可原样保留，避免拦住只改备注等操作。
  if (newValues('ruleSet').some(v => /^https?:\/\//i.test(v.trim()))) {
    toast.error(t('rules.invalidHead'), t('rules.typeHints.ruleSet'));
    onValidationError?.('cond');
    return;
  }

  /* 渲染端校验层 —— 此前**从未接上**：`validateRuleValue`（15/15 全覆盖）与 `validateRule`
     两个函数生产调用点为零，提交只校验「名称非空」+「至少一个条件有值」，值本身全靠后端返
     `RULE_INVALID` 再回显。一次 IPC 往返之后才知道自己那行 `10.0.0.0/40` 不合法，而这些值
     落进 endpoints[]/route.rules[] 时启动前的 gate 按 outbounds 索引剪不掉 → 直接 FATAL。

     **`validateRule` 决定能不能提交，`invalidCondValues` 负责说清哪一个值不对**，不是两道
     重复的门：前者还看 `combineMode` 与镜像 `type`（逐值校验看不到的两项），后者才拿得出
     用户能照着改的信息。后端仍是权威（Rust 写时再校验一次），这层只是把往返省掉。 */
  if (editable.length > 0 && !validateRule({
    type: editable[0].type,
    values: editable[0].values,
    conditions: editable,
    combineMode: multi ? logic : undefined,
  }, androidApps)) {
    const bad = invalidCondValues(editableDrafts, androidApps);
    toast.error(
      t('rules.invalidHead'),
      bad.length > 0
        ? t('rules.errInvalidValues', {
            detail: bad
              .slice(0, 4)
              .map((b) => `${t(ruleTypeNameKey(b.type, androidApps))}: ${b.value}`)
              .join('; ') + (bad.length > 4 ? '…' : ''),
          })
        : t('rules.errInvalidRule'),
    );
    onValidationError?.('cond');
    return;
  }
  const routeAction: RuleAction =
    target === 'direct' ? 'direct' : target === 'block' ? 'block' : 'proxy';
  // action/targetServerId/bypassFakeIP 是兼容镜像；effects 是新代码权威。
  const action: RuleAction = routeEnabled ? routeAction : 'direct';
  const targetAutoSelect = routeEnabled && routeAction === 'proxy' ? autoSelectTargetFromChoice(target) : undefined;
  const targetServerId =
    routeEnabled && routeAction === 'proxy' && target.startsWith('node:')
      ? target.slice(5)
      : undefined;
  const dnsPolicyAction = dnsActionFromChoice(
    dnsAction,
    dnsFallbackAction,
    {
      type: 'predefined',
      rcode: dnsPredefinedRcode,
      answer: splitDnsRecordLines(dnsPredefinedAnswer),
      ns: splitDnsRecordLines(dnsPredefinedNs),
      extra: splitDnsRecordLines(dnsPredefinedExtra),
    },
  );
  const effects = {
    route: routeEnabled
      ? {
          action: routeAction,
          ...(base?.effects?.route?.enabled === false ? { enabled: false } : {}),
          targetServerId,
          targetAutoSelect,
        }
      : undefined,
    dns: dnsEnabled
      ? {
          enabled: base?.effects?.dns?.enabled ?? true,
          action: dnsPolicyAction,
          resolver: dnsResolver,
          answerMode: dnsAnswerMode,
        }
      : undefined,
  };
  const bypass = dnsEnabled && dnsAnswerMode === 'real' ? true : undefined;
  const remarks = name.trim();

  setSubmitting(true);
  /* 暂存闸门（与 NodeDialog 同形）：`customRules` Class B，提交的是完整 Rule ⇒ 天然满足重放要求的
     「幂等整体替换」。新增与编辑两条腿此前各写一遍逐字相同的三元，现按 `collectionKey` 单点判定。 */
  let dispatched = false;
  try {
    const patterns = newValues('domainRegex');
    if (patterns.length > 32 || patterns.some(p => new TextEncoder().encode(p).length > 1024)) {
      toast.error(t('rules.invalidHead'), t('rules.errInvalidRule'));
      onValidationError?.('cond');
      return;
    }
    if (patterns.length) {
      const admitted = await api.rules.validateRegex(patterns);
      if (!isCurrent()) return;
      if (admitted.length !== patterns.length || admitted.some(value => value === null)) {
        toast.error(t('rules.syntaxUnavailable'));
        return;
      }
      if (admitted.some(value => value !== true)) {
        toast.error(t('rules.invalidHead'), t('rules.errInvalidRule'));
        onValidationError?.('cond');
        return;
      }
    }
    if (!isCurrent()) return;
    const stagingNow = patterns.length ? getStagingActive() : stagingEnabled;
    const stageRule = editRoute(collectionKey, stagingNow) === 'staged';
    if (isEdit) {
      const state = useAppStore.getState();
      const disk = initialPlane === 'dns' ? state.dnsRules : state.rules;
      const current = effectiveCollection(collectionKey, disk, useStagedConfigStore.getState().entries)
        .find((rule) => rule.id === base?.id);
      if (!base || !current || configCanonicalText(current) !== configCanonicalText(base)) {
        toast.error(t('home.stagedConflictTitle'), t('rules.editConflict'));
        return;
      }
    }
    // Retry the same rule ID and placement, only from the form that submitted them.
    const retry: EditRetry = {
      isCurrent,
      async run(write) {
        if (!isCurrent()) return;
        setSubmitting(true);
        try {
          if (await write() !== 'ignored' && ownsReceipt()) close('submitted');
        } finally {
          setSubmitting(false);
        }
      },
    };
    if (isEdit && base) {
      // base 起底保全非模型字段（tlsSpoof 等，R5）；单条件时显式清 conditions/combineMode。
      const full: Rule = {
        ...base,
        id: base.id,
        type: rconds[0].type,
        values: rconds[0].values,
        conditions: multi ? rconds : undefined,
        combineMode: multi ? logic : undefined,
        action,
        effects,
        targetServerId,
        targetAutoSelect,
        enabled: base.enabled,
        bypassFakeIP: bypass,
        remarks,
        networkProfileId: networkProfileId || undefined,
      };
      if (stageRule) {
        const result = await submitEdit({
          retry,
          id: `rule:${full.id}`,
          kind: 'rule',
          label: `${t('rules.editTitle')} ${remarks}`,
          entityPath: [collectionKey, full.id],
          nextValue: full,
        });
        if (result !== 'ignored' && ownsReceipt()) close('submitted');
        return;
      }
      dispatched = true;
      await api.rules.update(full, initialPlane, base);
    } else {
      const rest: Omit<Rule, 'id'> = {
        type: rconds[0].type,
        values: rconds[0].values,
        conditions: multi ? rconds : undefined,
        combineMode: multi ? logic : undefined,
        action,
        effects,
        enabled: true,
        targetServerId,
        targetAutoSelect,
        bypassFakeIP: bypass,
        remarks,
        ...(networkProfileId ? { networkProfileId } : {}),
      };
      // 新增时前端自铸 id：后端 `rules_add` 只在落盘那一刻发 id，而条目现在就需要稳定的
      // 实体寻址键（同一条规则改两次要覆盖同一条条目，否则计数虚高）。
      if (stageRule) {
        const entityId = crypto.randomUUID();
        const first: StagedEntry = {
          id: `rule:${entityId}`,
          kind: 'rule',
          label: `${t('rules.newTitle')} ${remarks}`,
          entityPath: [collectionKey, entityId],
          nextValue: { ...rest, id: entityId },
        };
        // 顺序条目与 RulesScreen.commitOrder 同形（整序列、同一个条目 id ⇒ 覆盖而不叠加）；
        // replay 里实体在前、顺序在后，新规则的 id 在重放顺序时已存在。
        const state = useAppStore.getState();
        const disk = dnsEnabled ? state.dnsRules : state.rules;
        const live = effectiveCollection(collectionKey, disk, useStagedConfigStore.getState().entries);
        const order = insertion
          ? insertRuleInOrder(currentRuleOrder(live.map((rule) => rule.id), getEffectiveConfig()?.[orderKey] ?? []),
              entityId, insertion)
          : null;
        if (insertion && !order) {
          toast.error(t('rules.placement.stale'));
          onValidationError?.('basic');
          return;
        }
        const result = order && editRoute(orderKey, stagingNow) === 'staged'
          ? await submitEdit({ ...first, groupId: first.id, retry }, {
              id: `order:${orderKey}`,
              kind: 'rule',
              label: t('home.stagedRuleOrder'),
              entityPath: [orderKey],
              nextValue: order,
              groupId: first.id,
            })
          : await submitEdit({ ...first, retry });
        if (result !== 'ignored' && ownsReceipt()) close('submitted');
        return;
      }
      dispatched = true;
      await api.rules.add(rest, initialPlane, insertion);
    }
    void loadConfig(true); // 同上：不刷则列表看不到新增/编辑结果
    if (ownsReceipt()) close('saved');
  } catch (e) {
    if (!dispatched && !isCurrent()) return;
    console.error('[RuleDialog] save failed:', e);
    // 写时校验（Rust 权威）：RULE_INVALID → 展示校验消息、弹窗不关；其它 → 通用可重试失败。
    if (e instanceof IpcError && e.code === 'RULE_CHECK_UNAVAILABLE') {
      toast.error(t('rules.syntaxUnavailable'));
    } else if (!isEdit && (insertion?.kind === 'before' || insertion?.kind === 'after')
      && e instanceof IpcError && e.code === 'RULE_CONFLICT') {
      toast.error(t('rules.placement.stale'));
      onValidationError?.('basic');
      void loadConfig(true);
    } else if (e instanceof IpcError && e.code === 'RULE_INVALID') {
      toast.error(t('rules.invalidHead'));
    } else {
      toast.error(t('common.saveFailed'));
    }
  } finally {
    setSubmitting(false);
  }
}
