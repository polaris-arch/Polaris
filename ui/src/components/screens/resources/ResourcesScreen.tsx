import { FloatingActions } from '@/shared/FloatingActions';
/**
 * ResourcesScreen: p102 source shelf alongside categorised resource cards.
 *
 * 数据流：api.ruleResources.list()（RuleResourceListItem[]）。下载/更新/重置经同 api。
 * 进度经 api.ruleResources.onProgress。
 *
 * # 内置 geo 行（`item.builtin`）—— 曾整体删除，本批恢复
 *
 * 删除时的判据是「后端 `rule_resources_list` 只列 `config.ruleResources`，`builtin` 恒 undefined ⇒
 * 四处分支全是死代码」，那在当时成立。两条阻塞已消解：后端补了 builtin 条目，行内更新对内置项走
 * `updateBuiltin(tag)` 而非 `redownload(id)`（后者按 id 查册，对 `builtin:*` 恒 `RULE_RESOURCE_NOT_FOUND`）。
 *
 * 内置行与外置行的三处行为差异：
 * - **更新腿不同**（见上）；
 * - **不可删**：内置 geo 被智能分流隐式依赖，后端 `rule_resources_delete` 对其也无路径 ⇒ 入口不渲染；
 * - **引用徽章走 `ref-badge sys`**：它们被智能分流隐式引用，`referencedBy` 实算恒为 0，
 *   显示「未引用」会误导用户去删（而删不掉）。
 */

import { resetBuiltinRuleResources } from '@/domain/builtin-rule-repair';
import { builtinRuleRepairErrorText } from '@/domain/action-error-text';
import { useAppStore } from '@/store/app-store';
import { configWriteFeedback } from '@/store/config-write-feedback';
import { useEffect, useMemo, useState, useCallback, useId } from 'react';
import { createPortal } from 'react-dom';
import { Modal } from '@/components/dialogs/Modal';
import { useTranslation } from 'react-i18next';
import { api } from '@/ipc';
import type {
  RuleResourceListItem,
  RuleResourceProgress,
  RuleResourceCategory,
} from '@/contracts/types';
import { fmtBytes } from '@/components/screens/shared/format';
import { relativeTimeTextIso } from '@/lib/relative-time';
import { categoryLabel } from '@/domain/rule-resource-catalog';
import { resourceUpdateFeedback, resourceUpdateOutcome } from '@/domain/resource-update-outcome';
import { cn } from '@/lib/utils';
import { ReferenceLinkIcon, ResetIcon, ResourceDownloadIcon } from '@/components/Icons';
import { toast } from '@/lib/error-handler';
import { useConfirmTwice } from '@/lib/confirm-twice';
import { useDialogStore } from '@/components/dialogs/dialog-store';
import { useEffectiveConfig, useEffectiveRules } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { useStagingActive } from '@/store/use-staging-active';
import { editRoute } from '@/lib/staged-config';
import { useAppPresetsStore } from '@/store/use-app-presets-store';
import { InfoIcon } from '@/components/InfoIcon';
import { ruleResourceAutoStatus, ruleResourceIntervalSelectValue } from '@/components/screens/settings/settings-logic';
import { useHoverCard, HoverCardPanel } from '@/components/hover-cards/HoverCard';
import { ResourceRefsHoverCardContent } from '@/components/hover-cards/ResourceRefsHoverCard';
import { dnsResourceRules, resourceRefs, type ResourceRef } from '@/domain/rule-resource-refs';

/** 资源来源过滤档（原型 .seg2「全部 / 内置 / 外置」）。 */
type SourceFilter = 'all' | 'builtin' | 'external';

/** 「重置内置资源」的原地二次确认 key（原型 :4198 `geo-reset`）。 */
const GEO_RESET_KEY = 'geo-reset';
/** 单条资源删除的 key 前缀（原型 :4217 `res-del`）。带 id ⇒ 武装 B 行会自动解除 A 行。 */
const RES_DEL_PREFIX = 'res-del:';

