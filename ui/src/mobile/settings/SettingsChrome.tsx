import { FloatingActions } from '@/shared/FloatingActions';
import { ChevronLeftIcon } from '@/components/Icons';
import { MobileInfo } from '../MobileInfo';
import { MobileActionReasonButton } from '../MobileActionReasonButton';
import { MobileSelect as AppSelect } from '../MobileSelect';
import { ChevronDownIcon } from '../screens/rules/Primitives';
/**
 * 移动端设置屏的呈现原语（F4）。
 *
 * # 样式分工
 *
 * 设置行的布局与阅读间距在这里用内联常量维护；`settings.css` 负责根页分栏，
 * 文字动作和图标动作的几何/焦点态由移动专属 `redesign.css` 统一。
 * 内联属性不进入 CSS 特性测试的取材面，因此本文件只使用 Chromium ≤105 已支持的基础布局属性。
 *
 * # `data-tip` 债在这里还（IA §4.12）
 *
 * 桌面把大量「为什么不能」的解释挂在 `InfoIcon` 的悬浮提示上。触屏没有 hover ⇒ 移动端保留关键约束与当前影响的常驻摘要；明确 opt-in 的静态机制说明可通过 i 打开全文。
 * 错误和动态状态保留原呈现；置灰原因由该控件点按后显示。
 */

import { useEffect, useId, useRef, useState, type CSSProperties, type PointerEventHandler, type ReactElement, type ReactNode, type Ref } from 'react';
import { useTranslation } from 'react-i18next';
import { revealElement, useRevealAfterCommit } from '@/components/reveal';
import { useListEditor, type ListEditorOptions } from '@/components/use-list-editor';
import { useWriteError } from './write-feedback';

/* ── 尺度：几何 px（不随 Dynamic Type 缩放），排版 rem（随缩放）── 与 mobile.css 头注同一口径 ── */

const CARD: CSSProperties = {
  background: 'hsl(var(--surface))',
  border: '1px solid hsl(var(--line))',
  /* 移动端卡角 = `radius.cardMobile`，而它在 kit 里是 `alias:radius.lg`（=14），**不是** `--r`（11）。
     契约 D-3 只要求「引用、不复制字面量」，故这里直接引 `--r-lg`；把那层 mobile 专有别名
     （`--r-card-mobile: var(--r-lg)`，原型 :16 有）补进 `styles/tokens.resolved.css` 属 token 入口面，
     不在本屏射程内 —— 补了之后本行换成引它即可，渲染值不变。 */
  borderRadius: 'var(--r-lg)',
  padding: 'var(--sp-3)',
  boxSizing: 'border-box',
  display: 'flex',
  flexDirection: 'column',
  gap: '2px',
};

const CARD_HEADER: CSSProperties = {
  overflowWrap: 'anywhere',
  color: 'hsl(var(--fg-dim))',
  fontSize: '0.75rem',
  fontWeight: 600,
  letterSpacing: '0.02em',
  paddingBottom: '6px',
};

/* 行用 48px 命中下限，辅助信息随文字自然换行增高；宽屏不为留白放大空行。 */
export const SETTINGS_ROW_GEOMETRY: CSSProperties = {
  minHeight: 'var(--tap-min)',
  boxSizing: 'border-box',
};

const ROW: CSSProperties = {
  ...SETTINGS_ROW_GEOMETRY,
  display: 'flex',
  alignItems: 'center',
  flexWrap: 'wrap',
  gap: '4px 8px',
  padding: '6px 0',
  borderTop: '1px solid hsl(var(--hair))',
};

const ROW_FIRST: CSSProperties = { ...ROW, borderTop: 'none' };

const ROW_TEXT: CSSProperties = {
  flex: '1 1 0',
  minWidth: 0,
  display: 'flex',
  flexDirection: 'column',
  gap: '2px',
};

const ROW_LABEL: CSSProperties = {
  overflowWrap: 'anywhere',
  fontSize: '0.875rem',
  fontWeight: 500,
  lineHeight: 1.35,
  color: 'hsl(var(--fg))',
};

