import { convertFileSrc, isTauri } from '@tauri-apps/api/core';

export const ICON_PROXY_SCHEME = 'polaris-icon';

/** 缓存引用保持原样落盘。给 WebView 加载时让 Tauri 选择原生协议或本机映射。
 *  只转换路由前缀，避免再次编码远端地址。 */
export function iconProxySrc(url: string | undefined | null): string {
  if (!url) return '';
  const prefix = `${ICON_PROXY_SCHEME}://`;
  const route = url.startsWith(prefix) ? url.slice(prefix.length)
    : /^https?:\/\//i.test(url) ? `i/${encodeURIComponent(url)}` : '';
  if (!route) return url;
  return (isTauri() ? convertFileSrc('', ICON_PROXY_SCHEME) : prefix) + route;
}
