/**
 * Android 17 及以上的局域网权限提醒。原生侧是 `MainActivity.kt` 的 `installLocalNetworkBridge`，
 * 五个字面量两侧逐字相同。授权与「知道了」都由原生判断和保存，本侧只照回执显示或隐藏。
 *
 * 由 web 侧来问：冷启动时原生先知道，页面还没有，推了会丢。回到前台时原生发事件叫本侧再问一次。
 */
export const LOCAL_NETWORK_BRIDGE = 'polarisLocalNetwork';

/** 「去设置」：打开系统里本应用的详情页。 */
export const LOCAL_NETWORK_SETTINGS = 'settings';

/** 「知道了」：以后不再显示，直到授权后又被撤销。 */
export const LOCAL_NETWORK_DISMISS = 'dismiss';

/** 回执：显示提醒。其余回执都是不显示。 */
export const LOCAL_NETWORK_SHOW = 'show';

export const LOCAL_NETWORK_EVENT = 'polaris-local-network';

interface LocalNetworkBridge {
  postMessage: (message: string) => void;
  onmessage: ((event: { data?: unknown }) => void) | null;
}

const bridge = () => Reflect.get(globalThis, LOCAL_NETWORK_BRIDGE) as LocalNetworkBridge | undefined;

/** 桥不在（桌面、浏览器、WebView < 88）时从不显示。 */
export function listenForLocalNetworkNotice(onChange: (show: boolean) => void): () => void {
  const target = bridge();
  if (target === undefined) return () => undefined;
  target.onmessage = (event) => onChange(event.data === LOCAL_NETWORK_SHOW);
  const ask = () => target.postMessage('ask');
  globalThis.addEventListener(LOCAL_NETWORK_EVENT, ask);
  ask();
  return () => {
    globalThis.removeEventListener(LOCAL_NETWORK_EVENT, ask);
    target.onmessage = null;
  };
}

/** 点了按钮后原生照常回执，提醒随之显示或隐藏。 */
export function sendLocalNetworkAction(action: typeof LOCAL_NETWORK_SETTINGS | typeof LOCAL_NETWORK_DISMISS): void {
  bridge()?.postMessage(action);
}
