/**
 * ListEditor —— 字符串列表编辑器（原型 .cidr-list.list-ed + .le-foot，如 L2129-2135/2211-2216）。
 *
 * 原型中 bypass / cidr / inbound-cidr / fakeip-filter / dns-custom 五处共用同款 UI：
 * 每行一个 .input.mono + .cidr-del 删除按钮，底部「添加 / 批量导入」两个 .btn.ghost.sm。
 * `.cidr-list` 与 `.le-foot` 在原型里是同级兄弟（不互相嵌套）——用 Fragment 而非包一层 div。
 *
 * 这里抽出复用；placeholder 由调用方提供（CIDR / 域名 / DoH URL 等）。
 *
 * 「批量导入」此前是 `onChange([...value,'','',''])` —— 只追加 3 个空行，没有任何粘贴/解析，
 * 是个名不副实的控件（用户按名字理解成"粘贴一批进来"，得到的是三个空框）。现改为真导入：
 * 展开一个 textarea，粘贴的多行/逗号分隔文本按 `/[,\n]/` 拆分、trim、去空、**大小写不敏感去重**
 * （与既有条目及批内互相去重，同 AppAddDialog.handleProcPick 的既定口径），再一次性追加。
 */

import { useEffect, useRef, useState, type PointerEventHandler, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { revealElement } from '@/components/reveal';
import { TextInput, Button } from './Primitives';

export interface ListEditorProps {
  /** 只读入参：本组件从不就地改它（内部草稿是独立 state），且调用方多为
   *  `domain/effective-config` 注入读出的冻结清单。放宽成 `readonly` 是向后兼容的：
   *  可变数组照样可传。 */
  value: readonly string[];
  /** Optional identities travel with rows through edits/deletions/imports.
   * A synchronous canonical receipt accepts an identified transaction; void/async callers
   * retain the existing draft semantics. No promise is awaited or applied. */
  entryIds?: readonly (string | undefined)[];
  /** Invalidates transient selection provenance after an external selection change. */
  entryContextKey?: string;
  /** Leave placeholder rows in the editor until a real entry is committed. */
  keepBlankRowsLocal?: boolean;
  onChange: (next: string[], entryIds: readonly (string | undefined)[], sources: readonly ListEntrySource[], context?: unknown, intent?: ListEditIntent) => unknown;
  placeholder?: string;
  ariaLabel?: string;
  /** 添加按钮文案 */
  addLabel?: string;
  /** 批量导入按钮文案 */
  importLabel?: string;
  /** 上限（如 dns-custom 最多 1 个）；超过禁用添加按钮 */
  max?: number;
  entryIdentity?: (value: string) => string;
  /** 是否使用等宽字体（默认 true，对齐 .input.mono） */
  mono?: boolean;
  /** 额外挂在 .cidr-list 根上的 class（如 race-custom） */
  className?: string;
  id?: string;
  /** 行尾附加控件（DNS 自定义上游的启用开关）；位于删除按钮之前。 */
  renderRowEnd?: (entry: string, index: number, entryId?: string) => ReactNode;
}

/*
 * 三条纯逻辑（`parseBulkEntries` / `sameEntries` / `nextDraft`）2026-09-06 搬进
 * `@/domain/list-entries` —— 移动端 TUN 页要用同一套去重与草稿规则，而本文件 import 桌面原语，
 * 移动端 import 不得。搬家的完整理由写在那边的头注上。这里 re-export，既有调用点与两份单测不动。
 */
import { nextDraft, parseBulkEntries, sameEntries, listEntryRow, listEntryRows, listEntrySources, sameListEntryRows, nextListEntryDraft, nonBlankListEntryRows, listEditReadbackSeed, submitListEdit, importListEntryRows, listEntryAcceptance, type ListEditIntent, type ListEditState, type ListEntryAcceptance, type ListEntrySource, type ListEntryRow } from '@/domain/list-entries';

export { nextDraft, parseBulkEntries, sameEntries };

export function ListEditor({
  value,
  entryIds,
  entryContextKey,
  keepBlankRowsLocal = false,
  onChange,
  placeholder,
  ariaLabel = 'Entry',
  addLabel = 'Add',
  importLabel = 'Bulk import',
  max,
  entryIdentity,
  mono = true,
  className,
  id,
  renderRowEnd,
}: ListEditorProps) {
  const { t } = useTranslation();
  const [importOpen, setImportOpen] = useState(false);
  // 内联导入面板不是 <details>，拿不到 toggle 事件，故用挂载后的 effect 触发同一条「展开即露出」
  // （判据与理由见 @/components/reveal）。它长在设置页主滚动区里，靠底部展开时整块落在视口外。
  const importPanelRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (importOpen && importPanelRef.current) revealElement(importPanelRef.current);
  }, [importOpen]);
  const [importDraft, setImportDraft] = useState('');

  /* ── 本地草稿 + onBlur 提交（**照 `SettingsDns.tsx:235-265` 那套既有做法，不另发明**）──
   *
   * 此前每个字符都直接调父级 `onChange` ⇒ 经 `useConfig().update` 漏斗 → `editRoute` → 共享配置提交，
   * 于是**每敲一个字符**跑一遍 sanitize+validate、一次落盘（原子写 tmp+rename）、一次
   * `broadcast_config_changed` → 一次 `spawn(switch_mode)`。DNS 那三个文本框当初正是这个毛病、
   * 已改成 draft+onBlur（见那里的头注），只有本组件没跟上 —— 它是 7 个挂点的共同源头
   * （bypassLANList ×2 / tunConfig ×3 / dnsConfig / fakeIpFilterList，全在 29 个核心键内）。
   *
   * 分工：**打字只动草稿**；blur / Enter 提交。删除 / 批量导入是**离散动作**，
   * 但一律基于**草稿**而非 `value` —— 基于后者会把另一行里还没提交的编辑一起丢掉。 */
  const incoming = listEntryRows(value, entryIds);
  const [draft, setDraft] = useState<readonly ListEntryRow[]>(incoming);
  const seededRef = useRef<readonly ListEntryRow[]>(incoming);
  const acceptedRef = useRef<ListEntryAcceptance | undefined>(undefined);
  const continuationRef = useRef<unknown>(undefined);
  const rowsRef = useRef<HTMLDivElement>(null);
  const committingAction = useRef(false);
  const listEdit = useRef<ListEditState>({});
  const contextKeyRef = useRef(entryContextKey);
  useEffect(() => {
    const seed = seededRef.current;
    const accepted = acceptedRef.current;
    const matching = accepted && sameListEntryRows(accepted.canonical, incoming);
    // An intermediate saved snapshot is a new baseline, but must not reopen an in-flight deletion.
    const readbackSeed = listEditReadbackSeed(listEdit.current, keepBlankRowsLocal ? nonBlankListEntryRows(incoming) : incoming);
    if (readbackSeed !== null) {
      setDraft((cur) => nextListEntryDraft(cur, readbackSeed ?? seed, incoming, accepted, keepBlankRowsLocal));
    }
    if (accepted && matching) {
      continuationRef.current = accepted.contextKey === entryContextKey ? accepted.context : undefined;
      if (acceptedRef.current === accepted) acceptedRef.current = undefined;
    } else if (contextKeyRef.current !== entryContextKey || !sameListEntryRows(seed, incoming)) {
      continuationRef.current = undefined;
      // Keep pending identity/selection bindings through older props. A pool
      // different from the pending result invalidates its selection origins.
      if (accepted && contextKeyRef.current !== entryContextKey && accepted.contextKey !== entryContextKey) {
        acceptedRef.current = { ...accepted, context: undefined };
      }
    }
    contextKeyRef.current = entryContextKey;
    seededRef.current = incoming;
  }, [value, entryIds, entryContextKey, keepBlankRowsLocal]);

  const atCap = max !== undefined && draft.length >= max;

  function accept(result: unknown, submitted: readonly ListEntryRow[]) {
    if (entryIds === undefined) return; // Legacy void/async callbacks are unchanged.
    const accepted = listEntryAcceptance(result, submitted);
    if (!accepted) return; // A rejected newer commit cannot retire an older valid receipt.
    if (sameListEntryRows(accepted.canonical, incoming)) {
      setDraft((cur) => nextListEntryDraft(cur, incoming, incoming, accepted));
      continuationRef.current = accepted.contextKey === entryContextKey ? accepted.context : undefined;
      acceptedRef.current = undefined;
    } else {
      acceptedRef.current = accepted;
    }
  }

  function commit(next: readonly ListEntryRow[]) {
    setDraft(next);
    const submitted = keepBlankRowsLocal ? nonBlankListEntryRows(next) : next;
    const baseline = keepBlankRowsLocal ? nonBlankListEntryRows(incoming) : incoming;
    if (keepBlankRowsLocal) {
      submitListEdit(listEdit.current, submitted, baseline,
        (intent) => onChange(submitted.map((row) => row.value), [], [], undefined, intent));
    } else if (!sameListEntryRows(submitted, baseline)) {
      const result = onChange(submitted.map((row) => row.value), submitted.map((row) => row.id), listEntrySources(submitted), continuationRef.current);
      accept(result, submitted);
    }
  }

  function focusedRowInput() {
    const active = document.activeElement;
    return active instanceof HTMLInputElement && rowsRef.current?.contains(active) ? active : null;
  }

  // A pointer choosing another list action should only submit its final value.
  // Tab and ordinary blur still commit an edited row.
  const keepRowFocus: PointerEventHandler<HTMLButtonElement> = (event) => {
    if (keepBlankRowsLocal && event.button === 0 && focusedRowInput()) event.preventDefault();
  };

  function commitAction(next: readonly ListEntryRow[]) {
    if (keepBlankRowsLocal) {
      committingAction.current = true;
      focusedRowInput()?.blur();
      committingAction.current = false;
    }
    commit(next);
  }

  /** 打字：**只动草稿**，绝不碰父级（这一行就是本次修复的全部要点）。 */
  function editRow(idx: number, next: string) {
    setDraft((cur) => cur.map((row, i) => (i === idx ? { ...row, value: next } : row)));
  }
  function remove(idx: number) {
    commitAction(draft.filter((_, i) => i !== idx));
  }
  function add() {
    if (atCap) return;
    const next = [...draft, listEntryRow('')];
    if (keepBlankRowsLocal) setDraft(next);
    else commit(next);
  }

  function applyImport() {
    commitAction(importListEntryRows(importDraft, draft, max, entryIdentity));
    setImportDraft('');
    setImportOpen(false);
  }

  return (
    <>
      <div id={id} ref={rowsRef} className={className ? `cidr-list list-ed ${className}` : 'cidr-list list-ed'}>
        {draft.map((entry, idx) => (
          <div key={entryIds !== undefined || keepBlankRowsLocal ? entry.key : idx} className="cidr-row">
            {/* onChange 只动草稿；onBlur 提交，Enter 触发 blur 即提交（同 SettingsDns 的三个文本框）。 */}
            <TextInput
              value={entry.value}
              onChange={(e) => editRow(idx, e.target.value)}
              onBlur={() => { if (!committingAction.current) commit(draft); }}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) e.currentTarget.blur();
              }}
              aria-label={ariaLabel}
              placeholder={placeholder}
              className={mono ? 'mono' : undefined}
            />
            {renderRowEnd?.(entry.value, idx, entry.id)}
            <button type="button" onPointerDown={keepRowFocus} onClick={() => remove(idx)} aria-label={t('common.delete')} className="cidr-del">
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                <path d="M5 5l14 14M19 5L5 19" />
              </svg>
            </button>
          </div>
        ))}
      </div>
      <div className="le-foot">
        <Button variant="ghost" size="sm" onClick={add} disabled={atCap}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
            <path d="M12 5v14M5 12h14" />
          </svg>
          <span>{addLabel}</span>
        </Button>
        <Button
          variant="ghost"
          size="sm"
          onClick={() => setImportOpen((v) => !v)}
          disabled={atCap}
          aria-expanded={importOpen}
        >
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
            <path d="M4 6h13M4 12h8M4 18h8M17 14v7M14 17l3 3 3-3" />
          </svg>
          <span>{importLabel}</span>
        </Button>
      </div>
      {/* 面板类名用原型既有的 .le-imp / .le-imp-acts / .le-imp-hint（prototype.css §S-#2 就是为
          「inline import panel」写的，此前无人渲染 = 死样式），不新造类。textarea 复用 .input.mono
          （同 RuleDialog 的条件值输入）。 */}
      {importOpen && (
        <div className="le-imp" ref={importPanelRef}>
          <textarea
            className={mono ? 'input mono' : 'input'}
            rows={4}
            value={importDraft}
            onChange={(e) => setImportDraft(e.target.value)}
            placeholder={placeholder}
            aria-label={importLabel}
          />
          <div className="le-imp-acts">
            <Button variant="flow" size="sm" onPointerDown={keepRowFocus} onClick={applyImport} disabled={!importDraft.trim()}>
              <span>{t('common.confirm')}</span>
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                setImportDraft('');
                setImportOpen(false);
              }}
            >
              <span>{t('common.cancel')}</span>
            </Button>
            <span className="le-imp-hint">
              {t('settings.listImportHint')}
            </span>
          </div>
        </div>
      )}
    </>
  );
}
