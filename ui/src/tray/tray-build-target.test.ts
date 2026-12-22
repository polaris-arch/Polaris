import { existsSync } from 'node:fs';
import { afterEach, expect, it, vi } from 'vitest';

afterEach(() => {
  vi.unstubAllEnvs();
});

async function entryConfig(platform?: string, triple?: string) {
  vi.stubEnv('TAURI_ENV_PLATFORM', platform);
  vi.stubEnv('TAURI_ENV_TARGET_TRIPLE', triple);
  vi.resetModules();
  const { default: config } = await import('../../vite.config');
  return config.build;
}

it('omits the tray page only from the Linux Tauri build and cleans prior output', async () => {
  const linux = await entryConfig('linux', 'x86_64-unknown-linux-gnu');
  expect(Object.keys(linux?.rollupOptions?.input ?? {})).toEqual(['index', 'update-popup', 'mobile']);
  expect(linux?.emptyOutDir).toBe(true);
  expect(existsSync(new URL('../../public/tray.html', import.meta.url))).toBe(false);
});

it.each([
  [undefined, undefined], ['linux', undefined], ['linux', 'aarch64-linux-android'],
  ['windows', 'x86_64-pc-windows-msvc'], ['darwin', 'aarch64-apple-darwin'],
  ['android', 'aarch64-linux-android'], ['ios', 'aarch64-apple-ios'],
])('keeps the existing browser or other target entries (%s, %s)', async (platform, triple) => {
  const build = await entryConfig(platform, triple);
  expect(Object.keys(build?.rollupOptions?.input ?? {})).toEqual(['index', 'update-popup', 'tray', 'mobile']);
});
