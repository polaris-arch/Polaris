import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import type { CustomAppPreset } from '@/contracts/types';
import { iconProxySrc } from '@/domain/icon-proxy';
import { api } from '@/ipc';
import { useScrollBatch } from '@/lib/use-scroll-batch';
import { cn } from '@/lib/utils';
import { AppIconImage } from './AppIcon';

type IconMethod = 'letter' | 'online' | 'url' | 'emoji';
type GalleryItem = { name: string; url: string };
const EMOJI_PALETTE = ['🌐', '📺', '🎬', '🎮', '💬', '🤖', '🛒', '🎵'];

/** 切换来源保留输入，仅把当前选项写入应用预设。 */
export function useAppIconDraft(name: string) {
  const [method, setMethod] = useState<IconMethod>('letter');
  const [online, setOnline] = useState('');
  const [url, setUrl] = useState('');
  const [emoji, setEmoji] = useState('');
  const remote = method === 'online' ? online : method === 'url' ? url.trim() : '';
  const fallback = method === 'emoji' ? emoji || EMOJI_PALETTE[0] : ([...name.trim()][0] || '?').toUpperCase();

  // 沿用桌面保存约定。缓存失败保留原址，日常列表只消费本地副本。
  async function cacheInto(preset: CustomAppPreset) {
    if (!remote) return;
    try {
      preset.iconUrl = await api.icon.cacheAppIcon(preset.id, remote);
    } catch {
      preset.iconUrl = remote;
    }
  }

  return {
    method, setMethod, online, setOnline, url, setUrl, setEmoji, fallback, remote, cacheInto,
    dirty: Boolean(online || url.trim() || emoji),
  };
}

interface Props {
  draft: ReturnType<typeof useAppIconDraft>;
  mobileTabs?: (items: { id: IconMethod; label: string }[], label: string) => ReactNode;
}

