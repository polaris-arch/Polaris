import { configWriteFeedback } from '@/store/config-write-feedback';
import { useInputRequest } from '@/hooks/use-input-request';
import { configCanonicalText } from '@/lib/staged-config';
/**
 * RuleDialog —— 自定义规则增删改弹窗（第二复杂表单，原型 #rule-dialog :2722）。
 *
 * 15 类型 / 5 分组（分组走扩展 Csel 的 optgroup，见 Csel.tsx + csel-logic.ts）、
 * 目标出站按节点分组 + 默认折叠（同一套 optgroup，组带 id ⇒ 可折叠；判据见下方 targetGroups）、多条件 AND/OR、
 * 每条件多值 textarea（逗号/换行分隔，splitVals=/[,\n]/）、独立的流量 / DNS 效果、
 * 进程条件的「从进程选择」嵌套 ProcPickDialog、测试匹配折叠、编辑态 footer-左删除入口。
 *
 * 数据物料（**CONSUME domain/rules.ts，不重写**）：`RULE_TYPES`（15 份描述符 —— 分类 / 显示名 /
 * hint / placeholder / 候选源 / 可测试性的唯一源）/ RULE_CATEGORY_ORDER / DNS_EFFECT_RULE_TYPES /
 * ruleConditions。**本文件不得出现任何 `RuleType` 字面量**：一切逐类型差异都从描述符的结构字段
 * （`source.kind` / `source.pool` / `source.addressing` …）读，加第 16 个类型只改那张表。
 * 这条有门守（`domain/rules.test.ts`）。
 *
 * 提交门：**两层**。渲染层先 `validateRule`（决定能不能提交）+ `invalidCondValues`（说清哪个值不对），
 * 省掉一次「填错 → IPC 往返 → 回显」；Rust 侧 `api.rules.add`/`update` 写时再校验一次，仍是权威。
 * RULE_INVALID → 展示校验消息、弹窗不关、让用户改；其它失败 → 通用「保存失败，可重试」。
 *
 * 淬火复用（对齐 NodeDialog）：R1 无 radix/RHF —— 外层 `key={ruleId ?? 'new'}` 重挂 + useState 同步初始化，
 * 无「挂载后 reset」路径；Csel 受控无懒挂 Portal。脏态取消 → 嵌套 ConfirmDialog（复用 D1）。
 */

import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from '@/lib/error-handler';
import { IpcError } from '@/ipc';
import {
  useAppStore,
  useEffectiveConfig,
  useEffectiveRules,
  useEffectiveServers,
} from '@/store/app-store';
import type { Rule, RuleType } from '@/contracts/types';
import {
  RULE_TYPE_IDS,
  RULE_TYPES,
  DEFAULT_RULE_TYPE,
  RULE_CATEGORY_ORDER,
  ruleCategoryLabelKey,
  ruleTypeNameKey,
  findAddableRuleType,
  isRuleTypeDnsEffectSupported,
  isRuleTypePlatformSupported,
  ruleDnsEffect,
  ruleConditions,
  ruleRouteEffect,
  type RulePreset,
} from '@/domain/rules';
import { conditionDraft, setCondTypeAt, toggleCondValueAt, type Cond } from './rule-cond';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { useStagingActive } from '@/store/use-staging-active';
import { useNavStore } from '@/store/nav-store';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { useRuleDelete } from '@/lib/use-rule-delete';
import { cn } from '@/lib/utils';
import { Modal } from './Modal';
import type { CselGroup } from './Csel';
import { InfoIcon } from '@/components/InfoIcon';
import { useDialogStore } from './dialog-store';
import { useRulePools, EMPTY_SNAP } from './use-rule-pools';
import { submitRule } from './rule-submit';
import { useRuleRouteEffect, RuleRouteEffectFields } from './RuleRouteEffect';
import { useRuleDnsEffect, RuleDnsEffectFields } from './RuleDnsEffect';
import { RuleTestFold } from './RuleTestFold';
import { useRuleTestFold } from '@/hooks/use-rule-test';
import { CondRow } from './RuleCondRow';
import { Csel } from './Csel';
import { chosenRulePlacement, isRulePlacementChoice, rulePlacementAnchorOptions, rulePlacementOptions, type RulePlacementChoice } from './rule-placement-options';
import { NEW_PROFILE_CHOICE, networkProfileOptions } from './network-profile-options';

