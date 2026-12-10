import { useLayoutEffect, useRef, type MouseEvent } from 'react';
import { useTranslation } from 'react-i18next';
import { ChevronLeftIcon } from './Icons';

export interface PageWindow {
  page: number;
  pageCount: number;
  start: number;
  end: number;
}

/**
 * 把完整结果集投影成一个有界页面。数据仍由调用方完整持有；这里只限制实际挂载的 DOM。
 */
export function pageWindow(total: number, requestedPage: number, pageSize: number): PageWindow {
  if (!Number.isInteger(pageSize) || pageSize <= 0) {
    throw new RangeError();
  }
  const safeTotal = Number.isFinite(total) ? Math.max(0, Math.trunc(total)) : 0;
  const pageCount = Math.max(1, Math.ceil(safeTotal / pageSize));
  const candidate = Number.isFinite(requestedPage) ? Math.trunc(requestedPage) : 0;
  const page = Math.min(pageCount - 1, Math.max(0, candidate));
  const start = page * pageSize;
  return {
    page,
    pageCount,
    start,
    end: Math.min(safeTotal, start + pageSize),
  };
}

interface ListPagerProps extends PageWindow {
  total: number;
  onPageChange: (page: number) => void;
  controls?: boolean;
}

/** 连接与日志共用的有界列表导航；文案只从 common i18n 读取。 */
export function ListPager({
  page,
  pageCount,
  start,
  end,
  total,
  onPageChange,
  controls = true,
}: ListPagerProps) {
  const { t } = useTranslation();
  if (pageCount <= 1) return null;

  return (
    <div className="list-pager" aria-live="polite">
      <span>{t('common.pageStatus', { start: start + 1, end, total })}</span>
      {controls && <ListPageButtons page={page} pageCount={pageCount} onPageChange={onPageChange} />}
    </div>
  );
}

export function ListPageButtons({
  page,
  pageCount,
  onPageChange,
  icons = false,
  retainFocusAtBoundary = false,
}: Pick<ListPagerProps, 'page' | 'pageCount' | 'onPageChange'> & {
  icons?: boolean;
  retainFocusAtBoundary?: boolean;
}) {
  const { t } = useTranslation();
  const pending = useRef<{ source: HTMLButtonElement; peer: HTMLButtonElement; page: number } | null>(null);
  const move = (event: MouseEvent<HTMLButtonElement>, nextPage: number) => {
    const source = event.currentTarget;
    const atBoundary = nextPage === 0 || nextPage === pageCount - 1;
    const other = source.previousElementSibling ?? source.nextElementSibling;
    pending.current = retainFocusAtBoundary && event.detail === 0 && atBoundary && document.activeElement === source
      && other instanceof HTMLButtonElement ? { source, peer: other, page: nextPage } : null;
    onPageChange(nextPage);
  };
  useLayoutEffect(() => {
    const intent = pending.current;
    pending.current = null;
    if (!retainFocusAtBoundary || intent?.page !== page) return;
    const { source, peer } = intent;
    const frame = requestAnimationFrame(() => {
      if (document.hasFocus() && document.activeElement === document.body &&
          source.isConnected && source.disabled && peer.isConnected && !peer.disabled &&
          !peer.closest('[hidden], [inert]') && peer.getClientRects().length) {
        peer.focus({ preventScroll: true });
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [page, pageCount, retainFocusAtBoundary]);
  if (pageCount <= 1) return null;

  return (
    <div className={icons ? 'list-pager-actions list-pager-actions-icons' : 'list-pager-actions'}>
      <button
        type="button"
        className="btn ghost list-page-btn"
        aria-label={icons ? t('common.previousPage') : undefined}
        disabled={page === 0}
        onClick={(event) => move(event, page - 1)}
      >
        {icons ? <ChevronLeftIcon aria-hidden="true" /> : t('common.previousPage')}
      </button>
      <button
        type="button"
        className="btn ghost list-page-btn"
        aria-label={icons ? t('common.nextPage') : undefined}
        disabled={page >= pageCount - 1}
        onClick={(event) => move(event, page + 1)}
      >
        {icons ? <ChevronLeftIcon className="list-page-next" aria-hidden="true" /> : t('common.nextPage')}
      </button>
    </div>
  );
}