const ROW_DESC: CSSProperties = {
  fontSize: '0.75rem',
  lineHeight: 1.5,
  color: 'hsl(var(--fg-dim))',
};

const CONTROL_SLOT: CSSProperties = { flex: '0 0 auto', display: 'flex', alignItems: 'center', gap: '8px', maxWidth: '100%' };

// Size fields against their own card, including when it occupies a single fold pane.
const FIELD_LABEL: CSSProperties = { ...ROW_TEXT, flex: '1 1 6.5rem', overflowWrap: 'anywhere' };
const FIELD_CONTROL: CSSProperties = { ...CONTROL_SLOT, minWidth: 0, marginInlineStart: 'auto' };

/** 控件放不进标题行时的整行堆叠（spec「compact」第二条）。 */
const ROW_STACKED: CSSProperties = { ...ROW, flexDirection: 'column', alignItems: 'stretch' };

export interface SettingsRowProps {
  /** 稳定标识：判据按它定位一行，不靠文案（文案会被翻译）。 */
  id: string;
  label: ReactNode;
  /** ID of the visible label when a control references it with aria-labelledby. */
  labelId?: string;
  /** 常驻的状态、约束或简短决策摘要。 */
  desc?: ReactNode;
  /** Static explanation opened by tapping the title's info icon or the icon next to desc. */
  descDetails?: ReactNode;
  descTitle?: string;
  /** 状态/校验行（红色），与 `desc` 并存：`desc` 说的是这项是什么，本行说的是它现在怎么了。 */
  problem?: ReactNode;
  /**
   * 约束/条件说明（**非错误色**）。桌面把这一类挂在控件的 `tip` 上（`Switch` 的 `tip` 槽），
   * 触屏没有 hover ⇒ 与 `desc` 同法落成常驻行（§4.12）。
   *
   * 与 `problem` 分开是因为**两者不是同一件事**：`problem` 说「这一项现在是错的」（DNS 地址非法、
   * 超时值越界），`hint` 说「这一项现在按规则做不了」（竞速额度已满）。配额用满是配置的正常状态，
   * 不是这一屏出了错 —— 用 `--err` 画它会与真正的校验错误长成同一个视觉等级，把人引去排查故障。
   * 桌面同一句（`settings.dns.raceQuotaReached`）走的也是非错误的 `tip`，本槽与它同调。
   */
  hint?: ReactNode;
  /**
   * ⚠️ 写失败提示**不是 prop**：它由本组件按 `id` 从 `WriteErrorsContext` 自取（见 `write-feedback.ts`）。
   * 做成 prop 就等于要求每一页在每一行手动接一次 —— 「忘一处就静默一处」，而那正是裁定 #14
   * 要消掉的那个类别。
   */
  control?: ReactNode;
  /** 控件与标题不同行（长输入框、分段控件）。 */
  stacked?: boolean;
  /** A picker or short field that can share a line with its label. */
  inlineField?: boolean;
  first?: boolean;
}

