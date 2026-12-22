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

it.each([
  ['linux', 'x86_64-unknown-linux-gnu'],
  ['android', 'aarch64-linux-android'],
  ['androideabi', 'armv7-linux-androideabi'],
  ['android', 'i686-linux-android'],
  ['android', 'x86_64-linux-android'],
  ['ios', 'aarch64-apple-ios'],
  ['ios', 'aarch64-apple-ios-sim'],
  ['ios', 'x86_64-apple-ios'],
])('omits only the tray page and cleans prior output for a matching Tauri target (%s, %s)', async (platform, triple) => {
  const build = await entryConfig(platform, triple);
  expect(Object.keys(build?.rollupOptions?.input ?? {})).toEqual(['index', 'update-popup', 'mobile']);
  expect(build?.emptyOutDir).toBe(true);
  expect(existsSync(new URL('../../public/tray.html', import.meta.url))).toBe(false);
});

it.each([
  [undefined, undefined], ['linux', undefined], ['linux', 'aarch64-linux-android'],
  ['windows', 'x86_64-pc-windows-msvc'], ['darwin', 'aarch64-apple-darwin'],
  ['linux', 'armv7-linux-androideabi'], ['android', undefined], ['ios', undefined], [undefined, 'aarch64-apple-ios'],
  ['darwin', 'aarch64-apple-ios'], ['ios', 'aarch64-apple-darwin'],
  ['android', 'armv7-linux-androideabi'], ['androideabi', 'aarch64-linux-android'],
])('keeps the existing browser or other target entries (%s, %s)', async (platform, triple) => {
  const build = await entryConfig(platform, triple);
  expect(Object.keys(build?.rollupOptions?.input ?? {})).toEqual(['index', 'update-popup', 'tray', 'mobile']);
});