export function ResourcesScreen() {
  const { t, i18n } = useTranslation();
  const openDialog = useDialogStore((s) => s.open);
  const { armed, confirmTwice, reset } = useConfirmTwice();
  const [source, setSource] = useState<SourceFilter>('all');
  const [items, setItems] = useState<RuleResourceListItem[]>([]);
  const [loading, setLoading] = useState(true);
  // 诊断只进 console；DOM 只渲染稳定的本地化状态，避免把后端/运行时原文直接暴露给用户。
  const [error, setError] = useState(false);
  const [progress, setProgress] = useState<Record<string, RuleResourceProgress>>({});
  const [updatingAll, setUpdatingAll] = useState(false);
  const [updatingIds, setUpdatingIds] = useState<ReadonlySet<string>>(() => new Set());

  // 引用徽章 hover 卡（§1.5 refs）用：路由规则 + 应用分流 + 内置预设表，均已在 store，per-row 即时算即可。
  // 防御性兜底（IPC 边界不可信 TS 类型承诺）：即便 store 现状默认已是 []，仍显式 ?? []，避免 store 形态漂移时
  // resourceRefs 内部 for..of / .filter 在 undefined 上炸。
  const rules = useEffectiveRules() ?? [];
  const config = useEffectiveConfig();
  const dnsRules = dnsResourceRules(config, useEffectiveRules('dns'));
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);
  const effectiveResourceIds = useMemo(
    () =>
      config === null
        ? null
        : new Set((config.ruleResources ?? []).map((resource) => resource.id)),
    [config]
  );
  const builtinPresets = useAppPresetsStore((s) => s.presets) ?? [];
  const presetsLoaded = useAppPresetsStore((s) => s.loaded);
  const refsComplete = config !== null &&
    (presetsLoaded || !config.appRules?.some((rule) => rule.enabled));
  const loadPresets = useAppPresetsStore((s) => s.loadPresets);
  useEffect(() => {
    void loadPresets();
  }, [loadPresets]);

  // 拉取资源列表
  const reload = useCallback(async () => {
    setLoading(true);
    setError(false);
    try {
      const list = await api.ruleResources.list();
      // A failed or malformed read must not masquerade as a known empty catalogue.
      if (Array.isArray(list)) setItems(list);
      else setError(true);
    } catch (err) {
      console.error('[ResourcesScreen] list failed:', err);
      setError(true);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void reload();
  }, [reload]);

  // 订阅下载进度
  useEffect(() => {
    let cancelled = false;
    const cleanupTimers = new Set<ReturnType<typeof setTimeout>>();
    const off = api.ruleResources.onProgress((p) => {
      if (cancelled) return;
      setProgress((prev) => ({ ...prev, [p.id]: p }));
      // cancelled 与 done/error 同属终态：都要清进度 + 重拉列表。漏掉它 → 取消后那行永远停在
      // spinner（后端已经中止了，界面却还在转圈 = 假进行中）。
      if (p.status === 'done' || p.status === 'error' || p.status === 'cancelled') {
        // 完成后清该条进度 + 重拉列表（拿到最新 size/downloadedAt）
        const timer = setTimeout(() => {
          cleanupTimers.delete(timer);
          if (cancelled) return;
          setProgress((prev) => {
            const next = { ...prev };
            delete next[p.id];
            return next;
          });
          void reload();
        }, 300);
        cleanupTimers.add(timer);
      }
    });
    return () => {
      cancelled = true;
      off();
      for (const timer of cleanupTimers) clearTimeout(timer);
      cleanupTimers.clear();
    };
  }, [reload]);

  // Counts and groups must use the same effective catalogue, including staged deletions.
  const catalogue = useMemo(() => {
    const list = effectiveResourceIds === null ? items
      : items.filter((resource) => resource.builtin || effectiveResourceIds.has(resource.id));
    return [...list].sort((a, b) => a.name.localeCompare(b.name));
  }, [effectiveResourceIds, items]);
  const builtinCount = catalogue.filter((item) => item.builtin).length;
  const counts: Record<SourceFilter, number> = {
    all: catalogue.length, builtin: builtinCount, external: catalogue.length - builtinCount,
  };
  const filtered = useMemo(() => source === 'all' ? catalogue : catalogue.filter((item) =>
    source === 'builtin' ? item.builtin : !item.builtin), [catalogue, source]);
  const updateStatus = config ? ruleResourceAutoStatus(config) : null;
  const updatePolicy = updateStatus === 'active' && config
    ? t('resources.autoUpdateInfoActive', { hours: Number(ruleResourceIntervalSelectValue(config)) })
    : updateStatus === 'off' ? t('mobileSettings.update.ruleResourceOff') : t('mobileSettings.update.ruleResourceManual');

  const grouped = useMemo(() => {
    const map = new Map<RuleResourceCategory, RuleResourceListItem[]>();
    filtered.forEach((r) => {
      const arr = map.get(r.category) ?? [];
      arr.push(r);
      map.set(r.category, arr);
    });
    return [...map.entries()];
  }, [filtered]);

  // 更新族统一 reload：进度事件的 done/error 帧已会触发 reload，但那条路径只覆盖「至少产出了一个
  // 计划」的项——入参非法/不在册的项直接返错、不发进度帧，列表就再也不刷新了。故命令返回后兜一次。
  const handleUpdateAll = useCallback(async () => {
    if (updatingAll || updatingIds.size > 0) return;
    setUpdatingAll(true);
    toast.info(() => i18n.t('resources.updateAllStarted'), { key: 'resource-update-all', sticky: true });
    try {
      const feedback = resourceUpdateFeedback(
        resourceUpdateOutcome(await api.ruleResources.updateAll(), new Set(items.map((item) => item.id)).size), i18n.t,
      );
      if (feedback.tone === 'error') toast.error(feedback.text, undefined, { key: 'resource-update-all' });
      else toast[feedback.tone](feedback.text, { key: 'resource-update-all' });
    } catch (err) {
      console.error('[ResourcesScreen] updateAll failed:', err);
      toast.error(() => i18n.t('resources.updateAllFailed'), undefined, { key: 'resource-update-all' });
    } finally {
      setUpdatingAll(false);
      void reload();
    }
  }, [i18n, items, reload, updatingAll, updatingIds]);

  const handleUpdateOne = useCallback(
    async (item: RuleResourceListItem) => {
      if (updatingAll || updatingIds.has(item.id)) return;
      setUpdatingIds((prev) => new Set(prev).add(item.id));
      try {
        // 内置 geo 与外置资源是**两条腿**：内置项从不入 `config.ruleResources`，走 `redownload(id)`
        // 恒返 `RULE_RESOURCE_NOT_FOUND`。内置腿按 tag（= `item.name`）取上游地址、原子换
        // `<userData>/rules/` 里的生效副本。
        const result = item.builtin
          ? await api.ruleResources.updateBuiltin(item.name)
          : await api.ruleResources.redownload(item.id);
        const feedback = resourceUpdateFeedback(resourceUpdateOutcome([result], 1), i18n.t);
        toast[feedback.tone](feedback.text);
      } catch (err) {
        console.error('[ResourcesScreen] update failed:', err);
        toast.error(() => i18n.t('resources.updateFailed'));
      } finally {
        setUpdatingIds((prev) => { const next = new Set(prev); next.delete(item.id); return next; });
        void reload();
      }
    },
    [i18n, reload, updatingAll, updatingIds],
  );

  /**
   * 删除单条资源 —— 原地二次点击（原型 :4217 `res-del`），**无条件**确认。
   *
   * 改形态前是「后端说要才确认」：先不带 force 探一次，只有被启用规则引用时后端才回 `needConfirm`
   * 并弹窗；**未被引用的最常见路径上确认整个不存在**（点一下即删）。原型那颗是无条件 confirmTwice，
   * 被引用时只是**换文案**，不是换有无。
   *
   * 运行期第二下只形成 `ruleResources/<id> = null` 的暂存意图；保存后文件仍在，Apply 才 unlink。
   * 停核/暂存未启用时才直接发 `force:true`：确认已经在按钮上完成，后端那条 needConfirm 探测腿
   * 不再重复一次。两条路径删除范围相同，区别只在物理删除时机。
   *
   * 「被 N 条规则引用」这份信息不随弹窗一起消失：行上常驻 `RefBadge`（数字 + hover 明细），
   * 武装态的 title 再复述一次原型那句警告 —— 从「点开才看得见」变成「一直看得见」。
   */
  const handleDeleteOne = useCallback(
    (item: RuleResourceListItem) => {
      confirmTwice(`${RES_DEL_PREFIX}${item.id}`, () => {
        if (editRoute('ruleResources', stagingEnabled) === 'staged') {
          void submitEdit({
            id: `resource:${item.id}`,
            kind: 'resource',
            label: `${t('common.delete')} ${item.name}`,
            entityPath: ['ruleResources', item.id],
            nextValue: null,
          });
          return;
        }
        void (async () => {
          try {
            const canAnnounce = configWriteFeedback();
            await api.ruleResources.delete(item.id, true);
            // 原型 :4217 res-del → notify('资源已删除')（中性 kind，非 'ok'）。
            if (canAnnounce()) toast.info(() => i18n.t('resources.deleteDone'));
          } catch (err) {
            console.error('[ResourcesScreen] delete failed:', err);
            toast.error(() => i18n.t('resources.deleteFail'));
          } finally {
            void reload();
          }
        })();
      });
    },
    [confirmTwice, i18n, reload, submitEdit, stagingEnabled, t],
  );

  /**
   * 取消在途下载（原型 :5376 `res-cancel`）。后端 `rule_resources_cancel` 用 `select!` 丢弃传输
   * future → 真中断连接，不落盘不入册（见 commands/rules.rs `download_with_progress` 的取消段）。
   *
   * `cancelled === 0` = 点下去时下载恰好已结束（竞态）→ 如实告知「已完成，无需取消」，不静默。
   * 终态帧（`status:'cancelled'`）由后端发回，onProgress 那条腿负责清行 + reload。
   */
  const handleCancelOne = useCallback(
    async (item: RuleResourceListItem) => {
      try {
        const r = await api.ruleResources.cancel(item.id);
        if (!r || r.cancelled === 0) {
          toast.info(() => i18n.t('resources.cancelAlreadyDone'));
          void reload();
        }
      } catch (err) {
        console.error('[ResourcesScreen] cancel failed:', err);
        toast.error(() => i18n.t('resources.cancelFailed'));
      }
    },
    [i18n, reload],
  );

  /** 重置内置资源 —— 原地二次点击（原型 :4198 `geo-reset`）。此前**零闸门**：一键覆盖 geosite + geoip
   *  两类全部内置资源，点错没有任何拦截。 */
  const handleResetBuiltin = useCallback(() => {
    confirmTwice(GEO_RESET_KEY, () => {
      void (async () => {
        // 单一「重置内置资源」按钮 = 重置**全部**内置资源（geosite + geoip 两类）。
        // 传 'geosite' 只命中后端的 geosite 分支 → geoip-cn 等内置 GeoIP 项被静默漏掉，按钮名不副实。
        // 后端 rule_resources_reset_builtin 对无法识别的 tag 走 `_ => None` = 两类全重置，故传 'all'。
        try {
          const canAnnounce = configWriteFeedback();
          const outcome = await resetBuiltinRuleResources(useAppStore.getState().refreshProxyStatus);
          // 原型 :4198 geo-reset → notify('内置资源已重置','ok')。
          if (outcome === 'unconfirmed') toast.warning(() => i18n.t('resources.repairBuiltinUnconfirmed'));
          else if (outcome === 'online' && canAnnounce()) toast.success(() => i18n.t('resources.resetBuiltinDone'));
        } catch (err) {
          console.error('[ResourcesScreen] resetBuiltin failed:', err);
          toast.error(() => builtinRuleRepairErrorText(err, i18n.t));
        } finally {
          void reload();
        }
      })();
    });
  }, [confirmTwice, i18n, reload]);

  return (
    <section id="s-resources" className="screen">
      <h1 className="sr-only">{t('sidebar.ruleResources')}</h1>

      <FloatingActions showCollapseIcon onCollapse={armed === GEO_RESET_KEY ? reset : undefined}>
        <div className="floating-action-grid floating-action-tiles resource-dock-actions">
          <button
            type="button"
            className="btn ghost"
            data-collapse-floating-actions
            onClick={() => openDialog({ kind: 'res-catalog' })}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
              <path d="M4 6h16M4 12h16M4 18h10" />
            </svg>
            <span>{t('resources.catalog')}</span>
          </button>
          <button
            type="button"
            className="btn ghost resource-dock-download"
            aria-label={t('resources.urlDownload')}
            data-collapse-floating-actions
            onClick={() => openDialog({ kind: 'res-url' })}
          >
            <ResourceDownloadIcon />
            <span>{t('resources.download')}</span>
          </button>
          <button type="button" className="btn ghost sm resource-dock-update" data-collapse-floating-actions disabled={updatingAll || updatingIds.size > 0 || loading || error || items.length === 0} onClick={handleUpdateAll}>
            <svg viewBox="0 0 24 24" width={14} fill="none" stroke="currentColor" strokeWidth={1.8}>
              <path d="M4 4v6h6M20 20v-6h-6" />
              <path d="M4 10a8 8 0 0114-3M20 14a8 8 0 01-14 3" />
            </svg>
            <span>{t('resources.update')}</span>
          </button>
          <button
            type="button"
            className={cn('btn ghost resource-dock-reset', armed === GEO_RESET_KEY && 'confirming')}
            aria-label={t(armed === GEO_RESET_KEY ? 'resources.resetBuiltinConfirm' : 'resources.resetBuiltin')}
            onClick={handleResetBuiltin}
          >
            <ResetIcon />
            <span>
              {armed === GEO_RESET_KEY
                ? t('resources.resetBuiltinConfirm')
                : t('resources.resetShort')}
            </span>
          </button>
        </div>
      </FloatingActions>

      <div className="resource-source-shelf">
        <div className="seg2 resource-source-tabs" role="group" aria-label={t('resources.srcFilter')}>
          {(['all', 'builtin', 'external'] as const).map((s) => (
            <button key={s} type="button" aria-pressed={source === s} onClick={() => setSource(s)}>
              {s === 'all' ? t('resources.src.all')
                : s === 'builtin' ? t('resources.src.builtin') : t('resources.src.external')}
              {!loading && !error && <span className="resource-source-count"><span aria-hidden="true">·</span>{counts[s]}</span>}
            </button>
          ))}
        </div>
        <div className="resource-source-policy">
          {updateStatus !== null && (
            <>
              <span className={cn('pill', updateStatus === 'active' && 'ok')}>
                {updateStatus === 'active' ? t('resources.autoUpdateOnLabel') : t('resources.autoUpdateOffLabel')}
              </span>
              <InfoIcon
                tip={updatePolicy}
                triggerLabel={t('common.viewDetails', { title: t('resources.autoUpdateOnLabel') })}
              />
            </>
          )}
        </div>
      </div>

      <div className="resource-category-stack">
        {loading ? (
          <div className="res-table"><div className="res-row">
            <span className="res-name">
              <span className="spinner" />
              {t('resources.loading')}
            </span>
            <span />
            <span className="rc-hide" />
            <span className="res-actions" />
          </div></div>
        ) : error ? (
          <div className="res-table"><div className="res-row">
            <span className="res-name" style={{ color: 'hsl(var(--err))' }}>
              {t('resources.loadError')}
            </span>
            <span />
            <span className="rc-hide" />
            <span className="res-actions" />
          </div></div>
        ) : grouped.length === 0 ? (
          <div className="res-table"><div className="res-empty">
            {t('resources.empty')}
          </div></div>
        ) : (
          grouped.map(([cat, catItems]) => (
            <section className="res-table resource-category-card" key={cat}
              aria-label={categoryLabel(cat, t('resources.categoryCustom'))}>
              <div className="res-grp">
                <span>{categoryLabel(cat, t('resources.categoryCustom'))}</span>
                <span className="grp-count mono">{catItems.length}</span>
              </div>
              <div className="res-row head">
                <span>{t('resources.col.name')}</span>
                <span>{t('resources.col.size')}</span>
                <span className="rc-hide">{t('resources.col.updated')}</span>
                <span className="res-actions" />
              </div>
              {catItems.map((item) => (
                <ResRow
                  key={item.id}
                  item={item}
                  progress={progress[item.id]}
                  updateBusy={updatingAll || updatingIds.has(item.id)}
                  deleteConfirming={armed === `${RES_DEL_PREFIX}${item.id}`}
                  onUpdate={() => handleUpdateOne(item)}
                  onCancel={() => handleCancelOne(item)}
                  onDelete={() => handleDeleteOne(item)}
                  refsComplete={refsComplete}
                  refs={resourceRefs(
                    item.id,
                    rules,
                    config?.appRules ?? [],
                    builtinPresets,
                    config?.customAppPresets,
                    dnsRules,
                  )}
                />
              ))}
            </section>
          ))
        )}
      </div>
    </section>
  );
}

