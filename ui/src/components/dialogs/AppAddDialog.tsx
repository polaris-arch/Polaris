/**
 * AppAddDialog —— 添加自定义应用弹窗（原型 #app-add-dialog :2589-2656，aad* :4634-4762）。
 *
 * geosite/geoip 标签池 = **内置清单（=随包）∪ 已下载资源**，而非硬编码列表。两者都要：内置清单
 * 现已收敛成随包表的投影（不再含 geoip-jp / geosite-apple 这类只列不随包的条目），只取它就等于把
 * 用户从「外置」tab 下回来的资源挡在选择池外 —— 下得到、选不上。反过来只取已下载也不行：随包项
 * 在盘上但不入 `config.ruleResources`，`list()` 里靠 `builtin:` 前缀那批才带得出来。
 * 「本地是否已下载」用 `api.ruleResources.list()` + `domain/rule-resource-refs.availableResourceTagSet`
 * （既有正向判定，D5 直接复用，非重新实现）。选中标签缺失本地资源时仅作提醒（不阻断提交——提交
 * 只是写 config，不触发下载）。
 *
 * 提交：无编辑态（自定义应用仅新增）。写实体级配置事务；后端在最新 `customAppPresets` 上按 id
 * 追加，避免两个窗口各拿旧数组后整字段覆盖。
 */

