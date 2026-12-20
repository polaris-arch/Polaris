import { useCallback, useId, useLayoutEffect, useRef, useState, type ComponentPropsWithoutRef, type ReactNode, type Ref } from 'react';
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

  const reset = useCallback(() => {
    onChange('');
    setExpanded(false);
  }, [onChange]);
  const close = () => {
    reset();
    triggerRef.current?.focus({ preventScroll: true });
  };
  useDismissableLayer(open, close, 'top', 'inline');

  return {
    id, open, value, inputRef, triggerRef, close, reset,
    onChange: (query: string) => { setExpanded(true); onChange(query); },
    toggle: () => { if (open) close(); else setExpanded(true); },
  };
}

type SearchControlProps = {
  search: ReturnType<typeof useMobileToolbarSearch>;
  label: string;
  className?: string;
};

export function MobileToolbarSearchToggle({ search, label, className, showLabel = false, icon }: SearchControlProps & { showLabel?: boolean; icon?: ReactNode }) {
  const { t } = useTranslation();
  const actionLabel = search.open ? t('common.closeSearch') : label;
  return (
    <button type="button" ref={search.triggerRef}
      className={`m-toolbar-search-toggle${className ? ` ${className}` : ''}`}
      aria-label={actionLabel} aria-expanded={search.open} aria-controls={search.open ? search.id : undefined}
      onClick={search.toggle}>
      {icon ?? (search.open ? <CloseIcon /> : <SearchIcon />)}
      {showLabel && <span>{actionLabel}</span>}
    </button>
  );
}

type SearchDataProps = {
  [key: `data-${string}`]: string | number | boolean | undefined;
};

type SearchInputProps = Omit<ComponentPropsWithoutRef<'input'>, 'aria-label' | 'onChange' | 'placeholder' | 'type' | 'value'> & SearchDataProps;

export function MobileToolbarSearchField({ search, label, placeholder = label, className, inputProps, bindInput }: SearchControlProps & {
  placeholder?: string;
  inputProps?: SearchInputProps;
  /** An owner that can move this field still updates search.inputRef. */
  bindInput?: Ref<HTMLInputElement>;
}) {
  if (!search.open) return null;
  return (
    <div id={search.id} className={`m-toolbar-search-field${className ? ` ${className}` : ''}`}>
      <input enterKeyHint="search" {...inputProps} ref={bindInput ?? search.inputRef} type="search" value={search.value} aria-label={label}
        placeholder={placeholder} data-sheet-escape="local" onChange={event => search.onChange(event.currentTarget.value)}
        onKeyDown={event => {
          inputProps?.onKeyDown?.(event);
          if (event.key !== 'Escape' || event.defaultPrevented) return;
          event.preventDefault();
          event.stopPropagation();
          search.close();
        }} />
    </div>
  );
}