// 「生效网络」候选与「新建场景…」哨兵住在 `network-profile-options.ts`（移动端规则表单共用同一份）。

function RuleIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
      <path d="M12 20h9M16.5 3.5a2.1 2.1 0 013 3L7 19l-4 1 1-4z" />
    </svg>
  );
}

/** `<html data-os>`（mac/win/lin）→ domain 层平台判定认的 node 风格值。取不到 → undefined（domain
 * 侧对 undefined 一律判「不支持」，即 fail-closed，与主进程丢弃条件的口径同向，不会造成假可用）。 */
const DATA_OS_TO_NODE: Record<string, NodeJS.Platform> = {
  mac: 'darwin',
  win: 'win32',
  lin: 'linux',
};
function nodePlatformFromDataOs(): NodeJS.Platform | undefined {
  const os = document.documentElement.getAttribute('data-os');
  return os ? DATA_OS_TO_NODE[os] : undefined;
}

interface RuleFormProps {
  instanceId: string;
  base?: Rule;
  isEdit: boolean;
  preset?: RulePreset;
  initialPlane?: 'route' | 'dns';
  planeRules: readonly Rule[];
}

/** footer 左侧「删除此规则」的原地二次确认 key（原型 :4095 `rule-del-dlg`）。 */
const RULE_DEL_KEY = 'rule-del-dlg';

