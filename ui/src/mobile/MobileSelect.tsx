import { Children, isValidElement, useCallback, useContext, useId, useRef, useState, type OptionHTMLAttributes, type ReactElement, type ReactNode, type SelectHTMLAttributes } from 'react';
import { createPortal } from 'react-dom';
import { useTranslation } from 'react-i18next';
import { useDismissableLayer } from './back-stack';
import { SheetHeading } from './SheetHeading';
import { useSheetFocus } from './use-sheet-focus';
import { FloatingActionDismiss } from '@/shared/FloatingActions';
import { PeerBadges } from '@/shared/PeerBadges';
import type { PeerCapability } from '@/components/dialogs/field-spec';

type Option = Pick<OptionHTMLAttributes<HTMLOptionElement>, 'dir' | 'style'> & {
  value: string; label: ReactNode; disabled: boolean; group?: string; online?: boolean;
  capability?: PeerCapability;
};
const ENABLED_OPTION = 'button[role="option"]:not(:disabled)';

function optionsOf(children: ReactNode, group?: string, disabled = false): Option[] {
  return Children.toArray(children).flatMap((child): Option[] => {
    if (!isValidElement<OptionHTMLAttributes<HTMLOptionElement> & { 'data-online'?: boolean; 'data-capability'?: PeerCapability }>(child)) return [];
    if (child.type === 'option') return [{
      value: String(child.props.value ?? child.props.children ?? ''),
      label: child.props.children, disabled: disabled || child.props.disabled === true, group,
      dir: child.props.dir, style: child.props.style, online: child.props['data-online'],
      capability: child.props['data-capability'],
    }];
    return optionsOf(child.props.children, child.type === 'optgroup' ? child.props.label : group, disabled || child.props.disabled === true);
  });
}

