import { useState } from 'react';
import { brandIcon } from '@/components/brand-icons';
import type { AppPreset } from '@/domain/app-rules-preset';
import { ICON_PROXY_SCHEME, iconProxySrc } from '@/domain/icon-proxy';

/** 图片失败只影响这次加载。切回同一地址时重新预览。 */
export function AppIconImage({ src, fallback }: { src: string; fallback: string }) {
  const [failed, setFailed] = useState(false);
  return src && !failed
    ? <img className="app-ico-img" src={src} alt="" onError={() => setFailed(true)} />
    : <span className="ico-fb">{fallback}</span>;
}

/** 应用列表只用随包图标和缓存副本。未缓存或读不到时用 Emoji 或首字母，不请求远端。 */
export function AppIcon({
  preset, className = 'app-ico', rootRef, rootHandlers,
}: {
  preset: Pick<AppPreset, 'id' | 'emoji' | 'iconUrl'>;
  className?: string;
  /** 桌面的悬停详情只由图标触发。 */
  rootRef?: React.Ref<HTMLSpanElement>;
  rootHandlers?: React.HTMLAttributes<HTMLSpanElement>;
}) {
  const brand = brandIcon(preset.id);
  const src = preset.iconUrl?.startsWith(`${ICON_PROXY_SCHEME}://c/`) ? iconProxySrc(preset.iconUrl) : '';
  return (
    <span ref={rootRef} className={brand ? `${className} brand` : className} {...rootHandlers}>
      {brand ?? <AppIconImage key={src} src={src} fallback={preset.emoji || preset.id.charAt(0).toUpperCase()} />}
    </span>
  );
}
