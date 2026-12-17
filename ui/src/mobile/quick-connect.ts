/**
 * 磁贴或小组件不能自己连上时会打开 App，由这里接过来，首页替用户按一次连接按钮。
 * 原生侧是 `MainActivity.kt` 的 `installQuickConnectBridge` 和 iOS 的 `QuickConnectBridge.swift`，三个字面量各处逐字相同。
 *
 * 由 web 侧来问而不是原生侧推：冷启动时原生先知道，页面还没有，推了会丢。
 */
import { create } from 'zustand';

export const QUICK_CONNECT_BRIDGE = 'polarisQuickConnect';

/** 回执：这次打开是为了连接。原生侧对同一次点击只回一次。 */
export const QUICK_CONNECT_START = 'connect';

/** App 已经开着时，原生侧用它叫本侧再来问一次。 */
export const QUICK_CONNECT_EVENT = 'polaris-quick-connect';

interface QuickConnectBridge {
  postMessage: (message: string) => void;
  onmessage: ((event: { data?: unknown }) => void) | null;
}

/** 等首页处理的连接请求。首页要等锁屏解开、状态和配置都读到，所以不能当场执行。 */
export const useQuickConnect = create<{ requested: boolean }>(() => ({ requested: false }));

/** 桥不在（桌面、浏览器、WebView < 88）时什么都不做，App 只是被打开。 */
export function listenForQuickConnect(onRequest: () => void): () => void {
  const bridge = Reflect.get(globalThis, QUICK_CONNECT_BRIDGE) as QuickConnectBridge | undefined;
  if (bridge === undefined) return () => undefined;
  bridge.onmessage = (event) => {
    if (event.data === QUICK_CONNECT_START) onRequest();
  };
  const ask = () => bridge.postMessage('ask');
  globalThis.addEventListener(QUICK_CONNECT_EVENT, ask);
  ask();
  return () => {
    globalThis.removeEventListener(QUICK_CONNECT_EVENT, ask);
    bridge.onmessage = null;
  };
}