export function SettingsRow({
  id,
  label,
  labelId,
  desc,
  descDetails,
  descTitle,
  problem,
  hint,
  control,
  stacked,
  inlineField,
  first,
}: SettingsRowProps): ReactElement {
  const base = stacked ? ROW_STACKED : first ? ROW_FIRST : ROW;
  const style = stacked && first ? { ...base, borderTop: 'none' } : base;
  const writeError = useWriteError(id);
  const info = descDetails !== undefined && (
    <MobileInfo title={descTitle ?? (typeof label === 'string' ? label : '')} summary={desc} details={descDetails} />
  );
  return (
    <div style={style} data-setting={id}>
      <div style={inlineField ? FIELD_LABEL : ROW_TEXT}>
        {desc === undefined && info ? (
          <span style={{ ...ROW_LABEL, display: 'flex', alignItems: 'center' }}><span id={labelId}>{label}</span>{info}</span>
        ) : <span id={labelId} style={ROW_LABEL}>{label}</span>}
        {desc !== undefined && (info ? <div style={ROW_DESC}>{info}</div> : <span style={ROW_DESC}>{desc}</span>)}
        {/* 顺序刻意是 `hint` 在前、`problem` 在后：两条并存时，红字是更急的那一条，压在最下面
            紧贴控件。`data-hint` 只是判据的定位锚，不进 `rows()` 的切行标记表（它不是一行）。 */}
        {hint !== undefined && (
          <span data-hint={id} style={ROW_DESC}>
            {hint}
          </span>
        )}
        {problem !== undefined && (
          <span style={{ ...ROW_DESC, color: 'hsl(var(--err))' }}>{problem}</span>
        )}
        {/* 写失败：紧贴这颗控件的行内提示。它与 `problem` 并存而不是二选一 ——
            「这个值不合法」与「这次没存进去」是两件不同的事，盖掉任一条都会让人修错方向。 */}
        {writeError !== undefined && (
          <span role="status" data-write-error={id} style={{ ...ROW_DESC, color: 'hsl(var(--err))' }}>
            {writeError}
          </span>
        )}
      </div>
      {control !== undefined && (
        <div style={inlineField ? FIELD_CONTROL : CONTROL_SLOT}>{control}</div>
      )}
    </div>
  );
}

export function SettingsListRow({
  label,
  count,
  control,
  ...row
}: Pick<SettingsRowProps, 'id' | 'first' | 'descDetails' | 'control'> & {
  label: string;
  count: number;
}): ReactElement {
  const { t } = useTranslation();
  const bodyId = useId();
  const [open, setOpen] = useState(count === 0);
  const revealAfterCommit = useRevealAfterCommit();
  useEffect(() => {
    if (count === 0) setOpen(true);
  }, [count]);

  return (
    <SettingsRow
      {...row}
      stacked
      descTitle={label}
      label={count === 0 ? label : (
        <button
          type="button"
          className="ms-list-toggle"
          aria-expanded={open}
          aria-controls={bodyId}
          onClick={(event) => {
            if (!open) {
              const section = event.currentTarget.closest<HTMLElement>('[data-setting]');
              if (section) revealAfterCommit(() => revealElement(section));
            }
            setOpen(!open);
          }}
        >
          <span>{label}</span>
          <span className="ms-list-count">{t('common.itemCount', { n: count })}</span>
          <Chevron />
        </button>
      )}
      control={<div id={bodyId} className="ms-list-control" hidden={count > 0 && !open}>{control}</div>}
    />
  );
}

export function SettingsGroup({
  header,
  children,
}: {
  header?: ReactNode;
  children: ReactNode;
}): ReactElement {
  return (
    /* `ms-card` 是给 `settings.css` 的列流用的钩子（`break-inside: avoid` + 断点档的纵向节奏）；
       卡片自身的外观仍然全部内联，见文件头注。 */
    <section className="ms-card" style={CARD}>
      {header !== undefined && <div style={CARD_HEADER}>{header}</div>}
      {children}
    </section>
  );
}

/** A read or validation failure shared by more than one field in a card. */
export function SettingsGroupProblem({ id, children }: { id: string; children: ReactNode }): ReactElement {
  return <p id={id} role="status" style={{ ...ROW_DESC, margin: 0, color: 'hsl(var(--err))' }}>{children}</p>;
}

/**
 * 常驻说明段（能力缺席登记的用户可见那一半）。
 *
 * `tone='warn'` 用于「这项没有做/做不到」，`tone='plain'` 用于中性说明。**没有 `error` 档**：
 * 缺席不是错误，用错误色会让用户以为出了故障。
 */
