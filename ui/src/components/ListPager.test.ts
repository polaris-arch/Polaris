import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { ListPageButtons, ListPager, pageWindow } from './ListPager';

vi.mock('react-i18next', () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

describe('pageWindow', () => {
  it('空结果保持一个零长度页面', () => {
    expect(pageWindow(0, 99, 50)).toEqual({ page: 0, pageCount: 1, start: 0, end: 0 });
  });

  it('分页只投影视窗，不丢掉末页余数', () => {
    expect(pageWindow(121, 1, 50)).toEqual({ page: 1, pageCount: 3, start: 50, end: 100 });
    expect(pageWindow(121, 2, 50)).toEqual({ page: 2, pageCount: 3, start: 100, end: 121 });
  });

  it('末端分页在跨页时保留最近一整页，历史页不重不漏', () => {
    expect(pageWindow(41, 2, 20, 'end')).toEqual({ page: 2, pageCount: 3, start: 21, end: 41 });
    expect(pageWindow(41, 1, 20, 'end')).toEqual({ page: 1, pageCount: 3, start: 1, end: 21 });
    expect(pageWindow(41, 0, 20, 'end')).toEqual({ page: 0, pageCount: 3, start: 0, end: 1 });
  });

  it('页码越界时夹取到仍存在的页面', () => {
    expect(pageWindow(121, -3, 50).page).toBe(0);
    expect(pageWindow(121, 30, 50).page).toBe(2);
  });

  it('拒绝无效页面容量', () => {
    expect(() => pageWindow(10, 0, 0)).toThrow(RangeError);
    expect(() => pageWindow(10, 0, 2.5)).toThrow(RangeError);
  });
});


describe('ListPager controls', () => {
  const onPageChange = vi.fn();

  it('can leave the live range in the footer without duplicated controls', () => {
    const props = { ...pageWindow(26, 1, 20), total: 26, onPageChange };
    expect(renderToStaticMarkup(createElement(ListPager, props))).toContain('<button');
    const status = renderToStaticMarkup(createElement(ListPager, { ...props, controls: false }));
    expect(status).toContain('aria-live="polite"');
    expect(status).not.toContain('<button');
  });

  it('labels both icon actions, disables the boundary, and omits single-page controls', () => {
    const last = renderToStaticMarkup(createElement(ListPageButtons, {
      ...pageWindow(26, 1, 20), icons: true, onPageChange,
    }));
    expect(last).toContain('aria-label="common.previousPage"');
    expect(last).toContain('aria-label="common.nextPage" disabled');
    expect(last).toContain('<svg');
    expect(renderToStaticMarkup(createElement(ListPageButtons, {
      ...pageWindow(3, 0, 20), icons: true, onPageChange,
    }))).toBe('');
  });
});
