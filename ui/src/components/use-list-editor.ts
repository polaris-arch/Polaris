import { useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEventHandler } from 'react';
import {
  importListEntryRows, listEditReadbackSeed, listEntryAcceptance, listEntryRow, listEntryRows,
  listEntrySources, nextListEntryDraft, sameListEntryRows, submitListEdit,
  type ListEditIntent, type ListEditState, type ListEntryAcceptance, type ListEntryRow, type ListEntrySource,
} from '@/domain/list-entries';

export interface ListEditorOptions {
  value: readonly string[];
  entryIds?: readonly (string | undefined)[];
  entryContextKey?: string;
  /** This writer participates in the existing authoritative list readback. */
  keepBlankRowsLocal?: boolean;
  onChange: (next: string[], ids: readonly (string | undefined)[], sources: readonly ListEntrySource[], context?: unknown, intent?: ListEditIntent) => unknown;
  entryIdentity?: (value: string) => string;
  validateEntry?: (value: string) => boolean;
  /** Treat whitespace as part of the name and use the entered value for validation. */
  literalEntries?: boolean;
  invalidEntryMessage?: string;
  onPendingChange?: (focus: (() => void) | null) => void;
  max?: number;
}

type RowError = 'entry' | 'duplicate';

export function useListEditor({
  value, entryIds, entryContextKey, keepBlankRowsLocal, onChange,
  entryIdentity, validateEntry, literalEntries, onPendingChange, max,
}: ListEditorOptions) {
  const [draft, setDraft] = useState<readonly ListEntryRow[]>(() => listEntryRows(value, entryIds));
  const [errors, setErrors] = useState<ReadonlyMap<string, RowError>>(() => new Map());
  const [importOpen, setImportOpen] = useState(false);
  const [importDraft, setImportDraft] = useState('');
  const [importError, setImportError] = useState<RowError | 'pending' | null>(null);
  // The next edit starts from the latest submitted list, even while the writer is pending.
  // Invalid input lives only in draft and can never enter a copy of this list.
  const submitted = useRef<readonly ListEntryRow[]>(draft);
  const published = useRef<readonly ListEntryRow[]>(draft);
  const accepted = useRef<ListEntryAcceptance | undefined>(undefined);
  const continuation = useRef<unknown>(undefined);
  const contextKey = useRef(entryContextKey);
  const listEdit = useRef<ListEditState>({});
  const editorRef = useRef<HTMLDivElement>(null);
  const controlsRef = useRef<HTMLDivElement>(null);
  const importRef = useRef<HTMLTextAreaElement>(null);
  const focusKey = useRef<{ key?: string; restore?: true } | undefined>(undefined);
  const suppressBlur = useRef(false);

  useEffect(() => {
    const incoming = listEntryRows(value, entryIds);
    const receipt = accepted.current;
    const matching = receipt && sameListEntryRows(incoming, receipt.canonical);
    const readback = keepBlankRowsLocal ? listEditReadbackSeed(listEdit.current, incoming) : undefined;
    const changed = !sameListEntryRows(published.current, incoming);
    if (receipt && matching) {
      const current = submitted.current;
      submitted.current = nextListEntryDraft(current, current, incoming, receipt);
      setDraft(rows => nextListEntryDraft(rows, current, incoming, receipt));
      continuation.current = receipt.contextKey === entryContextKey ? receipt.context : undefined;
      accepted.current = undefined;
    } else if (!receipt && readback !== null && (changed || readback)) {
      const previous = submitted.current;
      const refreshed = alignListEntryRows(previous, incoming);
      submitted.current = refreshed;
      setDraft(current => refreshListEntryDraft(current, previous, refreshed));
    }
    if (!matching && (contextKey.current !== entryContextKey || changed)) {
      continuation.current = undefined;
      if (receipt && contextKey.current !== entryContextKey && receipt.contextKey !== entryContextKey) {
        accepted.current = { ...receipt, context: undefined };
      }
    }
    contextKey.current = entryContextKey;
    published.current = incoming;
  }, [value, entryIds, entryContextKey, keepBlankRowsLocal]);

  const submittedRows = submitted.current;
  const submittedByKey = useMemo(() => new Map(submittedRows.map(row => [row.key, row.value])), [submittedRows]);
  const pendingRows = draft.filter(row => submittedByKey.get(row.key) !== row.value);
  const pendingImport = importOpen && importDraft.trim() !== '';
  const unfinishedKey = pendingRows[0]?.key;
  useEffect(() => {
    onPendingChange?.(pendingImport || unfinishedKey ? () => {
      if (pendingImport) {
        setImportError(current => current ?? 'pending');
        importRef.current?.focus();
      } else if (unfinishedKey) {
        setRowError(unfinishedKey, errors.get(unfinishedKey) ?? 'entry');
        focusRow(unfinishedKey);
      }
    } : null);
  }, [onPendingChange, pendingImport, unfinishedKey, errors]);

  function focusRow(key: string, options?: FocusOptions) {
    const row = Array.from(editorRef.current?.querySelectorAll<HTMLElement>('[data-list-row]') ?? [])
      .find(element => element.dataset.listRow === key);
    row?.querySelector('input')?.focus(options);
  }

  useLayoutEffect(() => {
    const target = focusKey.current;
    if (!target) return;
    focusKey.current = undefined;
    // A blur handler or a new layer may already own focus.
    if (target.restore && document.activeElement !== document.body) return;
    if (target.key) focusRow(target.key, target.restore ? { preventScroll: true } : undefined);
    else controlsRef.current?.querySelector('button')?.focus({ preventScroll: true });
  }, [draft]);

  function setRowError(key: string, error: RowError | null) {
    setErrors(current => {
      if (current.get(key) === (error ?? undefined)) return current;
      const next = new Map(current);
      if (error) next.set(key, error);
      else next.delete(key);
      return next;
    });
  }

  const entryText = (value: string) => literalEntries ? value : value.trim();
  const isValid = (value: string) => {
    const text = entryText(value);
    return text.length > 0 && (validateEntry?.(text) ?? true);
  };

  function persist(next: readonly ListEntryRow[], visible: readonly ListEntryRow[]): boolean {
    if (!sameListEntryRows(next, submitted.current) || listEdit.current.latest?.failed) {
      if (keepBlankRowsLocal) {
        submitListEdit(listEdit.current, next, published.current,
          intent => onChange(next.map(row => row.value), [], [], undefined, intent));
      } else {
        const result = onChange(next.map(row => row.value), next.map(row => row.id), listEntrySources(next), continuation.current);
        if (result === false) return false;
        if (entryIds !== undefined) {
          const receipt = listEntryAcceptance(result, next);
          if (receipt && sameListEntryRows(receipt.canonical, published.current)) {
            const incoming = published.current;
            submitted.current = nextListEntryDraft(next, next, incoming, receipt);
            setDraft(nextListEntryDraft(visible, next, incoming, receipt));
            continuation.current = receipt.contextKey === entryContextKey ? receipt.context : undefined;
            accepted.current = undefined;
            return true;
          }
          if (receipt) accepted.current = receipt;
        }
      }
      submitted.current = next;
    }
    // A successful blur must render even if the authoritative response is still pending.
    setDraft([...visible]);
    return true;
  }

  function commitRow(row: ListEntryRow): boolean {
    const original = submitted.current.find(item => item.key === row.key);
    if (original?.value !== row.value) {
      if (!isValid(row.value)) {
        setRowError(row.key, 'entry');
        return false;
      }
      if (entryIdentity) {
        const identity = entryIdentity(row.value);
        if (original && identity === entryIdentity(original.value)) {
          setDraft(current => current.map(item => item.key === row.key ? original : item));
          setRowError(row.key, null);
          return true;
        }
        if (submitted.current.some(item => item.key !== row.key && identity === entryIdentity(item.value))) {
          setRowError(row.key, 'duplicate');
          return false;
        }
      }
    }
    const next = original
      ? submitted.current.map(item => item.key === row.key ? row : item)
      : [...submitted.current, row];
    if (!persist(next, draft)) return false;
    setRowError(row.key, null);
    return true;
  }

  function editRow(key: string, value: string) {
    setDraft(current => current.map(row => row.key === key ? { ...row, value } : row));
    if (isValid(value) || submittedByKey.get(key) === value) setRowError(key, null);
  }

  function blurWithoutCommit() {
    const active = document.activeElement;
    if (!(active instanceof HTMLInputElement) || !editorRef.current?.contains(active)) return;
    suppressBlur.current = true;
    active.blur();
    suppressBlur.current = false;
  }

  const keepRowFocus: PointerEventHandler<HTMLButtonElement> = (event) => {
    if (event.button === 0 && document.activeElement instanceof HTMLInputElement && editorRef.current?.contains(document.activeElement)) event.preventDefault();
  };

  function add() {
    const [unfinished, other] = pendingRows;
    if (unfinished && !commitRow(unfinished)) {
      focusRow(unfinished.key);
      return;
    }
    if (other) {
      focusRow(other.key);
      return;
    }
    if (max !== undefined && draft.length >= max) return;
    const row = listEntryRow('');
    focusKey.current = { key: row.key };
    blurWithoutCommit();
    setDraft(current => [...current, row]);
  }

  function remove(key: string) {
    blurWithoutCommit();
    const visible = draft.filter(row => row.key !== key);
    const next = submitted.current.filter(row => row.key !== key);
    if (next.length === submitted.current.length) setDraft(visible);
    else if (!persist(next, visible)) return;
    setRowError(key, null);
  }

  function isPendingRow(key: string) {
    return pendingRows.some(row => row.key === key);
  }

  function cancelEdit(key: string, restoreFocus = false) {
    if (!isPendingRow(key)) return false;
    const original = submitted.current.find(row => row.key === key);
    if (restoreFocus) {
      const durable = submitted.current;
      const rest = draft.filter(row => row.key !== key);
      const retained = original ?? durable[durable.length - 1] ?? rest[rest.length - 1];
      focusKey.current = { key: retained?.key, restore: true };
    }
    blurWithoutCommit();
    setDraft(current => original
      ? current.map(row => row.key === key ? original : row)
      : current.filter(row => row.key !== key));
    setRowError(key, null);
    return true;
  }

  function cancelImport() {
    setImportDraft('');
    setImportError(null);
    setImportOpen(false);
  }

  function changeImport(value: string) {
    setImportDraft(value);
    setImportError(null);
  }

  function toggleImport() {
    if (pendingImport) {
      importRef.current?.focus();
    } else {
      setImportOpen(open => !open);
    }
  }

  function applyImport() {
    const localRows = pendingRows.filter(row => !submittedByKey.has(row.key));
    const limit = max === undefined ? undefined : max - localRows.length;
    const duplicates: string[] = [];
    const imported = importListEntryRows(importDraft, submitted.current, limit, entryIdentity,
      entryIdentity ? entry => duplicates.push(entry) : undefined);
    const added = imported.slice(submitted.current.length);
    if (added.some(row => !isValid(row.value)) || duplicates.some(value => !isValid(value))) {
      setImportError('entry');
      return;
    }
    blurWithoutCommit();
    if (added.length && !persist(imported, [...draft, ...added])) return;
    if (duplicates.length) {
      setImportDraft(duplicates.join('\n'));
      setImportError('duplicate');
    } else {
      cancelImport();
    }
  }

  return {
    draft, errors, editorRef, controlsRef, entryText, add, editRow, remove, isPendingRow, cancelEdit, keepRowFocus,
    commitRow: (row: ListEntryRow) => { if (!suppressBlur.current) commitRow(row); },
    addDisabled: max !== undefined && draft.length >= max && pendingRows.length === 0,
    importDisabled: max !== undefined && draft.length >= max,
    importOpen, toggleImport, importRef, importDraft, changeImport, importError, applyImport, cancelImport,
  };
}