export function SettingsNote({
  id,
  tone = 'plain',
  children,
  summary,
  title,
}: {
  id: string;
  tone?: 'plain' | 'warn';
  children: ReactNode;
  summary?: ReactNode;
  title?: string;
}): ReactElement {
  if (summary !== undefined) return (
    <div data-note={id} style={{ margin: 0, padding: '8px 0 0', fontSize: '0.75rem', lineHeight: 1.55, color: tone === 'warn' ? 'hsl(var(--warn))' : 'hsl(var(--fg-dim))' }}><MobileInfo title={title ?? ''} summary={summary} details={children} tone={tone} /></div>
  );
  return (
    <p
      data-note={id}
      style={{
        margin: 0,
        padding: '8px 0 0',
        fontSize: '0.75rem',
        lineHeight: 1.55,
        color: tone === 'warn' ? 'hsl(var(--warn))' : 'hsl(var(--fg-dim))',
      }}
    >
      {children}
    </p>
  );
}

/* ── 控件 ─────────────────────────────────────────────────────────────────── */

const SWITCH_W = 44;
const SWITCH_H = 26;

/*
 * 命中盒扩到 `--tap-min`（48），**视觉一格不动** —— IA §3.1 #11 的原话是「48 × 48 hit area around an
 * unchanged visual」，`core.json` 又把 touch target 列进「不随 Dynamic Type 缩放」并给了理由
 * 「48 是手指，不是字母」。故要扩的是可点区，不是把开关画大。
 *
 * 手法是**负外边距**：它只抵消布局占位，不裁命中盒 ⇒ 按钮的边框盒是 48×48（点得中），而它在行里
 * 仍只占 44×26（行不被撑高、轨道不被画大）。溢出的 11px 落在行的 48px 最小高度内；
 * 长说明只会增加可用高度。
 *
 * 伪元素扩热区那条路内联样式走不了（写不了 `::before`），故轨道另起一层 `<span>`：按钮只留命中盒 +
 * 复位，轨道与圆钮的视觉整体下移到那一层。
 */
const HIT_INSET_Y = `calc((${SWITCH_H}px - var(--tap-min)) / 2)`;
const HIT_INSET_X = `calc((${SWITCH_W}px - var(--tap-min)) / 2)`;

/**
 * 开关。`role="switch"` 的原生 `<button>`（不是 `<input type=checkbox>`）：后者的视觉必须靠
 * `appearance:none` + 伪元素重画，而伪元素内联写不了。
 */
export function MobileSwitch({
  id,
  checked,
  onChange,
  role = 'switch',
  ariaLabel,
  ariaLabelledBy,
  disabled,
  disabledReason,
  pending,
}: {
  id?: string;
  onChange: (next: boolean) => void;
  ariaLabel: string;
  ariaLabelledBy?: string;
  disabled?: boolean;
  disabledReason?: string;
  /** 状态还在读：占住位置但不画，读回后直接以真值出现，不先画成「关、灰」再跳。 */
  pending?: boolean;
} & ({ role?: 'switch'; checked: boolean } | { role: 'checkbox'; checked: boolean | 'mixed' })): ReactElement {
  const isOn = checked === true;
  const mixed = checked === 'mixed';
  return (
    <MobileActionReasonButton
      id={id}
      label={ariaLabel}
      reason={disabled ? disabledReason : undefined}
      role={role}
      className="m-settings-switch"
      aria-checked={checked}
      aria-labelledby={ariaLabelledBy}
      disabled={disabled && !disabledReason}
      onClick={() => onChange(!isOn)}
      style={{
        minWidth: 'var(--tap-min)',
        minHeight: 'var(--tap-min)',
        margin: `${HIT_INSET_Y} ${HIT_INSET_X}`,
        padding: 0,
        border: 0,
        background: 'none',
        display: 'flex',
        justifyContent: 'center',
        alignItems: 'center',
        boxSizing: 'border-box',
        cursor: disabled ? 'default' : 'pointer',
        touchAction: 'manipulation',
        visibility: pending ? 'hidden' : undefined,
      }}
    >
      {/* 轨道：视觉与改动前逐值相同（44×26、3px 内边距、18px 圆钮、140ms 背景过渡）。 */}
      {/* 读回时换一个轨道节点：新节点直接画真值，背景过渡只留给用户自己拨动。 */}
      <span
        key={pending ? 'pending' : 'ready'}
        aria-hidden="true"
        style={{
          width: `${SWITCH_W}px`,
          height: `${SWITCH_H}px`,
          padding: '3px',
          border: '1px solid hsl(var(--line))',
          borderRadius: `${SWITCH_H}px`,
          background: mixed ? 'hsl(var(--warn))' : isOn ? 'hsl(var(--flow))' : 'hsl(var(--surface-2))',
          display: 'flex',
          justifyContent: isOn || mixed ? 'flex-end' : 'flex-start',
          alignItems: 'center',
          boxSizing: 'border-box',
          transition: 'background 140ms ease',
        }}
      >
        <span
          style={{
            width: '18px',
            height: '18px',
            borderRadius: '50%',
            background: 'hsl(var(--bg))',
            display: 'block',
          }}
        />
      </span>
    </MobileActionReasonButton>
  );
}