export function AppIconPicker({ draft, mobileTabs }: Props) {
  const { t } = useTranslation();
  const { method, setMethod, online, setOnline, url, setUrl, setEmoji, fallback, remote } = draft;
  const tabs: { id: IconMethod; label: string }[] = [
    { id: 'letter', label: t('appAdd.icoLetter') },
    { id: 'online', label: t('appAdd.icoOnline') },
    { id: 'url', label: 'URL' },
    { id: 'emoji', label: 'Emoji' },
  ];
  const mobile = Boolean(mobileTabs);
  const [query, setQuery] = useState('');
  const [galleries, setGalleries] = useState<GalleryItem[]>([]);
  const [status, setStatus] = useState<'idle' | 'loading' | 'ready' | 'error'>('idle');
  const [revision, setRevision] = useState(0);
  const methods = useRef<HTMLDivElement>(null);
  const focusUrl = useRef(false);

  const loadGalleries = useCallback(async (force = false) => {
    setStatus('loading');
    try {
      const items = force
        ? await api.ruleResources.refreshIconGalleries()
        : await api.ruleResources.fetchIconGalleries();
      setGalleries(items ?? []);
      setStatus('ready');
      // 刷新命令会清理浏览缓存，图片地址也需换代，避免 WebView 继续使用旧图。
      if (force) setRevision((n) => n + 1);
    } catch {
      setStatus('error');
    }
  }, []);

  useEffect(() => {
    if (method === 'online' && status === 'idle') void loadGalleries();
  }, [method, status, loadGalleries]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return q ? galleries.filter((g) => g.name.toLowerCase().includes(q)) : galleries;
  }, [galleries, query]);
  const batch = useScrollBatch(filtered.length, query);
  const suffix = revision ? `?r=${revision}` : '';
  const preview = /^https?:\/\//i.test(remote)
    ? iconProxySrc(remote) + (method === 'online' ? suffix : '') : '';
  const action = mobile ? 'm-form-btn' : 'btn ghost sm';
  const hint = mobile ? 'm-form-hint' : 'aad-hint';
  const label = t('appAdd.iconMethod');
  const search = (
    <input
      type="search"
      className={mobile ? 'm-form-input' : undefined}
      aria-label={t('appAdd.icoSearchPh')}
      value={query}
      onChange={(e) => setQuery(e.target.value)}
      placeholder={t('appAdd.icoSearchPh')}
    />
  );

  return (
    <div className={mobile ? 'm-form-row app-icon-field' : 'fld'}>
      <div className={mobile ? 'm-form-label' : 'fld-l'}>{t('appAdd.icon')}</div>
      <div className="aad-icon-row">
        <div className="aad-icon-preview" aria-hidden="true">
          <AppIconImage key={`${method}:${preview}`} src={preview} fallback={fallback} />
        </div>
        <div className="aad-icon-methods" ref={methods}>
          {mobileTabs ? mobileTabs(tabs, label) : (
            <div className="sub-tabs form-tabs" data-form-segments role="group" aria-label={label}>
              {tabs.map(({ id, label }) => (
                <button
                  key={id}
                  type="button"
                  className={method === id ? 'on' : undefined}
                  aria-pressed={method === id}
                  onClick={() => setMethod(id)}
                >
                  {label}
                </button>
              ))}
            </div>
          )}
          {method === 'letter' && <div className={hint}>{t('appAdd.letterHint')}</div>}
          {method === 'url' && (
            <input
              ref={(input) => {
                if (!input || !focusUrl.current) return;
                focusUrl.current = false;
                input.focus();
              }}
              className={mobile ? 'm-form-input mono' : 'input mono'}
              value={url}
              inputMode="url"
              dir="ltr"
              aria-label="URL"
              placeholder="https://…/icon.png"
              onChange={(e) => setUrl(e.target.value)}
            />
          )}
          {method === 'emoji' && (
            <div className="emoji-pal">
              {EMOJI_PALETTE.map((e) => (
                <button
                  key={e}
                  type="button"
                  className={mobile ? cn('m-form-btn', fallback === e && 'primary') : cn('emoji-opt', fallback === e && 'on')}
                  aria-pressed={fallback === e}
                  onClick={() => setEmoji(e)}
                >
                  {e}
                </button>
              ))}
            </div>
          )}
          {method === 'online' && (
            <div className="aad-ico-pane">
              <div style={{ display: 'flex', gap: 8 }}>
                {mobile ? search : (
                  <label className="input search-box" style={{ flex: 1, minWidth: 0 }}>
                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} style={{ width: 14 }} aria-hidden="true">
                      <circle cx="11" cy="11" r="7" /><path d="M20 20l-3-3" />
                    </svg>
                    {search}
                  </label>
                )}
                <button type="button" className={action} disabled={status === 'loading'} onClick={() => void loadGalleries(true)}>
                  {!mobile && <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} aria-hidden="true">
                    <path d="M20 12a8 8 0 10-2.3 5.7" /><path d="M20 6v6h-6" />
                  </svg>}
                  {t('common.refresh')}
                </button>
              </div>
              <div className="aad-ico-grid" onScroll={batch.onScroll}>
                {status === 'idle' || status === 'loading' ? (
                  <div className={hint}>{t('common.loading')}</div>
                ) : status === 'error' || !galleries.length ? (
                  <div className={hint}>
                    {t(status === 'error' ? 'appAdd.galleryError' : 'appAdd.galleryEmpty')}
                    <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8, marginTop: 8 }}>
                      {status === 'error' && (
                        <button
                          type="button"
                          className={action}
                          onClick={() => {
                            methods.current?.querySelector<HTMLButtonElement>('button[aria-pressed="true"]')?.focus({ preventScroll: true });
                            void loadGalleries();
                          }}
                        >
                          {t('appAdd.galleryRetry')}
                        </button>
                      )}
                      <button
                        type="button"
                        className={action}
                        onClick={() => {
                          focusUrl.current = true;
                          setMethod('url');
                        }}
                      >
                        {t('appAdd.galleryUseUrl')}
                      </button>
                    </div>
                  </div>
                ) : !filtered.length ? (
                  <div className={hint}>{t('appAdd.noMatchIcon')}</div>
                ) : (
                  <>
                    {filtered.slice(0, batch.count).map((g) => (
                      <button
                        key={g.url}
                        type="button"
                        className={cn('aad-ico-cell', online === g.url && 'on')}
                        data-tip={mobile ? undefined : g.name}
                        aria-label={g.name}
                        aria-pressed={online === g.url}
                        onClick={() => setOnline(g.url)}
                      >
                        <img
                          src={iconProxySrc(g.url) + suffix}
                          alt=""
                          onLoad={(e) => e.currentTarget.parentElement?.setAttribute('data-ico', 'ok')}
                          onError={(e) => e.currentTarget.parentElement?.setAttribute('data-ico', 'err')}
                        />
                      </button>
                    ))}
                    {filtered.length > batch.count && (
                      <div className={hint}>
                        {t('appAdd.galleryMore', { shown: batch.count, total: filtered.length })}
                      </div>
                    )}
                  </>
                )}
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
