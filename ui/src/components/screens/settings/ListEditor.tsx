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

import { useEffect, useId, useRef, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { revealElement } from '@/components/reveal';
import { TextInput, Button } from './Primitives';

import { useListEditor, type ListEditorOptions } from '@/components/use-list-editor';
import { nextDraft, parseBulkEntries, sameEntries } from '@/domain/list-entries';

export interface ListEditorProps extends ListEditorOptions {
  placeholder?: string;
  ariaLabel?: string;
  /** 添加按钮文案 */
  addLabel?: string;
  /** 批量导入按钮文案 */
  importLabel?: string;
  /** 是否使用等宽字体（默认 true，对齐 .input.mono） */
  mono?: boolean;
  /** 额外挂在 .cidr-list 根上的 class（如 race-custom） */
  className?: string;
  id?: string;
  /** 行尾附加控件（DNS 自定义上游的启用开关）；位于删除按钮之前。 */
  renderRowEnd?: (entry: string, index: number, entryId?: string) => ReactNode;
}

export { nextDraft, parseBulkEntries, sameEntries };

export function ListEditor({
  placeholder,
  ariaLabel = 'Entry',
  addLabel = 'Add',
  importLabel = 'Bulk import',
  mono = true,
  className,
  id,
  renderRowEnd,
  invalidEntryMessage,
  literalEntries,
  ...options
}: ListEditorProps) {
  const { t } = useTranslation();
  const errorId = useId();
  const editor = useListEditor({ ...options, literalEntries });
  const importPanelRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (editor.importOpen && importPanelRef.current) revealElement(importPanelRef.current);
  }, [editor.importOpen]);
  const invalidMessage = invalidEntryMessage ?? t('settings.listEntryInvalid');

  return (
    <>
      <div id={id} ref={editor.editorRef} className={className ? `cidr-list list-ed ${className}` : 'cidr-list list-ed'}>
        {editor.draft.map((entry, idx) => (
          <div key={entry.key} data-list-row={entry.key}>
            <div className="cidr-row">
              {/* onChange 只动草稿；onBlur 提交，Enter 触发 blur 即提交（同 SettingsDns 的三个文本框）。 */}
              <TextInput
                value={entry.value}
                onChange={(e) => editor.editRow(entry.key, e.target.value)}
                onBlur={() => editor.commitRow(entry)}
                onKeyDown={(e) => {
                  if (e.nativeEvent.isComposing || e.keyCode === 229) return;
                  if (e.key === 'Enter') { e.preventDefault(); e.currentTarget.blur(); }
                  if (e.key === 'Escape' && editor.cancelEdit(entry.key, true)) {
                    // This key canceled the pending field, not the enclosing native dialog.
                    e.preventDefault();
                    e.stopPropagation();
                  }
                }}
                aria-label={ariaLabel}
                aria-invalid={editor.errors.has(entry.key) || undefined}
                aria-describedby={editor.errors.has(entry.key) ? errorId + entry.key : undefined}
                placeholder={placeholder}
                autoCapitalize={literalEntries ? 'none' : undefined}
                spellCheck={literalEntries ? false : undefined}
                className={mono ? 'mono' : undefined}
              />
              {renderRowEnd?.(entry.value, idx, entry.id)}
              <button type="button" onPointerDown={editor.keepRowFocus} onClick={() => editor.remove(entry.key)} aria-label={t('common.delete')} className="cidr-del">
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
                  <path d="M5 5l14 14M19 5L5 19" />
                </svg>
              </button>
            </div>
            {editor.errors.has(entry.key) && (
              <div className="err-line">
                <span id={errorId + entry.key} role="alert">
                  {editor.errors.get(entry.key) === 'duplicate' ? t('settings.listEntryDuplicate')
                    : editor.entryText(entry.value) ? invalidMessage : t('settings.listEntryRequired')}
                </span>
                <Button variant="ghost" size="sm" onPointerDown={editor.keepRowFocus} onClick={() => editor.cancelEdit(entry.key)}>{t('common.cancel')}</Button>
              </div>
            )}
          </div>
        ))}
      </div>
      <div ref={editor.controlsRef} className="le-foot">
        <Button variant="ghost" size="sm" onPointerDown={editor.keepRowFocus} onClick={editor.add} disabled={editor.addDisabled}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
            <path d="M12 5v14M5 12h14" />
          </svg>
          <span>{addLabel}</span>
        </Button>
        {!literalEntries && (
          <Button
            variant="ghost"
            size="sm"
            onClick={editor.toggleImport}
            disabled={editor.importDisabled}
            aria-expanded={editor.importOpen}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
              <path d="M4 6h13M4 12h8M4 18h8M17 14v7M14 17l3 3 3-3" />
            </svg>
            <span>{importLabel}</span>
          </Button>
        )}
      </div>
      {/* 面板类名用原型既有的 .le-imp / .le-imp-acts / .le-imp-hint（prototype.css §S-#2 就是为
          「inline import panel」写的，此前无人渲染 = 死样式），不新造类。textarea 复用 .input.mono
          （同 RuleDialog 的条件值输入）。 */}
      {editor.importOpen && (
        <div className="le-imp" ref={importPanelRef}>
          <textarea
            ref={editor.importRef}
            className={mono ? 'input mono' : 'input'}
            rows={4}
            value={editor.importDraft}
            onChange={(e) => editor.changeImport(e.target.value)}
            aria-invalid={(editor.importError === 'entry' || editor.importError === 'duplicate') || undefined}
            aria-describedby={editor.importError ? errorId + 'import' : undefined}
            placeholder={placeholder}
            aria-label={importLabel}
          />
          {editor.importError && <div id={errorId + 'import'} className="err-line" role="alert">
            {editor.importError === 'entry' ? invalidMessage
              : t(editor.importError === 'pending' ? 'settings.listImportPending' : 'settings.listImportDuplicate')}
          </div>}
          <div className="le-imp-acts">
            <Button variant="flow" size="sm" onClick={editor.applyImport} disabled={!editor.importDraft.trim()}>
              <span>{t('common.confirm')}</span>
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onClick={editor.cancelImport}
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