const FIELD: CSSProperties = {
  minHeight: 'var(--tap-min)',
  boxSizing: 'border-box',
  padding: '8px 10px',
  border: '1px solid hsl(var(--line))',
  borderRadius: 'var(--r-sm)',
  background: 'hsl(var(--surface-2))',
  color: 'hsl(var(--fg))',
  fontFamily: 'inherit',
  fontSize: '0.875rem',
  width: '100%',
};

export function MobileSelect({
  value,
  onChange,
  ariaLabel,
  describedBy,
  children,
  disabled,
}: {
  value: string;
  onChange: (next: string) => void;
  ariaLabel: string;
  describedBy?: string;
  children: ReactNode;
  disabled?: boolean;
}): ReactElement {
  return (
    <AppSelect
      className="m-setting-select"
      trailingIcon={<ChevronDownIcon />}
      value={value}
      aria-label={ariaLabel}
      aria-describedby={describedBy}
      disabled={disabled}
      onChange={(e) => onChange(e.currentTarget.value)}
      style={{ ...FIELD, width: 'auto' }}
    >
      {children}
    </AppSelect>
  );
}

export function MobileTextInput({
  value,
  onChange,
  onCommit,
  ariaLabel,
  placeholder,
  inputMode,
  type,
  invalid,
  describedBy,
  mono,
  literal,
  localEscape,
}: {
  value: string;
  onChange: (next: string) => void;
  /** 失焦/回车提交。逐键写盘会让端口/URL 的中间态真的落进配置（桌面同款理由）。 */
  onCommit: () => void;
  ariaLabel: string;
  placeholder?: string;
  inputMode?: 'numeric' | 'url' | 'text';
  type?: 'text' | 'password';
  invalid?: boolean;
  describedBy?: string;
  mono?: boolean;
  literal?: boolean;
  localEscape?: boolean;
}): ReactElement {
  return (
    <input
      type={type ?? 'text'}
      value={value}
      aria-label={ariaLabel}
      aria-invalid={invalid || undefined}
      aria-describedby={describedBy}
      data-sheet-escape={localEscape ? 'local' : undefined}
      placeholder={placeholder}
      inputMode={inputMode}
      autoCapitalize={literal ? 'none' : undefined}
      spellCheck={literal ? false : undefined}
      onChange={(e) => onChange(e.currentTarget.value)}
      onBlur={onCommit}
      onKeyDown={(e) => {
        if (e.key === 'Enter' && !e.nativeEvent.isComposing && e.keyCode !== 229) {
          e.preventDefault();
          e.currentTarget.blur();
        }
      }}
      style={{
        ...FIELD,
        fontFamily: mono ? 'var(--mono)' : 'inherit',
        borderColor: invalid ? 'hsl(var(--err))' : 'hsl(var(--line))',
      }}
    />
  );
}

export function MobileButton({
  id,
  onClick,
  onPointerDown,
  children,
  disabled,
  tone = 'plain',
  buttonRef,
  ariaExpanded,
}: {
  id?: string;
  onClick: () => void;
  onPointerDown?: PointerEventHandler<HTMLButtonElement>;
  children: ReactNode;
  disabled?: boolean;
  tone?: 'plain' | 'primary';
  buttonRef?: Ref<HTMLButtonElement>;
  ariaExpanded?: boolean;
}): ReactElement {
  return (
    <button
      type="button"
      className={`m-settings-btn${tone === 'primary' ? ' primary' : ''}`}
      id={id}
      ref={buttonRef}
      aria-expanded={ariaExpanded}
      onClick={onClick}
      onPointerDown={onPointerDown}
      disabled={disabled}
    >
      {children}
    </button>
  );
}

