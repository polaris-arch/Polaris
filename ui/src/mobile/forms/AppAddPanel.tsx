import { configWriteFeedback } from '@/store/config-write-feedback';
import { MobileInfo } from '../MobileInfo';
import { MobileSelect as MobileSelect } from '../MobileSelect';
/**
 * 移动端**添加自定义应用**表单。桌面对位：`dialogs/AppAddDialog.tsx`。
 *
 * # 图标那一维只做 emoji 档，这不是「少做了」
 *
 * 桌面给四种图标来源（首字母 / 在线图库 / URL / emoji），前三种最终都落成一个 `iconUrl`。
 * 而**移动端的应用行只渲染第三态**（`AppsSegment.tsx` 的 `AppRowModel.emoji`：不走图标代理的
 * 网络腿，理由与登记逐字写在那份文件的 `AppIcon` 一条上）⇒ 在这里做图库与 URL，等于让用户配一个
 * 本端**永远不会被渲染**的字段。故本表只给 emoji 一档，且落盘时 `iconUrl` 干脆不写。
 * ⚠️ 这条与「桌面已经填过 `iconUrl` 的自定义应用」不冲突：编辑不在本表的射程里（桌面那张表
 * 同样只有新增、没有编辑态），本表只管新建，新建出来的那一条在两端都能显示 —— 桌面会走
 * emoji 兜底，那正是它三态里的最后一档。
 *
 * 规则资源和 Android 已装应用 ID 都能独立匹配。iOS 只提供域名/IP 资源，表单至少要有一种匹配。
 *
 * # 包名那一格（2026-09-13 批 16 接通）
 *
 * 本表此前顶上常驻一句「按应用身份匹配还没接上」，那是**真话**：`CustomAppPreset` 没有包名字段，
 * `get_app_preset` 把它硬写成 `Vec::new()`，于是「自定义应用设成直连」在 Android 上静默不生效
 * （`addDisallowedApplication` 认 applicationId，而 `processNames` 是桌面那条腿的值，一条都命不中）。
 *
 * 本批把那一格补上，三段一起：配置 schema（Rust `CustomAppPreset.packageNames`）、
 * 数据源（`api.system.listInstalledApps()` ⇄ `system_list_installed_apps` ⇄ Kotlin
 * `PolarisVpnPlugin.listInstalledApps`）、以及这张表上的选择面。
 *
 * 🔴 **射程**（2026-09-25 A5 改写）：包名在 Android 上有两个消费点 —— 「直连」进 `tun.exclude_package`
 * （系统边界整个排除出隧道，各版本有效）；「指定节点 / 阻断」进 route 的 `package_name` 规则
 * （`builder::route::app_owner_leg`，靠 `findConnectionOwner` 回填包名，**只在 Android 10+ 命中**）。
 * 这条边界由规则屏那句常驻说明（`mobileRules.appRoutingMatchNote`）如实讲着，本表的文案与它同向。
 *
 * ⚠️ 清单**拉不到时不画成空**：空表与「这台设备上真的一个应用都没有」在界面上不可分，而后者
 * 几乎不可能。后端对此一律 `success:false` + 原因（不返空表），这里据此说「读不到」并留下
 * 规则资源仍然可用。
 *
 * # 复用
 *
 * 可用标签集走 `@/domain/rule-resource-refs#availableResourceTagSet`（与规则条件的候选池同一份），
 * 写腿走 store 的 `mutateConfigEntities` + `editRoute('customAppPresets', …)` 暂存闸门 ——
 * 两者与桌面同源。
 */

import { useEffect, useId, useMemo, useState, type ReactElement } from 'react';
import { useTranslation } from 'react-i18next';
import { loadInstalledApps } from '@/components/dialogs/use-rule-pools';
import { api } from '@/ipc';
import { toast } from '@/lib/error-handler';
import { useScrollBatch } from '@/lib/use-scroll-batch';
import type { CustomAppPreset, InstalledApp } from '@/contracts/types';
import { hasAppPresetMatch } from '@/domain/app-rules-preset';
import { availableResourceTagSet } from '@/domain/rule-resource-refs';
import { editRoute } from '@/lib/staged-config';
import { AppMatchConditions, type AppMatchKind } from '@/shared/AppMatchConditions';
import { useAppStore } from '@/store/app-store';
import { useStagedConfigStore } from '@/store/staged-config-store';
import { useStagingActive } from '@/store/use-staging-active';
import { Choice } from '../screens/rules/Primitives';
import { FormSheet } from './FormSheet';
import { useMobileFormStore } from './form-store';