/** Native select retains form/change semantics; the visible picker is an app-themed sheet. */
export function MobileSelect({ placeholder, leadingIcon, trailingIcon, triggerText, dismissDockOnSelect = false, pinFirstOption, ...props }: SelectHTMLAttributes<HTMLSelectElement> & {
  placeholder?: string;
  leadingIcon?: ReactNode;
  trailingIcon?: ReactNode;
  /** Named action triggers keep their caption stable; the current option is shown in the sheet. */
  triggerText?: string;
  dismissDockOnSelect?: boolean;
  /** Keep a reset choice visible above a scrolling option list. */
  pinFirstOption?: boolean;
  'data-adjusted'?: boolean;
}): ReactElement {
  const { t } = useTranslation();
  const dismissDock = useContext(FloatingActionDismiss);
  const uid = useId();
  const native = useRef<HTMLSelectElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [title, setTitle] = useState('');
  const options = optionsOf(props.children);
  // 异步插入其它选项时保留正在聚焦的行，同值项按出现次序区分。
  const occurrences = new Map<string, number>();
  const optionKey = (key: string) => {
    const index = occurrences.get(key) ?? 0;
    occurrences.set(key, index + 1);
    return `${index}:${key}`;
  };
  const value = String(props.value ?? props.defaultValue ?? options[0]?.value ?? '');
  const selected = options.find((option) => option.value === value);
  // Named launcher captions don't echo the chosen option. Retain its accessible description.
  const hasTriggerValue = selected !== undefined && (triggerText !== undefined || selected.online !== undefined);
  const selectedLabel = selected?.online === undefined ? selected?.label : (
    <>{selected.label}<PeerBadges compact online={selected.online} capability={selected.capability} /></>
  );
  const triggerValueId = `${uid}-value`;
  const describedBy = hasTriggerValue
    ? [props['aria-describedby'], triggerValueId].filter(Boolean).join(' ')
    : props['aria-describedby'];
  const close = useCallback(() => { setOpen(false); }, []);
  const pageLayer = useDismissableLayer(open, close);
  const initialFocus = selected && !selected.disabled ? `${ENABLED_OPTION}[aria-selected="true"]`
    : options.some(option => !option.disabled) ? ENABLED_OPTION : '[role="listbox"]';
  useSheetFocus(panel, open, close, { restoreFocusTo: trigger, initialFocus, layerKey: pageLayer });
  return <>
    <select {...props} id={undefined} ref={native} hidden style={{ ...props.style, display: 'none' }} aria-hidden="true" tabIndex={-1} />
    <button
      ref={trigger} id={props.id} type="button" role="combobox" className={`${props.className ?? ''} m-select-trigger`}
      style={props.style} disabled={props.disabled} aria-label={props['aria-label'] ?? triggerText} aria-labelledby={props['aria-labelledby']}
      data-adjusted={props['data-adjusted']} aria-describedby={describedBy} aria-invalid={props['aria-invalid']} aria-required={props.required}
      aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? uid : undefined}
      onClick={() => {
        const label = props['aria-label'] ?? triggerText ?? trigger.current?.labels?.[0]?.textContent ?? selected?.label;
        setTitle(typeof label === 'string' ? label : t('mobileActions.chooseOption'));
        setOpen(true);
      }}
    >{leadingIcon && <span className="m-select-leading" aria-hidden="true">{leadingIcon}</span>}<span className={leadingIcon ? 'm-select-value' : undefined}>{triggerText ?? selectedLabel ?? placeholder ?? value}</span>{triggerText === undefined && (trailingIcon ?? <span aria-hidden="true">⌄</span>)}</button>
    {hasTriggerValue && <span id={triggerValueId} hidden>{selectedLabel}</span>}
    {open && createPortal(
      <div className="m-select-layer" onClick={(event) => { event.stopPropagation(); close(); }}>
        <div ref={panel} className="m-select-panel" role="dialog" aria-modal="true" aria-label={title} tabIndex={-1}
          onClick={(event) => event.stopPropagation()}
          onKeyDown={(event) => {
            const { key } = event;
            if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(key)) return;
            const buttons = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(ENABLED_OPTION)]
              .filter(button => button.getClientRects().length > 0);
            if (buttons.length === 0) return;
            event.preventDefault();
            const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
            if (key === 'Home' || (index === -1 && key === 'ArrowDown')) buttons[0].focus();
            else if (key === 'End' || index === -1) buttons[buttons.length - 1].focus();
            else buttons[(index + (key === 'ArrowUp' ? -1 : 1) + buttons.length) % buttons.length].focus();
          }}>
          <SheetHeading title={title} onClose={close} closeLabel={t('common.close')} className="m-select-head"
            closeClassName="m-select-x" pageLayer={pageLayer} />
          <div id={uid} role="listbox" aria-label={title} tabIndex={-1} data-pinned-first-option={pinFirstOption || undefined}>
            {options.map((option, index) => <div key={optionKey(option.value)}>
              {option.group && options[index - 1]?.group !== option.group && <p className="m-select-group">{option.group}</p>}
              <button type="button" role="option" aria-selected={option.value === value} disabled={option.disabled} data-online={option.online}
                onClick={(event) => {
                  if (native.current) {
                    native.current.value = option.value;
                    native.current.dispatchEvent(new Event('change', { bubbles: true }));
                  }
                  close();
                  if (dismissDockOnSelect) {
                    const launcher = dismissDock?.();
                    // Keyboard and assistive selection need a visible focus target after both layers close.
                    if (launcher && event.detail === 0) requestAnimationFrame(() => {
                      if (launcher.isConnected && document.activeElement === document.body &&
                          !launcher.closest('[inert], [aria-hidden="true"]') && launcher.getClientRects().length > 0) {
                        launcher.focus({ preventScroll: true });
                      }
                    });
                  }
                }}>
                <span dir={option.dir} style={option.style}>
                  {option.label}
                  {option.online !== undefined && <PeerBadges online={option.online} capability={option.capability} />}
                </span>
                {option.value === value && <span className="m-select-check" aria-hidden="true">✓</span>}
              </button>
            </div>)}
          </div>
        </div>
      </div>, document.body)}
  </>;
}