/** Mobile controls for the shared list editing behavior. */
export function MobileListEditor({
  id,
  placeholder,
  ariaLabel,
  addLabel,
  importLabel,
  importHint,
  removeLabel,
  confirmLabel,
  cancelLabel,
  emptyLabel,
  invalidEntryMessage,
  literalEntries,
  ...options
}: ListEditorOptions & {
  id: string;
  placeholder?: string;
  ariaLabel: string;
  addLabel: string;
  importLabel: string;
  importHint: string;
  removeLabel: string;
  confirmLabel: string;
  cancelLabel: string;
  emptyLabel: string;
}): ReactElement {
  const { t } = useTranslation();
  const errorId = useId();
  const editor = useListEditor({ ...options, literalEntries });
  const importTrigger = useRef<HTMLButtonElement>(null);
  const cancelImport = () => {
    editor.cancelImport();
    const trigger = importTrigger.current;
    if (trigger?.isConnected && !trigger.disabled) trigger.focus();
  };
  const invalidMessage = invalidEntryMessage ?? t('settings.listEntryInvalid');

  return (
    <div className="m-item-grid" data-list-editor={id} ref={editor.editorRef}
      data-ios-edge-back-blocked={editor.importDraft.length > 0 ? '' : undefined}>
      {editor.draft.length === 0 && <span className="m-item-grid-full" style={ROW_DESC}>{emptyLabel}</span>}
      {editor.draft.map(entry => {
        const invalid = editor.errors.has(entry.key);
        return (
          <div className="m-item-grid-full" key={entry.key} data-list-row={entry.key}
            onKeyDown={(event) => {
              if (event.key !== 'Escape' || event.nativeEvent.isComposing || event.keyCode === 229 ||
                  !editor.cancelEdit(entry.key, true)) return;
              event.preventDefault();
              event.stopPropagation();
            }}>
            <div className="m-list-entry">
              <MobileTextInput
                mono
                literal={literalEntries}
                localEscape={editor.isPendingRow(entry.key)}
                value={entry.value}
                ariaLabel={ariaLabel}
                placeholder={placeholder}
                invalid={invalid}
                describedBy={invalid ? errorId + entry.key : undefined}
                onChange={(next) => editor.editRow(entry.key, next)}
                onCommit={() => editor.commitRow(entry)}
              />
              <button
                type="button"
                className="m-settings-list-remove"
                aria-label={removeLabel}
                onPointerDown={editor.keepRowFocus}
                onClick={() => editor.remove(entry.key)}
              >
                <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden="true">
                  <path d="M5 5l14 14M19 5L5 19" />
                </svg>
              </button>
            </div>
            {invalid && (
              <div className="m-form-err">
                <span id={errorId + entry.key} role="alert">
                  {editor.errors.get(entry.key) === 'duplicate' ? t('settings.listEntryDuplicate')
                    : editor.entryText(entry.value) ? invalidMessage : t('settings.listEntryRequired')}
                </span>
                <MobileButton onPointerDown={editor.keepRowFocus} onClick={() => editor.cancelEdit(entry.key)}>{cancelLabel}</MobileButton>
              </div>
            )}
          </div>
        );
      })}
      <div className="m-item-grid-full" ref={editor.controlsRef} style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
        <MobileButton onPointerDown={editor.keepRowFocus} onClick={editor.add} disabled={editor.addDisabled}>{addLabel}</MobileButton>
        {!literalEntries && <MobileButton onClick={editor.toggleImport} disabled={editor.importDisabled}
          buttonRef={importTrigger} ariaExpanded={editor.importOpen}>{importLabel}</MobileButton>}
      </div>
      {editor.importOpen && (
        <div className="m-item-grid-full" style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}
          onKeyDown={(event) => {
            if (event.key !== 'Escape' || event.nativeEvent.isComposing || event.keyCode === 229) return;
            event.preventDefault();
            event.stopPropagation();
            cancelImport();
          }}>
          <textarea
            ref={editor.importRef}
            rows={4}
            value={editor.importDraft}
            aria-label={importLabel}
            aria-invalid={(editor.importError === 'entry' || editor.importError === 'duplicate') || undefined}
            aria-describedby={editor.importError ? errorId + 'import' : undefined}
            placeholder={placeholder}
            onChange={(e) => editor.changeImport(e.currentTarget.value)}
            style={{ ...FIELD, fontFamily: 'var(--mono)', minHeight: 'auto', resize: 'vertical' }}
          />
          <span style={ROW_DESC}>{importHint}</span>
          {editor.importError && <span className="m-form-err" id={errorId + 'import'} role="alert">
            {editor.importError === 'entry' ? invalidMessage
              : t(editor.importError === 'pending' ? 'settings.listImportPending' : 'settings.listImportDuplicate')}
          </span>}
          <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
            <MobileButton tone="primary" onClick={editor.applyImport} disabled={!editor.importDraft.trim()}>{confirmLabel}</MobileButton>
            <MobileButton onClick={cancelImport}>{cancelLabel}</MobileButton>
          </div>
        </div>
      )}
    </div>
  );
}

