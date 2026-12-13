import { useState } from 'react';
import { pageWindow } from '@/components/ListPager';
import type { SortState } from './sort-cycle';

// Keep the WebKit table surface bounded to about two viewports on both clients.
const CONNECTION_PAGE_SIZE = 20;

export function useConnectionPage(total: number, view: string, query: string, sort: SortState<string> | null, rule?: string) {
  const [position, setPosition] = useState({ view, query, sort, rule, page: 0 });
  const sameList = position.view === view && position.query === query && position.sort === sort && position.rule === rule;
  // A new search starts on page one. Only a shrinking live feed can clamp
  // the current page. Resolve both before publishing rows or native controls.
  const slice = pageWindow(total, sameList ? position.page : 0, CONNECTION_PAGE_SIZE);
  const setPage = (page: number) => setPosition({ view, query, sort, rule, page });
  if (slice.page !== position.page) setPage(slice.page);
  return [slice, setPage] as const;
}