import { configWriteFeedback } from '@/store/config-write-feedback';
import { useCallback, useEffect, useId, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from '@/lib/error-handler';
import { useAppStore } from '@/store/app-store';
import { useNavStore } from '@/store/nav-store';
import { api } from '@/ipc';
import type { CustomAppPreset } from '@/contracts/types';
import { hasAppPresetMatch } from '@/domain/app-rules-preset';
import { shouldNoteProcessScope, validateRuleValue } from '@/domain/rules';
import { desktopTakeoverMode } from '@/domain/endpoint-routes';
import { AppIconPicker, useAppIconDraft } from '@/shared/AppIconPicker';
import { availableResourceTagSet } from '@/domain/rule-resource-refs';
import { cn } from '@/lib/utils';
import { editRoute } from '@/lib/staged-config';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { useStagingActive } from '@/store/use-staging-active';
import { AppMatchConditions, type AppMatchKind } from '@/shared/AppMatchConditions';
import { Modal } from './Modal';
import { Csel, type CselOption } from './Csel';
import { useDialogStore } from './dialog-store';
import { parseProcessNames } from './process-selection';
import { formatConditionValues } from './rule-cond';

type TagKind = 'geosite' | 'geoip';

function AppAddIcon() {
  return (
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
      <rect x="4" y="4" width="16" height="16" rx="2" />
      <path d="M12 9v6M9 12h6" />
    </svg>
  );
}

export function AppAddDialog({ instanceId }: { instanceId: string }) {
  const { t } = useTranslation();
  const open = useDialogStore((s) => s.open);
  const closeInstance = useDialogStore((state) => state.closeInstance);
  const close = useCallback(() => closeInstance(instanceId), [closeInstance, instanceId]);
  const closeAll = useDialogStore((s) => s.closeAll);
  const navigate = useNavStore((s) => s.navigate);
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);
  const takeoverMode = useAppStore((s) => desktopTakeoverMode(s.proxyStatus, s.config?.proxyModeType));
  const showProcessScope = shouldNoteProcessScope('processName', takeoverMode);
  const processScopeId = useId();

  // ── 基础字段 ──
  const [name, setName] = useState('');
  const [category, setCategory] = useState('video');
  const [customCategory, setCustomCategory] = useState('');
  const [proc, setProc] = useState('');
  const procNames = parseProcessNames(proc);
  const [errName, setErrName] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const icon = useAppIconDraft(name);

  // ── 资源标签 ──
  const [active, setActive] = useState<AppMatchKind>('process');
  const [tagQuery, setTagQuery] = useState('');
  const [geositeSel, setGeositeSel] = useState<Set<string>>(new Set());
  const [geoipSel, setGeoipSel] = useState<Set<string>>(new Set());
  const [submittedMatch, setSubmittedMatch] = useState(false);
  const hasMatch = hasAppPresetMatch(geositeSel, geoipSel, procNames);
  const [catalogTags, setCatalogTags] = useState<{ geosite: string[]; geoip: string[] }>({
    geosite: [],
    geoip: [],
  });
  const [available, setAvailable] = useState<Set<string>>(new Set());

  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const [catalog, resources] = await Promise.all([
          api.ruleResources.getCatalog(),
          api.ruleResources.list(),
        ]);
        if (!alive) return;
        const byName = (a: string, b: string) => a.localeCompare(b);
        const avail = availableResourceTagSet(resources);
        // 池子按 kind 收：两侧都产出裸名（`youtube`），因为预设存的 geositeTags 就是裸名，
        // 带上 `geosite-` 前缀存进去会拼成 `geosite-geosite-youtube`。
        const poolOf = (kind: TagKind) => {
          // 内置侧只剩 geosite/geoip 两个 category（lite 从不随包，已不在内置清单里）；
          // 下载来的 lite 走 avail 那支，`geosite-lite-cn` → 裸名 `lite-cn`，回拼恰好还原。
          const names = catalog.items.filter((i) => i.category === kind).map((i) => i.name);
          for (const tag of avail) {
            if (tag.startsWith(`${kind}-`)) names.push(tag.slice(kind.length + 1));
          }
          return [...new Set(names)].sort(byName);
        };
        setCatalogTags({ geosite: poolOf('geosite'), geoip: poolOf('geoip') });
        setAvailable(avail);
      } catch (e) {
        console.error('[AppAddDialog] load catalog/resources failed:', e);
      }
    })();
    return () => {
      alive = false;
    };
  }, []);

  const tagKind = active === 'geosite' || active === 'geoip' ? active : null;
  const curSel = tagKind === 'geoip' ? geoipSel : geositeSel;
  const filteredTags = useMemo(() => {
    if (!tagKind) return [];
    const tags = catalogTags[tagKind];
    const q = tagQuery.trim().toLowerCase();
    return q ? tags.filter((tag) => tag.toLowerCase().includes(q)) : tags;
  }, [catalogTags, tagKind, tagQuery]);

  const toggleTag = (kind: TagKind, tag: string) => {
    const setter = kind === 'geoip' ? setGeoipSel : setGeositeSel;
    setter((prev) => {
      const next = new Set(prev);
      if (next.has(tag)) next.delete(tag);
      else next.add(tag);
      return next;
    });
  };

  const missingCount = [...geositeSel].filter((tag) => !available.has(`geosite-${tag}`)).length
    + [...geoipSel].filter((tag) => !available.has(`geoip-${tag}`)).length;

  const dirty = Boolean(
    name.trim() || category !== 'video' || customCategory.trim()
    || geositeSel.size || geoipSel.size || procNames.length || icon.dirty,
  );

  const requestClose = () => {
    if (!dirty) {
      close();
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (t) => t('appAdd.discardTitle'),
        message: (t) => t('appAdd.discardMsg'),
        confirmLabel: (t) => t('node.discard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          close();
        },
      },
    });
  };

  const handleSubmit = async () => {
    const trimmedName = name.trim();
    const nameEmpty = !trimmedName;
    setErrName(nameEmpty);
    setSubmittedMatch(true);
    if (nameEmpty || !hasMatch) return;
    if (procNames.some((value) => !validateRuleValue('processName', value))) {
      toast.error(t('rules.invalidHead'), t('rules.types.processName.desc'));
      return;
    }

    setSubmitting(true);
    try {
      const preset: CustomAppPreset = {
        id: `custom-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 7)}`,
        name: trimmedName,
        emoji: icon.fallback,
        geositeTags: [...geositeSel],
        category: category === 'custom' ? customCategory.trim() || 'custom' : category,
      };
      if (geoipSel.size > 0) preset.geoipTags = [...geoipSel];

      await icon.cacheInto(preset);
      if (procNames.length > 0) preset.processNames = procNames;

      // 配置暂存闸门：`customAppPresets` 是 UserConfig 字段（Class B），提交的就是**整个**
      // `CustomAppPreset`，天然满足重放要求的「幂等整体替换」。
      // 上面那次图标缓存不构成 W-3：它落的是本地图标缓存文件、不是配置的一部分，
      // 「重置」后至多留一个没人引用的缓存文件（不改变任何配置语义、也无远端效应）。
      if (editRoute('customAppPresets', stagingEnabled) === 'staged') {
        const result = await submitEdit({
          id: `appPreset:${preset.id}`,
          kind: 'appPreset',
          label: `${t('appAdd.title')} ${preset.name}`,
          entityPath: ['customAppPresets', preset.id],
          nextValue: preset,
        });
        if (result === 'ignored') return;
        close();
        return;
      }
      const canAnnounce = configWriteFeedback();
      await useAppStore.getState().mutateConfigEntities([
        { collection: 'customAppPresets', entityId: preset.id, value: preset },
      ]);
      close();
      if (canAnnounce()) toast.success(t('common.savedNamedValue', { action: t('appAdd.title'), name: preset.name }));
    } catch (e) {
      console.error('[AppAddDialog] save failed:', e);
      toast.error(t('common.saveFailed'));
    } finally {
      setSubmitting(false);
    }
  };

  const categoryOptions: CselOption[] = [
    { value: 'video', label: t('appPolicy.cat.video') },
    { value: 'social', label: t('appPolicy.cat.social') },
    { value: 'ai', label: 'AI' },
    { value: 'tools', label: t('appPolicy.cat.tools') },
    { value: 'game', label: t('appPolicy.cat.game') },
    { value: 'custom', label: t('appAdd.catCustom') },
  ];

  return (
    <Modal
      className="form-dialog-material"
      titleId="aad-title"
      title={t('appAdd.title')}
      onClose={requestClose}
      icon={<AppAddIcon />}
      footer={
        <>
          <button type="button" className="btn ghost" onClick={requestClose}>
            {t('common.cancel')}
          </button>
          <button
            type="button"
            className="btn flow"
            onClick={() => void handleSubmit()}
            disabled={submitting}
          >
            {t('appAdd.submit')}
          </button>
        </>
      }
    >
      {/* 图标 */}
      <AppIconPicker draft={icon} />

      {/* 名称 + 分类 */}
      <div className="fld">
        <div style={{ display: 'grid', gridTemplateColumns: '1fr 160px', gap: 10 }}>
          <div>
            <label className="fld-l" htmlFor="aad-name">
              <span>{t('appAdd.name')}</span> <span className="req-star">*</span>
            </label>
            <input
              id="aad-name"
              className="input"
              value={name}
              onChange={(e) => {
                setName(e.target.value);
                setErrName(false);
              }}
              placeholder={t('appAdd.namePh')}
            />
          </div>
          <div>
            <div className="fld-l">
              {t('appAdd.category')}
            </div>
            <Csel
              id="aad-cat"
              ariaLabel={t('appAdd.category')}
              value={category}
              onChange={setCategory}
              options={categoryOptions}
            />
          </div>
        </div>
        {errName && <div className="err-line">{t('appAdd.errName')}</div>}
        {category === 'custom' && (
          <input
            className="input"
            style={{ marginTop: 8 }}
            value={customCategory}
            onChange={(e) => setCustomCategory(e.target.value)}
            placeholder={t('appAdd.catCustomPh')}
          />
        )}
      </div>

      <div className="fld app-match">
        <AppMatchConditions
          identity="process"
          active={active}
          onChange={setActive}
          geosite={geositeSel}
          geoip={geoipSel}
          identities={procNames}
          available={available}
          onRemove={(kind, value) => {
            if (kind === 'process') {
              setProc(formatConditionValues('processName', procNames.filter((name) => name !== value)));
            } else if (kind === 'geosite' || kind === 'geoip') {
              toggleTag(kind, value);
            }
          }}
        />
        {submittedMatch && !hasMatch && <div className="err-line" role="alert">{t('rules.errNoCond')}</div>}
        {showProcessScope && (active === 'process' || procNames.length > 0) && (
          <div id={processScopeId} className="card-sub">{t('rules.processScopeNote')}</div>
        )}
        {tagKind && (
          <>
            <label className="input search-box">
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} style={{ width: 14 }} aria-hidden="true">
                <circle cx="11" cy="11" r="7" />
                <path d="M20 20l-3-3" />
              </svg>
              <input
                type="search"
                value={tagQuery}
                onChange={(e) => setTagQuery(e.target.value)}
                placeholder={t('appAdd.tagSearchPh')}
                aria-label={t('appAdd.tagSearchPh')}
              />
            </label>
            <div className="tag-pick">
              {filteredTags.length === 0 ? (
                <div className="aad-hint">{t('appAdd.noMatchTag')}</div>
              ) : (
                filteredTags.map((tag) => (
                  <button
                    key={tag}
                    type="button"
                    className={cn('tagchip', curSel.has(tag) && 'on')}
                    aria-pressed={curSel.has(tag)}
                    onClick={() => toggleTag(tagKind, tag)}
                  >
                    {tag}
                  </button>
                ))
              )}
            </div>
          </>
        )}
        {active === 'process' && (
          <>
            <label className="fld-l" htmlFor="aad-proc">{t('appAdd.procNames')}</label>
            <textarea
              id="aad-proc"
              className="input mono"
              rows={3}
              value={proc}
              onChange={(e) => setProc(e.target.value)}
              placeholder={t('rules.typeHints.processName')}
              aria-describedby={showProcessScope ? processScopeId : undefined}
            />
            <button
              type="button"
              className="btn ghost sm"
              style={{ marginTop: 8 }}
              aria-describedby={showProcessScope ? processScopeId : undefined}
              onClick={() =>
                open({
                  kind: 'proc-pick',
                  initialSelected: procNames,
                  onPick: (names) => setProc(formatConditionValues('processName', names)),
                })
              }
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden="true">
                <rect x="4" y="4" width="16" height="16" rx="2" />
                <path d="M9 9h6v6" />
              </svg>
              <span>{t('appAdd.procPick')}</span>
            </button>
          </>
        )}
        {missingCount > 0 && (
          <div className="warn-line">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden="true">
              <path d="M12 9v4M12 17h.01" />
              <path d="M10.3 3.9 1.8 18a2 2 0 001.7 3h17a2 2 0 001.7-3L13.7 3.9a2 2 0 00-3.4 0z" />
            </svg>
            <span>{t('appAdd.missingHint', { n: missingCount })}</span>
            <button
              type="button"
              className="btn ghost sm"
              onClick={() => {
                navigate('resources');
                closeAll();
              }}
            >
              {t('appAdd.gotoResources')}
            </button>
          </div>
        )}
      </div>
    </Modal>
  );
}

export default AppAddDialog;