/** 右向尖括号（进入二级页）。纯装饰，`aria-hidden`：行本身已经是可读的按钮。 */
function Chevron(): ReactElement {
  return (
    <svg
      viewBox="0 0 24 24"
      width="18"
      height="18"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.8}
      aria-hidden="true"
    >
      <path d="M9 5l7 7-7 7" />
    </svg>
  );
}

/** 根页的「进入二级页」行。 */
export function SettingsPushRow({
  id,
  label,
  desc,
  onOpen,
  current,
}: {
  id: string;
  label: string;
  desc?: ReactNode;
  onOpen: () => void;
  current?: boolean;
}): ReactElement {
  return (
    <button
      type="button"
      data-push={id}
      aria-current={current ? 'page' : undefined}
      onClick={onOpen}
      style={{
        ...ROW_FIRST,
        width: '100%',
        margin: 0,
        textAlign: 'start',
        background: current ? 'hsl(var(--flow-weak))' : 'none',
        borderLeft: 'none',
        borderRight: 'none',
        borderBottom: 'none',
        color: 'hsl(var(--fg))',
        fontFamily: 'inherit',
        cursor: 'pointer',
        touchAction: 'manipulation',
      }}
    >
      <span style={ROW_TEXT}>
        <span style={ROW_LABEL}>{label}</span>
        {desc !== undefined && <span style={ROW_DESC}>{desc}</span>}
      </span>
      <span style={{ ...CONTROL_SLOT, color: 'hsl(var(--fg-dim))' }}>
        <Chevron />
      </span>
    </button>
  );
}

/** 页头（窄窗二级页带返回）；并列布局的分类与详情各保留自己的标题。 */
export function SettingsHeader({
  title,
  onBack,
  backLabel,
  pageLayer,
  pageId,
}: {
  title: string;
  onBack?: () => void;
  backLabel: string;
  pageLayer?: string;
  pageId?: string;
}): ReactElement {
  const titleId = useId();
  return (
    <>
      <header className="m-sr-only" aria-labelledby={titleId}>
        <h1 id={titleId}>{title}</h1>
      </header>
      {onBack && <FloatingActions direct={
        <button type="button" className="floating-actions-trigger m-settings-float-back"
          data-back="settings" data-ios-page-action="back" data-ios-page-layer={pageLayer}
          data-ios-page-id={pageId} aria-label={backLabel} onClick={onBack}>
          <ChevronLeftIcon aria-hidden="true" strokeLinecap="round" strokeLinejoin="round" />
        </button>
      } />}
    </>
  );
}
