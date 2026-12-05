import { useId, useLayoutEffect, useRef, useState, type ComponentPropsWithoutRef } from 'react';
import { useTranslation } from 'react-i18next';
import { useDismissableLayer } from './back-stack';
import { CloseIcon, SearchIcon } from './screens/rules/Primitives';

export function useMobileToolbarSearch(value: string, onChange: (value: string) => void, active = true) {
  const id = useId();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const [expanded, setExpanded] = useState(false);
  const open = active && (expanded || value !== '');

  useLayoutEffect(() => {
    if (expanded) inputRef.current?.focus({ preventScroll: true });
  }, [expanded]);

  const close = () => {
    onChange('');
    setExpanded(false);
    triggerRef.current?.focus({ preventScroll: true });
  };
  useDismissableLayer(open, close, 'top', 'inline');

  return {
    id, open, value, onChange, inputRef, triggerRef, close,
    toggle: () => { if (open) close(); else setExpanded(true); },
    clear: () => { setExpanded(true); onChange(''); inputRef.current?.focus({ preventScroll: true }); },
  };
}

type SearchControlProps = {
  search: ReturnType<typeof useMobileToolbarSearch>;
  label: string;
  className?: string;
};

export function MobileToolbarSearchToggle({ search, label, className }: SearchControlProps) {
  return (
    <button type="button" ref={search.triggerRef}
      className={`m-toolbar-search-toggle${className ? ` ${className}` : ''}`}
      aria-label={label} aria-expanded={search.open} aria-controls={search.open ? search.id : undefined}
      onClick={search.toggle}>
      <SearchIcon />
    </button>
  );
}

type SearchDataProps = {
  [key: `data-${string}`]: string | number | boolean | undefined;
};

type SearchInputProps = Omit<ComponentPropsWithoutRef<'input'>, 'aria-label' | 'onChange' | 'placeholder' | 'type' | 'value'> & SearchDataProps;
type ClearButtonProps = Pick<ComponentPropsWithoutRef<'button'>, 'aria-label'> & SearchDataProps;

export function MobileToolbarSearchField({ search, label, placeholder = label, className, inputProps, clearButtonProps, showCancel = true }: SearchControlProps & {
  placeholder?: string;
  showCancel?: boolean;
  inputProps?: SearchInputProps;
  clearButtonProps?: ClearButtonProps;
}) {
  const { t } = useTranslation();
  if (!search.open) return null;
  return (
    <div id={search.id} className={`m-toolbar-search-field${className ? ` ${className}` : ''}`}>
      <input enterKeyHint="search" {...inputProps} ref={search.inputRef} type="search" value={search.value} aria-label={label}
        placeholder={placeholder} data-sheet-escape="local" onChange={event => search.onChange(event.currentTarget.value)}
        onKeyDown={event => {
          inputProps?.onKeyDown?.(event);
          if (event.key !== 'Escape' || event.defaultPrevented) return;
          event.preventDefault();
          event.stopPropagation();
          search.close();
        }} />
      {search.value !== '' && (
        <button type="button" className="m-toolbar-search-clear" aria-label={t('home.clear')}
          {...clearButtonProps} onClick={search.clear}>
          <CloseIcon />
        </button>
      )}
      {showCancel && <button type="button" className="m-toolbar-search-cancel" onClick={search.close}>{t('common.cancel')}</button>}
    </div>
  );
}