/** Keep row identities while normalizing readback or applying an external list edit. */
function alignListEntryRows(previous: readonly ListEntryRow[], incoming: readonly ListEntryRow[]) {
  const remaining = new Set(previous);
  const identity = (row: ListEntryRow) => row.id === undefined ? `value:${row.value}` : `id:${row.id}`;
  const byIdentity = new Map<string, ListEntryRow[]>();
  for (let index = previous.length - 1; index >= 0; index--) {
    const row = previous[index];
    const key = identity(row);
    const matches = byIdentity.get(key);
    if (matches) matches.push(row);
    else byIdentity.set(key, [row]);
  }
  const exact = incoming.map(row => {
    const match = byIdentity.get(identity(row))?.pop();
    if (match) remaining.delete(match);
    return match;
  });
  return incoming.map((row, index) => {
    const old = previous[index];
    const match = exact[index] ?? (previous.length === incoming.length && row.id === undefined && remaining.has(old) ? old : undefined);
    return match ? { ...row, key: match.key } : row;
  });
}

function refreshListEntryDraft(
  current: readonly ListEntryRow[], previous: readonly ListEntryRow[], incoming: readonly ListEntryRow[],
) {
  const original = new Map(previous.map(row => [row.key, row.value]));
  const dirty = current.filter(row => original.get(row.key) !== row.value);
  const byKey = new Map(dirty.map(row => [row.key, row]));
  const refreshed = incoming.map(row => {
    const edit = byKey.get(row.key);
    byKey.delete(row.key);
    return edit ? { ...row, value: edit.value } : row;
  });
  return [...refreshed, ...[...byKey.values()].map(row => ({ ...row, id: undefined, origins: undefined }))];
}
