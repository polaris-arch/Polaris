import type { MouseEvent } from 'react';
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
export function pageWindow(
  total: number,
  requestedPage: number,
  pageSize: number,
  anchor: 'start' | 'end' = 'start',
): PageWindow {
  if (!Number.isInteger(pageSize) || pageSize <= 0) {
    throw new RangeError();
  }
  const safeTotal = Number.isFinite(total) ? Math.max(0, Math.trunc(total)) : 0;
  const pageCount = Math.max(1, Math.ceil(safeTotal / pageSize));
  const candidate = Number.isFinite(requestedPage) ? Math.trunc(requestedPage) : 0;
  const page = Math.min(pageCount - 1, Math.max(0, candidate));
  // 实时日志从最新一条向前分页，余数留在最早一页，相邻页不重复。
  const firstPageOffset = anchor === 'end' ? pageCount * pageSize - safeTotal : 0;
  const start = page * pageSize - firstPageOffset;
  return {
    page,
    pageCount,
    start: Math.max(0, start),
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

/** 键盘翻到边界时，原按钮变为禁用，焦点留在同组仍可用的翻页按钮。 */
export function turnPage(
  event: MouseEvent<HTMLButtonElement>,
  onPage: (page: number) => void,
  page: number,
  step: -1 | 1,
) {
  const source = event.currentTarget;
  const doc = source.ownerDocument;
  const keyboard = event.nativeEvent.isTrusted && event.detail === 0 && doc.activeElement === source;
  onPage(page + step);
  if (!keyboard) return;
  const peer = step === 1 ? source.previousElementSibling : source.nextElementSibling;
  doc.defaultView?.requestAnimationFrame(() => {
    if (source.isConnected && source.disabled && doc.hasFocus() &&
        (doc.activeElement === doc.body || doc.activeElement === source) &&
        peer instanceof HTMLButtonElement && !peer.disabled && !peer.closest('[inert], [hidden]') &&
        peer.getClientRects().length) {
      peer.focus({ preventScroll: true });
    }
  });
}

export function ListPageButtons({
  page,
  pageCount,
  onPageChange,
  icons = false,
}: Pick<ListPagerProps, 'page' | 'pageCount' | 'onPageChange'> & {
  icons?: boolean;
}) {
  const { t } = useTranslation();
  if (pageCount <= 1) return null;

  return (
    <div className={icons ? 'list-pager-actions list-pager-actions-icons' : 'list-pager-actions'}>
      <button
        type="button"
        className="btn ghost list-page-btn"
        aria-label={icons ? t('common.previousPage') : undefined}
        disabled={page === 0}
        onClick={(event) => turnPage(event, onPageChange, page, -1)}
      >
        {icons ? <ChevronLeftIcon aria-hidden="true" /> : t('common.previousPage')}
      </button>
      <button
        type="button"
        className="btn ghost list-page-btn"
        aria-label={icons ? t('common.nextPage') : undefined}
        disabled={page >= pageCount - 1}
        onClick={(event) => turnPage(event, onPageChange, page, 1)}
      >
        {icons ? <ChevronLeftIcon className="list-page-next" aria-hidden="true" /> : t('common.nextPage')}
      </button>
    </div>
  );
}
