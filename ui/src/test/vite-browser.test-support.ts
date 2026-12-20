import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { chromium, type Browser } from '@playwright/test';
import { createServer, type Plugin, type ViteDevServer } from 'vite';
import { afterAll, beforeAll } from 'vitest';

export function setupViteBrowser(
  cachePrefix: string,
  root: string,
  plugin: Plugin,
  ready: (browser: Browser, origin: string) => void,
): void {
  let cacheDir: string | undefined;
  let server: ViteDevServer | undefined;
  let browser: Browser | undefined;
  let setup: Promise<void> | undefined;

  const start = async () => {
    cacheDir = await mkdtemp(path.join(tmpdir(), cachePrefix));
    server = await createServer({ root, cacheDir, server: { host: '127.0.0.1', port: 0, watch: null }, plugins: [plugin] });
    await server.listen();
    const address = server.httpServer!.address();
    if (!address || typeof address !== 'object') throw new Error('Vite did not bind');
    browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH });
    ready(browser, `http://127.0.0.1:${address.port}`);
  };
  beforeAll(() => (setup = start()), 30_000);

  afterAll(async () => {
    // Vitest reports setup failures, but timing out beforeAll does not cancel it.
    await setup?.catch(() => undefined);
    try {
      await browser?.close();
    } finally {
      try {
        // Vite can start bundling dependencies while close() waits for the scan.
        const optimizer = server?.environments.client?.depsOptimizer;
        await optimizer?.scanProcessing?.catch(() => undefined);
        await Promise.allSettled(Object.values(optimizer?.metadata.discovered ?? {}).map(({ processing }) => processing));
        await server?.close();
      } finally {
        if (cacheDir) await rm(cacheDir, { recursive: true, force: true });
      }
    }
  }, 30_000);
}