/** 单行资源（含引用徽章 + 更新/进度态）。 */
function ResRow({
  item,
  progress,
  updateBusy,
  deleteConfirming,
  onUpdate,
  onCancel,
  onDelete,
  refs,
  refsComplete,
}: {
  item: RuleResourceListItem;
  progress?: RuleResourceProgress;
  updateBusy: boolean;
  deleteConfirming: boolean;
  onUpdate: () => void;
  onCancel: () => void;
  onDelete: () => void;
  refs: ResourceRef[];
  refsComplete: boolean;
}) {
  const { t } = useTranslation();
  const downloading = progress?.status === 'downloading';
  const errorState = progress?.status === 'error';
  // 取消是终态但**不是失败**：不用 warn 配色，也不说「更新失败」（源没挂，是用户自己停的）。
  const cancelledState = progress?.status === 'cancelled';
  // Match the live details/mobile count once the effective rules are known.
  // While app presets are unavailable, do not weaken the backend's warning.
  const referenceCount = refsComplete ? refs.length : Math.max(item.referencedBy, refs.length);
  /** 武装态的删除提示语 —— 被引用时用原型 :4217 那句带条数的警告，未引用时用「删除该资源？」。 */
  const deleteLabel = !deleteConfirming
    ? t('common.delete')
    : referenceCount > 0
      ? t('resources.deleteConfirmRefd', {
          count: referenceCount,
        })
      : t('resources.deleteConfirmPlain');
  const updatedText = errorState
    ? t('resources.updateFailed')
    : cancelledState
      ? t('resources.cancelled')
      : downloading && progress?.percent != null
        ? `${Math.floor(progress.percent)}%`
        : relativeTimeTextIso(item.downloadedAt, t) || '—';

  return (
    <div className="res-row">
      <span className="res-name">
        <span className="res-title">{item.name}</span>
        <span className="pill region">
          {item.builtin ? t('resources.src.builtin') : t('resources.src.external')}
        </span>
        <RefBadge item={item} refs={refs} referenceCount={referenceCount} />
      </span>
      <span className="mono">{fmtBytes(item.size)}</span>
      <span
        className={cn('rc-hide', errorState && 'warn')}
        style={errorState ? { color: 'hsl(var(--warn))' } : undefined}
      >
        {downloading && progress?.percent != null ? (
          // 原型 :1992 .res-prog style="width:120px"（geoip-cn 演示行）——逐字带上，非交给 flex 默认撑满。
          <div className="res-prog" style={{ width: 120 }}>
            <span className="bar">
              <i style={{ width: `${progress.percent}%` }} />
            </span>
            <span>{updatedText}</span>
          </div>
        ) : (
          updatedText
        )}
      </span>
      <span className="res-actions">
        {downloading ? (
          /* 原型 :5376 下载中格：spinner + 「取消」按钮（enhanceResRows 亦在 spinner 旁 append
             data-act="res-cancel"）。后端 rule_resources_cancel 真中断传输，非仅隐藏 spinner。 */
          <>
            <span className="spinner" style={{ width: 14, height: 14 }} />
            <button
              type="button"
              className="nd-a res-cancel"
              onClick={onCancel}
              data-tip={t('resources.cancel')}
              aria-label={t('resources.cancel')}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                <path d="M5 5l14 14M19 5L5 19" />
              </svg>
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="nd-a"
              style={errorState ? { color: 'hsl(var(--warn))' } : undefined}
              onClick={onUpdate}
              disabled={updateBusy}
              data-tip={errorState ? t('resources.retryNow') : t('resources.update')}
              aria-label={errorState ? t('resources.retryNow') : t('resources.update')}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                <path d="M4 4v6h6" />
                <path d="M4 10a8 8 0 0114-3" />
              </svg>
            </button>
            {/* 内置 geo 被智能分流隐式依赖、后端 `rule_resources_delete` 对其也无路径 ⇒ **入口不渲染**
                （而非渲染后禁用：一颗点了必然失败的按钮比没有更坏）。要复原走页头「重置内置资源」。
                确认 = 原地二次点击（原型 :4217）：图标钮无 `<span>` 可换文案 ⇒ 只靠 `.nd-a.confirming`
                翻红 + title/aria-label 换成提示语（纯颜色状态对键盘/读屏用户不可达，同 NodeCard）。
                被规则引用时换成原型那句更重的警告 —— 原型只换文案、不换有无确认。 */}
            {!item.builtin && (
              <button
                type="button"
                className={cn('nd-a err', deleteConfirming && 'confirming')}
                onClick={onDelete}
                data-tip={deleteLabel}
                aria-label={deleteLabel}
              >
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                  <path d="M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13" />
                </svg>
              </button>
            )}
          </>
        )}
      </span>
    </div>
  );
}