function RuleForm({ instanceId, base: currentRule, isEdit, preset, initialPlane = 'route', planeRules }: RuleFormProps) {
  const [base] = useState(() => currentRule);
  const { t, i18n } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((state) => state.closeInstance);
  const close = useCallback(() => closeInstance(instanceId), [closeInstance, instanceId]);
  /** 「前往规则资源」用（同 AppAddDialog:78,82 的既有做法：跳屏 + 收掉整条弹窗栈）。 */
  const closeAll = useDialogStore((s) => s.closeAll);
  const navigate = useNavStore((s) => s.navigate);
  /* 删除走原地二次点击；`requestClose` 的「放弃更改？」保留弹窗 —— 后者不是破坏性操作确认，
     原型里根本没有对应形态（`destructive-confirm-wiring.test.ts` T3 头注登记为「实现单方面新增、
     方向更好」），且它要在**关窗动作发生前**打断，按钮上没有可武装的落点。 */
  const { armed, confirmTwice, reset } = useConfirmTwice();
  // 展示面：规则目标下拉的节点枚举（选中只写进本条规则，不触发任何按 id 查盘的后端调用）。
  const servers = useEffectiveServers();
  /** 目标下拉的分组名来源（订阅名）。展示面：暂存中新增/改名的订阅要立刻反映到组头上。 */
  const subscriptions = useEffectiveConfig((c) => c?.subscriptions);
  const dnsServers = useEffectiveConfig((c) => c?.dnsServers ?? []);
  const dnsGroups = useEffectiveConfig((c) => c?.dnsServerGroups ?? []);
  const dnsDefaults = useEffectiveConfig((c) => c?.dnsDefaults);
  /** 「生效网络」下拉的候选（展示面：暂存中新建的场景也要立刻可选）。 */
  const networkProfiles = useEffectiveConfig((c) => c?.networkProfiles);
  /** 本平面的持久化顺序（展示面：与规则列表同一份，含暂存）。 */
  const persistedOrder = useEffectiveConfig((c) =>
    initialPlane === 'dns' ? c?.dnsRuleOrder : c?.routeRuleOrder,
  );
  const loadConfig = useAppStore((s) => s.loadConfig);
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);
  /** 删除腿：与规则列表的行内垃圾桶**同一个** hook（暂存分流/撤销/直落盘三条腿都在那里）。 */
  const deleteRule = useRuleDelete(initialPlane);
  // 平台判定用的值：AppShell 已把权威平台（tauri-plugin-os）落在 <html data-os> 上，这里读它即可，
  // 不再重复嗅探。**必须映射**：data-os 是 UI 分区用的短名（mac/win/lin），而 domain 层的
  // isSourceDeviceMatchSupported 认的是 node 风格（darwin/win32/linux）——直传短名会让 macOS 被
  // 误判成「不支持设备匹配规则」，比不过滤更糟（把本来能用的功能藏掉）。
  const nodePlatform = useMemo(() => nodePlatformFromDataOs(), []);
  const baseRouteEffect = base ? ruleRouteEffect(base) : null;
  const baseDnsEffect = base ? ruleDnsEffect(base) : null;

  // 同步初始化（R1）：编辑态从 base 预填，入口 preset 显式携带类型和值，新建默认单条件。
  const [conds, setConds] = useState<Cond[]>(() => {
    if (base) {
      const cs = ruleConditions(base).map((c) => conditionDraft(c.type, c.values));
      return cs.length ? cs : [{ t: DEFAULT_RULE_TYPE, v: '' }];
    }
    return preset ? [conditionDraft(preset.type, [preset.value])] : [{ t: DEFAULT_RULE_TYPE, v: '' }];
  });
  // 默认 **or**：`combineMode` 缺省的权威语义就是 or —— 契约 `contracts/types/rules.ts:59`
  // 「'or'(默认，命中任一)」、Rust 生成端 `config-engine/builder/custom_rule_files.rs:273`
  // `rule.combine_mode.unwrap_or(CombineMode::Or)`、hover 卡 `RuleHoverCard.tsx:40`
  // `rule.combineMode ?? 'or'` 三处一致。此前本表单独自默认 'and'，于是**新建的多条件规则**会被写成
  // and，而单条件规则（不写 combineMode）在 hover 卡上被标「满足任一」—— 表单说 AND、卡片说 OR，
  // 同一条规则两种说法。统一到 or 后，表单默认与「不写该字段时的实际行为」对齐。
  const [logic, setLogic] = useState<'and' | 'or'>(base?.combineMode === 'and' ? 'and' : 'or');
  const routeEnabled = initialPlane === 'route';
  const dnsEnabled = initialPlane === 'dns';
  const { target, setTarget, targetGroups, targetOpenGroups } = useRuleRouteEffect(
    baseRouteEffect,
    servers,
    subscriptions,
    t,
  );
  const {
    dnsResolver,
    setDnsResolver,
    dnsAnswerMode,
    setDnsAnswerMode,
    dnsAction,
    setDnsAction,
    dnsFallbackAction,
    setDnsFallbackAction,
    dnsPredefinedRcode,
    setDnsPredefinedRcode,
    dnsPredefinedAnswer,
    setDnsPredefinedAnswer,
    dnsPredefinedNs,
    setDnsPredefinedNs,
    dnsPredefinedExtra,
    setDnsPredefinedExtra,
    dnsActionGroups,
    dnsFallbackGroups,
    netenvStatus,
  } = useRuleDnsEffect(baseDnsEffect, initialPlane, dnsServers, dnsGroups, servers, dnsDefaults, t);
  const [name, setName] = useState(base?.remarks ?? preset?.value ?? '');
  /** 生效网络：'' = 任何网络（`networkProfileId` 缺省）。 */
  const [networkProfileId, setNetworkProfileId] = useState(base?.networkProfileId ?? '');
  const placementAnchorOptions = useMemo(() => isEdit ? [] : rulePlacementAnchorOptions(t, i18n.language, planeRules, persistedOrder), [t, i18n.language, planeRules, persistedOrder, isEdit]);
  const [placementChoice, setPlacementChoice] = useState<RulePlacementChoice>('default');
  const placementModeTrigger = useRef<HTMLButtonElement>(null);
  const [placementAnchor, setPlacementAnchor] = useState('');
  const placementMissing = placementChoice === 'before' && !placementAnchorOptions.some((item) => item.value === placementAnchor);
  const [showPlacementError, setShowPlacementError] = useState(false);
  const changePlacement = (value: string): void => {
    if (!isRulePlacementChoice(value)) return;
    setPlacementChoice(value);
    if (value !== 'before') setPlacementAnchor('');
    setShowPlacementError(false);
    touch();
  };
  const changePlacementAnchor = (value: string): void => {
    setPlacementAnchor(value);
    setShowPlacementError(false);
    touch();
  };
  const [test, setTest] = useState('');

  const [dirty, setDirty] = useState(false);
  /** 名称必填的提交后校验态（口径同 SubDialog:85 / AppAddDialog:65：提交才亮，输入即灭）。 */
  const [errName, setErrName] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const beginSubmit = useInputRequest(JSON.stringify([conds, name, networkProfileId, placementChoice, placementAnchor,
    logic, target, dnsAction, dnsFallbackAction, dnsResolver, dnsAnswerMode,
    dnsPredefinedRcode, dnsPredefinedAnswer, dnsPredefinedNs, dnsPredefinedExtra]));

  const touch = () => setDirty(true);

  // 分组类型选项（15×5，唯一映射源 = RULE_TYPE_CATEGORY）；禁用「已被其它条件占用」的类型（类型唯一）
  // 或「当前平台内核不支持」的类型（device 类 = source_mac/source_hostname，仅 Linux/macOS）。
  // 不做平台过滤的后果不是显示问题而是**静默失效**：Windows 用户能选中并保存成功，但生成 sing-box
  // 配置时 custom_rules.rs 会把整条条件丢掉且不报错 —— 规则实际行为与 UI 所示不符。
  // `id === currentType` 豁免：在 macOS/Linux 建的规则拿到 Windows 上打开，仍要能看到它当前的类型。
  const typeGroups = (currentType: RuleType): CselGroup[] => {
    const used = new Set(conds.map((c) => c.t));
    return RULE_CATEGORY_ORDER.map((cat) => ({
      label: t(ruleCategoryLabelKey(cat)),
      options: RULE_TYPE_IDS.filter((id) =>
        RULE_TYPES[id].category === cat && (id === currentType || isRuleTypePlatformSupported(id, nodePlatform))
      ).map((id) => ({
        value: id,
        label: t(ruleTypeNameKey(id)),
        disabled:
          id !== currentType &&
          (used.has(id) ||
            (dnsEnabled && !isRuleTypeDnsEffectSupported(id))),
      })),
    })).filter(group => group.options.length > 0);
  };

  /* 池条件的候选清单 / 检索 / 分组 / 排序快照——外提到 `use-rule-pools.ts`（判据/头注见该文件）。 */
  const {
    resItems,
    poolPhase,
    poolQuery,
    setPoolQuery,
    poolGroup,
    setPoolGroup,
    poolOnlySel,
    setPoolOnlySel,
    setPoolSnap,
    poolOptions,
    ruleSetMissing,
    poolEmptyText,
  } = useRulePools(conds, t);

  /** 类型切换 —— 判据与「为什么一律清空」在 `rule-cond.ts` 的 `setCondTypeAt` 头注。 */
  const setCondType = (i: number, tp: RuleType) => {
    setConds((prev) => setCondTypeAt(prev, i, tp));
    // 快照的第二个、也是**最后一个**重建时机：切类型 ⇒ 值被清空（`setCondTypeAt`）⇒ 快照归零。
    // 这一句以外不得有第二处 `setPoolSnap`，否则排序就退化成实时的（有门守）。
    setPoolSnap((prev) => ({ ...prev, [tp]: EMPTY_SNAP }));
    touch();
  };
  /** 勾选 / 取消一个候选值。 */
  const toggleCondValue = (i: number, value: string) => {
    setConds((prev) => toggleCondValueAt(prev, i, value));
    touch();
  };
  const setCondVal = (i: number, v: string) => {
    setConds((prev) => prev.map((c, idx) => (idx === i ? { t: c.t, v } : c)));
    touch();
  };
  const addCond = () => {
    const used = new Set(conds.map((c) => c.t));
    // findAddableRuleType = 「未占用 ∧ 本平台支持」，与下方按钮显隐同一口径（domain/rules.ts 的文档
    // 明写二者必须共用它，防「按钮显示但点了没结果」）。
    const next = findAddableRuleType(used, nodePlatform);
    if (!next) return;
    setConds((prev) => [...prev, { t: next, v: '' }]);
    touch();
  };
  const removeCond = (i: number) => {
    setConds((prev) => (prev.length > 1 ? prev.filter((_, idx) => idx !== i) : prev));
    touch();
  };

  const testResult = useRuleTestFold(conds, logic, test);

  const requestClose = () => {
    if (!dirty) {
      close();
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('rules.discardTitle'),
        message: (t) => t('rules.discardMsg'),
        confirmLabel: (t) => t('rules.discard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          close();
        },
      },
    });
  };

  /**
   * 删除本条规则 —— 原地二次点击（原型 :4095 `rule-del-dlg`），不再叠一层弹窗。
   *
   * 三条腿（撤销条目 / 暂存删除条目 / 直落盘）全在 `useRuleDelete` 里，与列表行内那颗垃圾桶共用；
   * 本处只留两件弹窗自己的事：成功即关窗、失败发一条右下角 toast（不关窗，让用户看得见原因）。
   */
  const baseSnapshot = useMemo(() => configCanonicalText(base ?? null), [base]);
  const deleteTargetChanged = useMemo(
    () => base !== currentRule && baseSnapshot !== configCanonicalText(currentRule ?? null),
    [base, baseSnapshot, currentRule],
  );
  const deleteIntentKey = `${RULE_DEL_KEY}:${initialPlane}:${baseSnapshot}`;
  const deleteConfirming = !deleteTargetChanged && armed === deleteIntentKey;
  // A rule change invalidates the confirmation even if the original snapshot returns later.
  useLayoutEffect(() => {
    if (deleteTargetChanged) reset();
  }, [deleteTargetChanged, reset]);
  const requestDelete = () => {
    if (!base) return;
    if (deleteTargetChanged) {
      toast.error(t('home.pendingHotConflict'));
      return;
    }
    confirmTwice(deleteIntentKey, () => {
      void (async () => {
        try {
          if (await deleteRule(base)) close();
        } catch (e) {
          console.error('[RuleDialog] delete failed:', e);
          const code = e instanceof IpcError ? e.code : e instanceof Error ? e.message : e;
          toast.error(t(code === 'RULE_CONFLICT' ? 'home.pendingHotConflict' : 'common.saveFailed'));
        }
      })();
    });
  };

  /* 校验 + route/DNS 二选一 effects 组装 + 暂存/落盘二选一——外提到 `rule-submit.ts`
     （route 与 DNS 的唯一耦合点即在那里：`effects.route`/`effects.dns` 二选一 + `collectionKey`）。 */
  const handleSubmit = () => {
    if (submitting) return;
    if (!isEdit && placementMissing) { setShowPlacementError(true); return; }
    const canAnnounce = configWriteFeedback();
    const currentInput = beginSubmit();
    return submitRule({
      ownsReceipt: currentInput,
      isCurrent: () => {
        const { stack } = useDialogStore.getState();
        return stack[stack.length - 1]?.instanceId === instanceId && currentInput();
      },
      t,
      conds,
      name,
      setErrName,
      networkProfileId,
      placement: chosenRulePlacement(placementChoice, placementAnchor),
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
      close: (outcome) => {
        close();
        if (outcome === 'saved' && canAnnounce()) {
          const operation = t(isEdit ? 'rules.editTitle' : 'rules.newTitle');
          toast.success(t('common.savedNamedValue', { action: operation, name: name.trim() }));
        }
      },
      loadConfig,
      setSubmitting,
    });
  };

  return (
    <Modal
      titleId="rule-dlg-title"
      title={isEdit ? t('rules.editTitle') : t('rules.newTitle')}
      className="form-dialog-material"
      onClose={requestClose}
      closeDisabled={submitting}
      icon={<RuleIcon />}
      footer={
        <>
          {isEdit && (
            <button
              type="button"
              className={cn('btn ghost', deleteConfirming && 'confirming')}
              style={{ marginRight: 'auto', color: 'hsl(var(--err))', borderColor: 'hsl(var(--err)/0.3)' }}
              disabled={submitting}
              onClick={requestDelete}
            >
              {deleteConfirming
                ? t('rules.deleteConfirmAgain')
                : t('rules.delete')}
            </button>
          )}
          <button type="button" className="btn ghost" disabled={submitting} onClick={requestClose}>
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
      {/* 规则名称（remarks，必填） */}
      <div className="fld">
        <label className="fld-l" htmlFor="rule-name">
          <span>{t('rules.name')}</span> <span className="req-star">*</span>
        </label>
        <input
          id="rule-name"
          className="input"
          value={name}
          onChange={(e) => {
            setName(e.target.value);
            setErrName(false);
            touch();
          }}
          placeholder={t('rules.namePh')}
        />
        {errName && <div className="err-line">{t('rules.errName')}</div>}
      </div>

      {!isEdit && (
        <>
          <div className="fld" data-rule-placement>
            <span className="fld-l">{t('rules.placement.title')}</span>
            <Csel ariaLabel={t('rules.placement.title')} value={placementChoice}
              options={rulePlacementOptions(t, placementAnchorOptions.length > 0 || placementChoice === 'before')}
              triggerButtonRef={placementModeTrigger} onChange={changePlacement} />
          </div>
          {placementChoice === 'before' && (
            <div className="fld" data-rule-placement-anchor>
              <span className="fld-l">{t('rules.placement.anchor')}</span>
              <Csel ariaLabel={t('rules.placement.anchor')} value={placementMissing ? '' : placementAnchor}
                options={placementAnchorOptions} placeholder={t('rules.placement.selectAnchor')}
                disabled={!placementAnchorOptions.length} disabledFocusFallback={placementModeTrigger}
                onChange={changePlacementAnchor} />
              {placementMissing && (showPlacementError || placementAnchor) && (
                <div className="err-line" role="alert">{t(placementAnchor ? 'rules.placement.stale' : 'rules.placement.selectAnchor')}</div>
              )}
            </div>
          )}
        </>
      )}

      {/* 匹配条件（多条件 AND/OR） */}
      <div className="fld">
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginBottom: 8 }}>
          <span className="fld-l" style={{ margin: 0 }}>
            {t('rules.conditions')}
            <InfoIcon tip={t('rules.conditionsHint')} triggerLabel={t('common.viewDetails', { title: t('rules.conditions') })} />
          </span>
          {conds.length >= 2 && (
            <div className="form-tabs" data-form-segments role="group" aria-label={t('rules.combineMode')}>
              {/* 裸 AND/OR 对非技术用户无信息量（且与 hover 卡上的中文「全部满足 / 满足任一」是
                  两套说法）。改用与 hover 卡**同一组 i18n key**（rules.combineAnd / combineOr），
                  弹窗与卡片再不会各说各话。 */}
              <button
                type="button"
                className={logic === 'and' ? 'on' : ''}
                aria-pressed={logic === 'and'}
                onClick={() => {
                  setLogic('and');
                  touch();
                }}
              >
                {t('rules.combineAnd')}
              </button>
              <button
                type="button"
                className={logic === 'or' ? 'on' : ''}
                aria-pressed={logic === 'or'}
                onClick={() => {
                  setLogic('or');
                  touch();
                }}
              >
                {t('rules.combineOr')}
              </button>
            </div>
          )}
        </div>

        {conds.map((c, i) => (
          <CondRow
            key={i}
            c={c}
            i={i}
            condsLength={conds.length}
            t={t}
            poolQuery={poolQuery}
            setPoolQuery={setPoolQuery}
            poolGroup={poolGroup}
            setPoolGroup={setPoolGroup}
            poolOnlySel={poolOnlySel}
            setPoolOnlySel={setPoolOnlySel}
            poolOptions={poolOptions}
            poolPhase={poolPhase}
            resItems={resItems}
            ruleSetMissing={ruleSetMissing}
            poolEmptyText={poolEmptyText}
            typeGroups={typeGroups}
            setCondType={setCondType}
            setCondVal={setCondVal}
            toggleCondValue={toggleCondValue}
            removeCond={removeCond}
            navigate={navigate}
            closeAll={closeAll}
          />
        ))}

        {/* 显隐口径 = addCond 的取值口径（findAddableRuleType），不能用 conds.length < 总数：
            Windows 少 2 个可用类型，按长度比会在无类型可加时仍显示按钮。 */}
        {findAddableRuleType(new Set(conds.map((c) => c.t)), nodePlatform) !== undefined && (
          <button type="button" className="btn ghost sm" style={{ marginTop: 8 }} onClick={addCond}>
            <svg viewBox="0 0 24 24" width={14} fill="none" stroke="currentColor" strokeWidth={1.8}>
              <path d="M12 5v14M5 12h14" />
            </svg>
            <span>{t('rules.addCondition')}</span>
          </button>
        )}
      </div>

      {/* 生效网络（spec §6.1）：放在效果区上方；字段不进 RULE_TYPES 描述符表（那张表只管条件类型）。 */}
      <div className="fld">
        <span className="fld-l">
          {t('rules.networkProfile.ruleField')}
          <InfoIcon tip={t('rules.networkProfile.ruleFieldHint')} />
        </span>
        <Csel
          id="rule-network-profile"
          ariaLabel={t('rules.networkProfile.ruleField')}
          value={networkProfileId}
          onChange={(value) => {
            if (value === NEW_PROFILE_CHOICE) {
              // 建完直接选中：onSaved 回传新 id（弹窗叠在本表单之上，关掉即回到这里）。
              open({
                kind: 'network-profile',
                onSaved: (id) => {
                  setNetworkProfileId(id);
                  touch();
                },
              });
              return;
            }
            setNetworkProfileId(value);
            touch();
          }}
          options={networkProfileOptions(networkProfiles ?? [], networkProfileId, t)}
        />
      </div>

      {routeEnabled && (
        <RuleRouteEffectFields
          t={t}
          target={target}
          setTarget={setTarget}
          targetGroups={targetGroups}
          targetOpenGroups={targetOpenGroups}
          touch={touch}
        />
      )}

      {dnsEnabled && (
        <RuleDnsEffectFields
          t={t}
          touch={touch}
          dnsResolver={dnsResolver}
          setDnsResolver={setDnsResolver}
          dnsAnswerMode={dnsAnswerMode}
          setDnsAnswerMode={setDnsAnswerMode}
          dnsAction={dnsAction}
          setDnsAction={setDnsAction}
          dnsFallbackAction={dnsFallbackAction}
          setDnsFallbackAction={setDnsFallbackAction}
          dnsPredefinedRcode={dnsPredefinedRcode}
          setDnsPredefinedRcode={setDnsPredefinedRcode}
          dnsPredefinedAnswer={dnsPredefinedAnswer}
          setDnsPredefinedAnswer={setDnsPredefinedAnswer}
          dnsPredefinedNs={dnsPredefinedNs}
          setDnsPredefinedNs={setDnsPredefinedNs}
          dnsPredefinedExtra={dnsPredefinedExtra}
          setDnsPredefinedExtra={setDnsPredefinedExtra}
          dnsActionGroups={dnsActionGroups}
          dnsFallbackGroups={dnsFallbackGroups}
          netenvStatus={netenvStatus}
        />
      )}

      <RuleTestFold t={t} test={test} setTest={setTest} testResult={testResult} />
    </Modal>
  );
}

export function RuleDialog({
  instanceId,
  ruleId,
  preset,
  initialPlane,
}: {
  instanceId: string;
  ruleId?: string;
  preset?: RulePreset;
  initialPlane?: 'route' | 'dns';
}) {
  // 展示面：编辑基准。读盘的话暂存过的规则再打开会显示改前的旧值。
  const plane = initialPlane ?? 'route';
  const rules = useEffectiveRules(plane);
  const base = ruleId ? rules.find((r) => r.id === ruleId) : undefined;
  // R1：key 绑定 ruleId —— 切换编辑目标 = 重挂 = 同步重新初始化，杜绝挂载后 reset。
  const formKey = `${plane}:${ruleId ?? `new:${preset?.type ?? ''}:${preset?.value ?? ''}`}`;
  return (
    <RuleForm
      instanceId={instanceId}
      key={formKey}
      base={base}
      isEdit={ruleId !== undefined}
      preset={preset}
      initialPlane={plane}
      planeRules={rules}
    />
  );
}

export default RuleDialog;