/**
 * emoji 候选。与桌面 `AppAddDialog.tsx` 的 `EMOJI_PALETTE` 同值。
 *
 * 它是**候选调色板不是判据**：用户可以挑任何一个，落盘的就是那个字符串；两端各有一份即便漂了，
 * 后果也只是「候选不一样」，不改变任何已保存数据的含义。故不为它开一个共享模块。
 */
const EMOJI_PALETTE = ['🌐', '📺', '🎬', '🎮', '💬', '🤖', '🛒', '🎵'] as const;
const DEFAULT_EMOJI = '🌐';

/** 分类档位。与桌面同 6 档（5 个内置 + 自建）。`ai` 的标签在桌面就是字面量 'AI'。 */
const CATEGORY_IDS = ['video', 'social', 'ai', 'tools', 'game', 'custom'] as const;

type TagKind = 'geosite' | 'geoip';

export function AppAddPanel({ instanceId }: { instanceId: string }): ReactElement {
  const { t } = useTranslation();
  const tr = (key: string, vars?: Record<string, unknown>): string => t(key, vars ?? {}) as string;
  const mobileOs = typeof document === 'undefined' ? undefined : document.documentElement.dataset.mobileOs;
  const isIOS = mobileOs === 'ios';
  const isAndroid = mobileOs === 'android';
  const open = useMobileFormStore((s) => s.open);
  const closeInstance = useMobileFormStore((s) => s.closeInstance);
  const hasInstance = useMobileFormStore((s) => s.hasInstance);
  const stagingEnabled = useStagingActive();
  const submitEdit = useStagedConfigStore((s) => s.submit);

  const [name, setName] = useState('');
  const [emoji, setEmoji] = useState<string>(DEFAULT_EMOJI);
  const [category, setCategory] = useState<string>('video');
  const [customCategory, setCustomCategory] = useState('');
  const [active, setActive] = useState<AppMatchKind>(isAndroid ? 'app' : 'geosite');
  const [tagQuery, setTagQuery] = useState('');
  const [geositeSel, setGeositeSel] = useState<ReadonlySet<string>>(() => new Set<string>());
  const [geoipSel, setGeoipSel] = useState<ReadonlySet<string>>(() => new Set<string>());
  const [pool, setPool] = useState<{ geosite: string[]; geoip: string[] }>({ geosite: [], geoip: [] });
  const [available, setAvailable] = useState<ReadonlySet<string>>(() => new Set<string>());
  /* 已装应用清单三态：`null` = 还没回来（画「加载中」）、`[]`+`appsFailed` = 读不到、
     `[]`+!`appsFailed` = 这台设备真的枚举不出应用。三者必须分得开，见文件头注那条 ⚠️。 */
  const [apps, setApps] = useState<readonly InstalledApp[] | null>(null);
  const [appsFailed, setAppsFailed] = useState(false);
  const [appQuery, setAppQuery] = useState('');
  const [pkgSel, setPkgSel] = useState<ReadonlySet<string>>(() => new Set<string>());
  const [errName, setErrName] = useState(false);
  const [submittedMatch, setSubmittedMatch] = useState(false);
  const nameErrorId = useId();
  const matchErrorId = useId();
  const [submitting, setSubmitting] = useState(false);
  const [notice, setNotice] = useState<{ tone: 'ok' | 'info' | 'err'; text: string } | undefined>();
  const packageNames = isAndroid ? [...pkgSel] : [];
  const hasMatch = hasAppPresetMatch(geositeSel, geoipSel, packageNames);
  const errMatch = submittedMatch && !hasMatch;

  /**
   * 标签池。与桌面 `AppAddDialog.tsx:170-201` 同义：内置目录里该 category 的条目名，
   * **并上**已下载资源里以 `<kind>-` 起头的那些去掉前缀后的裸名。
   *
   * 🔴 两侧都产出**裸名**（`youtube` 而不是 `geosite-youtube`）：预设存的 `geositeTags` 就是裸名，
   * 带前缀存进去会在生成配置时拼成 `geosite-geosite-youtube`，那条规则集永远找不到。
   * 「哪些 tag 本地可用」这条判据本身走共享的 `availableResourceTagSet`，不在这里重写。
   */
  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const [catalog, resources] = await Promise.all([
          api.ruleResources.getCatalog(),
          api.ruleResources.list(),
        ]);
        if (!alive) return;
        const avail = availableResourceTagSet(Array.isArray(resources) ? resources : []);
        const poolOf = (kind: TagKind): string[] => {
          const names = (catalog?.items ?? [])
            .filter((item) => item.category === kind)
            .map((item) => item.name);
          for (const tag of avail) {
            if (tag.startsWith(`${kind}-`)) names.push(tag.slice(kind.length + 1));
          }
          return [...new Set(names)].sort((a, b) => a.localeCompare(b));
        };
        setPool({ geosite: poolOf('geosite'), geoip: poolOf('geoip') });
        setAvailable(avail);
      } catch (err) {
        console.error('[mobile-app-add] load catalog/resources failed:', err);
        // 区分规则资源目录读取失败和筛选无结果。
        if (alive) setNotice({ tone: 'err', text: tr('resCatalog.loadFailed') });
      }
    })();
    return () => {
      alive = false;
    };
  }, []);

  useEffect(() => {
    if (!isAndroid) return;
    let alive = true;
    void (async () => {
      try {
        const installed = await loadInstalledApps();
        if (alive) setApps(installed);
      } catch (err) {
        console.error('[mobile-app-add] list installed apps failed:', err);
        // 清单读取失败时显示行内提示，仍可用资源标签添加应用。
        if (alive) {
          setApps([]);
          setAppsFailed(true);
        }
      }
    })();
    return () => {
      alive = false;
    };
  }, [isAndroid]);

  const filteredApps = useMemo(() => {
    const list = apps ?? [];
    const needle = appQuery.trim().toLowerCase();
    if (needle === '') return list;
    /* 名字与包名两列都搜：用户可能记得「Chrome」，也可能记得 `com.android.chrome`。 */
    return list.filter(
      (a) =>
        a.label.toLowerCase().includes(needle) || a.packageName.toLowerCase().includes(needle),
    );
  }, [apps, appQuery]);

  const tagKind: TagKind = active === 'geoip' ? 'geoip' : 'geosite';
  const curPool = pool[tagKind];
  const curSel = tagKind === 'geoip' ? geoipSel : geositeSel;
  const filteredTags = useMemo(() => {
    const needle = tagQuery.trim().toLowerCase();
    if (needle === '') return curPool;
    return curPool.filter((tag) => tag.toLowerCase().includes(needle));
  }, [curPool, tagQuery]);
  const tagBatch = useScrollBatch(filteredTags.length, `${tagKind}\u0000${tagQuery}`);
  const appBatch = useScrollBatch(filteredApps.length, appQuery);

  const dirty =
    name.trim() !== ''
    || category !== 'video'
    || customCategory.trim() !== ''
    || geositeSel.size > 0
    || geoipSel.size > 0
    || packageNames.length > 0
    || emoji !== DEFAULT_EMOJI;

  const togglePkg = (pkg: string): void => {
    setPkgSel((prev) => {
      const next = new Set(prev);
      if (next.has(pkg)) next.delete(pkg);
      else next.add(pkg);
      return next;
    });
  };

  const toggleTag = (kind: TagKind, tag: string): void => {
    const setSelection = kind === 'geoip' ? setGeoipSel : setGeositeSel;
    setSelection((prev) => {
      const next = new Set(prev);
      if (next.has(tag)) next.delete(tag);
      else next.add(tag);
      return next;
    });
  };

  const requestClose = (): void => {
    if (submitting) return;
    if (!dirty) {
      closeInstance(instanceId);
      return;
    }
    const confirmId = open({
      kind: 'confirm',
      payload: {
        title: (tr) => tr('appAdd.discardTitle'),
        message: (tr) => tr('appAdd.discardMsg'),
        confirmLabel: (tr) => tr('node.discard'),
        danger: true,
        onConfirm: () => {
          closeInstance(confirmId);
          closeInstance(instanceId);
        },
      },
    });
  };

  const submit = (): void => {
    if (submitting) return;
    const nameEmpty = name.trim() === '';
    setErrName(nameEmpty);
    setSubmittedMatch(true);
    if (nameEmpty || !hasMatch) return;

    const preset: CustomAppPreset = {
      id: `custom-${Date.now().toString(36)}${Math.random().toString(36).slice(2, 7)}`,
      name: name.trim(),
      emoji: emoji || DEFAULT_EMOJI,
      geositeTags: [...geositeSel],
      category: category === 'custom' ? (customCategory.trim() || 'custom') : category,
      ...(geoipSel.size > 0 ? { geoipTags: [...geoipSel] } : {}),
      /* 没挑就不写这个键 —— 与 Rust 侧 `skip_serializing_if = "Vec::is_empty"` 同一口径：
         空表与缺省等价，写一个空数组只会让盘上多一个没有含义的键。 */
      ...(packageNames.length > 0 ? { packageNames } : {}),
    };

    setSubmitting(true);
    setNotice(undefined);
    void (async () => {
      try {
        /* 暂存闸门：`customAppPresets` 是 UserConfig 字段（Class B），条目按预设 id 寻址。 */
        if (editRoute('customAppPresets', stagingEnabled) === 'staged') {
          const result = await submitEdit({
            id: `appPreset:${preset.id}`,
            kind: 'appPreset',
            label: `${tr('appAdd.title')} ${preset.name}`,
            entityPath: ['customAppPresets', preset.id],
            nextValue: preset,
          });
          if (result === 'ignored') return;
          closeInstance(instanceId);
          return;
        }
        const canAnnounce = configWriteFeedback();
        await useAppStore
          .getState()
          .mutateConfigEntities([
            { collection: 'customAppPresets', entityId: preset.id, value: preset },
          ]);
        closeInstance(instanceId);
        if (canAnnounce()) toast.success(tr('common.savedNamedValue', { action: tr('appAdd.title'), name: preset.name }));
      } catch (err) {
        console.error('[mobile-app-add] save failed:', err);
        if (hasInstance(instanceId)) setNotice({ tone: 'err', text: tr('common.saveFailed') });
      } finally {
        if (hasInstance(instanceId)) setSubmitting(false);
      }
    })();
  };

  return (
    <FormSheet
      title={tr('appAdd.title')}
      onRequestClose={requestClose}
      closeLocked={submitting}
      closeLabel={tr('common.close')}
      cancelLabel={tr('common.cancel')}
      submitLabel={tr('appPolicy.addCustom')}
      submitDisabled={submitting}
      onSubmit={submit}
      notice={notice}
    >
      <div className="m-form-hint">
        <MobileInfo
          title={tr(isIOS ? 'mobileRules.matchDetailsLabel' : 'mobileRules.matchSummary')}
          triggerLabel={tr('mobileRules.matchDetailsLabel')}
          summary={tr(isIOS ? 'mobileRules.matchTrafficOnlyShort' : 'mobileHelp.customAppMatch')}
          details={tr(isIOS ? 'mobileRules.customAppMatchIos' : 'mobileRules.customAppMatch')}
        />
      </div>

      <div className="m-form-row">
        <label className="m-form-label" htmlFor="maa-name">
          {tr('appAdd.name')}
          <span className="m-form-req" aria-hidden>
            *
          </span>
        </label>
        <input
          id="maa-name"
          className="m-form-input"
          aria-required="true"
          aria-invalid={errName || undefined}
          aria-describedby={errName ? nameErrorId : undefined}
          value={name}
          placeholder={tr('appAdd.namePh')}
          onChange={(e) => {
            setName(e.target.value);
            setErrName(false);
          }}
        />
        {errName && <p id={nameErrorId} className="m-form-err" role="alert">{tr('appAdd.errName')}</p>}
      </div>

      <div className="m-form-row">
        <MobileInfo
          title={tr('appAdd.icon')}
          summary={<span className="m-form-label">{tr('appAdd.icon')}</span>}
          details={tr('appAdd.emojiOnlyNote')}
        />
        <div className="m-form-foot">
          {EMOJI_PALETTE.map((candidate) => (
            <button
              key={candidate}
              type="button"
              className={emoji === candidate ? 'm-form-btn primary' : 'm-form-btn'}
              aria-pressed={emoji === candidate}
              onClick={() => setEmoji(candidate)}
            >
              {candidate}
            </button>
          ))}
        </div>
      </div>

      <div className="m-form-row">
        <label className="m-form-label" htmlFor="maa-cat">
          {tr('appAdd.category')}
        </label>
        <MobileSelect
          id="maa-cat"
          className="m-form-select"
          value={category}
          onChange={(e) => setCategory(e.target.value)}
        >
          {CATEGORY_IDS.map((id) => (
            <option key={id} value={id}>
              {/* `ai` 在桌面就是字面量 'AI'：它是产品名不是词，翻译它只会得到五个 'AI'。 */}
              {id === 'ai' ? 'AI' : id === 'custom' ? tr('appAdd.catCustom') : tr(`appPolicy.cat.${id}`)}
            </option>
          ))}
        </MobileSelect>
        {category === 'custom' && (
          <input
            className="m-form-input"
            value={customCategory}
            placeholder={tr('appAdd.catCustomPh')}
            onChange={(e) => setCustomCategory(e.target.value)}
          />
        )}
      </div>

      <div className="m-form-row app-match">
        <AppMatchConditions
          mobileTabs={(items, label) => (
            <Choice appearance="ink" items={items} active={active} onSelect={setActive} label={label} />
          )}
          identity={isAndroid ? 'app' : undefined}
          active={active}
          onChange={setActive}
          geosite={geositeSel}
          geoip={geoipSel}
          identities={packageNames}
          apps={apps}
          available={available}
          onRemove={(kind, value) => {
            if (kind === 'app') togglePkg(value);
            else if (kind === 'geosite' || kind === 'geoip') toggleTag(kind, value);
          }}
        />
        {isAndroid && active === 'app' ? (
          apps === null ? (
            <p className="m-form-hint">{tr('common.loading')}</p>
          ) : appsFailed ? (
            <p className="m-form-hint">{tr('mobileRules.customAppPackagesFailed')}</p>
          ) : (
            <>
              <input
                className="m-form-input"
                value={appQuery}
                placeholder={tr('common.search')}
                onChange={(e) => setAppQuery(e.target.value)}
              />
              <div
                className="mr-sel-list m-form-options"
                onScroll={appBatch.onScroll}
                role="listbox"
                aria-label={tr('mobileRules.customAppPackages')}
                aria-multiselectable
                aria-invalid={errMatch || undefined}
                aria-describedby={errMatch ? matchErrorId : undefined}
              >
                {filteredApps.length === 0 ? (
                  <p className="m-form-hint">{tr('common.noResults')}</p>
                ) : (
                  filteredApps.slice(0, appBatch.count).map((app) => (
                    <button
                      key={app.packageName}
                      type="button"
                      className="mr-sel-opt"
                      role="option"
                      aria-selected={pkgSel.has(app.packageName)}
                      onClick={() => togglePkg(app.packageName)}
                    >
                      <span className="mr-sel-opt-tx">
                        <span>{app.label}</span>
                        <span className="mr-sheet-item-sub">{app.packageName}</span>
                      </span>
                    </button>
                  ))
                )}
              </div>
            </>
          )
        ) : (
          <>
            <input
              className="m-form-input"
              value={tagQuery}
              placeholder={tr('appAdd.tagSearchPh')}
              onChange={(e) => setTagQuery(e.target.value)}
            />
            <div
              className="mr-sel-list m-form-options"
              onScroll={tagBatch.onScroll}
              role="listbox"
              aria-label={tr(tagKind === 'geoip' ? 'appAdd.matchIp' : 'appAdd.matchDomain')}
              aria-multiselectable
              aria-invalid={errMatch || undefined}
              aria-describedby={errMatch ? matchErrorId : undefined}
            >
              {filteredTags.length === 0 ? (
                <p className="m-form-hint">{tr('appAdd.noMatchTag')}</p>
              ) : (
                filteredTags.slice(0, tagBatch.count).map((tag) => (
                  <button
                    key={tag}
                    type="button"
                    className="mr-sel-opt"
                    role="option"
                    aria-selected={curSel.has(tag)}
                    onClick={() => toggleTag(tagKind, tag)}
                  >
                    <span className="mr-sel-opt-tx">
                      <span>{tag}</span>
                      {!available.has(`${tagKind}-${tag}`) && (
                        <span className="mr-sheet-item-sub">{tr('rules.candidateNotLocal')}</span>
                      )}
                    </span>
                  </button>
                ))
              )}
            </div>
          </>
        )}
        {errMatch && <p id={matchErrorId} className="m-form-err" role="alert">{tr('rules.errNoCond')}</p>}
      </div>
    </FormSheet>
  );
}