/** Pointer hover previews a few references; the activatable badge opens the entire read-only list. */
function RefBadge({ item, refs, referenceCount }: { item: RuleResourceListItem; refs: ResourceRef[]; referenceCount: number }) {
  const { t } = useTranslation();
  const hover = useHoverCard<HTMLButtonElement>();
  const [open, setOpen] = useState(false);
  const detailsId = useId();
  const titleId = useId();
  const summaryId = useId();
  const explicit = referenceCount > 0;
  const summary = explicit ? t('resources.refCountAria', { count: referenceCount })
    : t(item.builtin ? 'resources.smartRouting' : 'resources.unreferenced');

  if (!explicit && !item.builtin) return (
    <span className="ref-badge none" data-tip={summary} aria-label={summary}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} aria-hidden="true">
        <path d="M6 12h12" />
      </svg>
    </span>
  );
  const entries: ResourceRef[] = explicit ? refs : [{ kind: 'system', label: t('resources.refSystemBaseline') }];
  const preview = entries.slice(0, 5).filter(ref => ref.label.length <= 96);
  const icon = explicit ? <ReferenceLinkIcon strokeWidth={2} /> : (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden="true">
      <circle cx="12" cy="12" r="9" />
      <path d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18" />
    </svg>
  );
  const close = () => setOpen(false);

  return (
    <>
      <button
        type="button"
        style={{ border: 0 }}
        className={explicit ? 'ref-badge' : 'ref-badge sys'}
        ref={hover.triggerRef}
        {...hover.triggerHandlers}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-describedby={!open && hover.open ? detailsId : undefined}
        aria-label={summary}
        onClick={(event) => {
          // A WebKit pointer click need not focus its trigger automatically.
          event.currentTarget.focus({ preventScroll: true });
          hover.dismiss();
          setOpen(true);
        }}
      >
        {icon}
        {explicit && <bdi>{referenceCount}</bdi>}
      </button>
      <HoverCardPanel id={detailsId} cardRef={hover.cardRef} open={!open && hover.open} pos={hover.pos}
        onMouseEnter={hover.cardHandlers.onMouseEnter} onMouseLeave={hover.cardHandlers.onMouseLeave}>
        <div className="resource-ref-preview">
          <b>{summary}</b>
          {preview.length > 0 && <ResourceRefsHoverCardContent refs={preview} />}
        </div>
      </HoverCardPanel>
      {open && createPortal(
        <Modal className="resource-ref-dialog form-dialog-material" icon={icon} title={item.name} titleId={titleId} onClose={close}
          footer={<button type="button" className="btn" onClick={close}>{t('common.close')}</button>}>
          <div className="resource-ref-detail-list" tabIndex={0} data-autofocus role="region" aria-labelledby={summaryId}>
            <b id={summaryId}>{summary}</b>
            {entries.length > 0 && <ResourceRefsHoverCardContent refs={entries} />}
            {entries.length < referenceCount && (
              <p>{t('resources.refIncomplete', { shown: entries.length, total: referenceCount })}</p>
            )}
          </div>
        </Modal>,
        document.body,
      )}
    </>
  );
}

export default ResourcesScreen;
