import { expect, test } from '@playwright/test';
import { LANGUAGE_STORAGE_KEY } from '../src/domain/language';
import enUS from '../src/i18n/locales/en-US.json' with { type: 'json' };

const url = '/harness.html?mesh-inbound-fixture=1';
const savedPolicy = (page: import('@playwright/test').Page, identity = 'mesh-ingress-ts') => page.evaluate((key) => {
  const raw = window.sessionStorage.getItem('polaris-harness-mesh-inbound');
  if (!raw) return null;
  const config = JSON.parse(raw) as { servers: Array<{ id: string; name: string; meshInboundPolicy?: unknown }> };
  return config.servers.find((server) => server.id === key || server.name === key)?.meshInboundPolicy ?? null;
}, identity);
const routing = async (page: import('@playwright/test').Page) => {
  await expect(page.locator('#ts-settings-form-tab-routing')).toBeVisible();
  await page.locator('#ts-settings-form-tab-routing').click();
  await expect(page.locator('#ts-mesh-inbound-mode')).toBeVisible();
  await expect(page.getByText('System Access Mode (Kernel Interface)', { exact: true })).toHaveCount(0);
  await expect(page.getByRole('switch', { name: enUS.meshInbound.lanForward })).toHaveCount(0);
};
const mode = async (page: import('@playwright/test').Page, value: 'legacy' | 'block' | 'allowlist') => {
  await page.locator('#ts-mesh-inbound-mode').click();
  await page.getByRole('option', { name: enUS.meshInbound[value], exact: true }).click();
};
const save = async (page: import('@playwright/test').Page) => {
  await page.getByRole('button', { name: enUS.common.save, exact: true }).click();
};

test('real Tailscale form saves, reopens, edits and removes ingress policy', async ({ page }) => {
  const pageErrors: string[] = [];
  page.on('pageerror', error => pageErrors.push(error.message));
  await page.addInitScript(({ key }) => window.localStorage.setItem(key, 'en-US'), { key: LANGUAGE_STORAGE_KEY });
  await page.goto(url);
  await routing(page);
  const presence = await page.evaluate(async () => {
    const internals = (window as unknown as {
      __TAURI_INTERNALS__: {
        invoke: (command: string, args: Record<string, unknown>) => Promise<unknown>;
      };
    }).__TAURI_INTERNALS__;
    const serverIds = ['mesh-ingress-ts', 'mesh-no-state', 'mesh-ingress-ts'];
    return Promise.all([
      internals.invoke('tailscale_state_exists', { serverIds }),
      internals.invoke('tailscale_state_exists', { serverIds, cachedSessionOnly: false }),
      internals.invoke('tailscale_state_exists', { serverIds, cachedSessionOnly: true }),
      internals.invoke('tailscale_state_exists', { serverIds: [], cachedSessionOnly: true }),
    ]);
  });
  const absent = { 'mesh-ingress-ts': false, 'mesh-no-state': false };
  expect(presence).toEqual([absent, absent, absent, {}]);
  await expect(page.locator('#ts-mesh-inbound-mode')).toContainText(enUS.meshInbound.legacy);
  await mode(page, 'allowlist');
  await page.getByRole('button', { name: enUS.meshInbound.add, exact: true }).click();
  await page.locator('#ts-mesh-source-0').fill('10.77.0.2/32');
  await expect(page.locator('#ts-mesh-ports-0')).toHaveValue('1-65535');
  await expect(page.locator('#ts-mesh-network-0')).toContainText('TCP + UDP');
  await page.locator('#ts-mesh-ports-0').fill('8080');
  await save(page);
  await expect.poll(() => savedPolicy(page)).toEqual({
    mode: 'allowlist',
    rules: [{ sourceCidrs: ['10.77.0.2/32'], network: 'both', ports: ['8080'], target: 'local' }],
  });

  await page.reload();
  await routing(page);
  await expect(page.locator('#ts-mesh-source-0')).toHaveValue('10.77.0.2/32');
  await expect(page.locator('#ts-mesh-ports-0')).toHaveValue('8080');
  await mode(page, 'block');
  await save(page);
  await expect.poll(() => savedPolicy(page)).toEqual({ mode: 'block' });

  await page.reload();
  await routing(page);
  await mode(page, 'legacy'); // remove the field rather than writing a permissive object
  await save(page);
  await expect.poll(() => savedPolicy(page)).toBeNull();
  expect(pageErrors).toEqual([]);
});

test('WireGuard local services keep explicit IPv4 and IPv6 LAN destinations when forwarding is off', async ({ page }) => {
  await page.addInitScript(({ key }) => window.localStorage.setItem(key, 'en-US'), { key: LANGUAGE_STORAGE_KEY });
  const switcher = page.getByRole('switch', { name: enUS.meshInbound.lanForward });
  const destinations = page.locator('#wg-mesh-lan-cidrs');
  const route = () => page.locator('#wg-form-tab-routing').click();
  const targetCidrs = ['192.168.1.23/32', 'fd12::23/128'];
  const name = 'WireGuard ingress test';

  await page.goto('/harness.html?mesh-inbound-fixture=wg');
  await page.locator('#wg-name').fill(name);
  await page.locator('#nd-f-address').fill('203.0.113.7');
  await page.locator('#nd-f-privateKey').fill('synthetic-private');
  await page.locator('#nd-f-localAddress').fill('10.0.0.2/32');
  await page.locator('#nd-f-peerPublicKey').fill('synthetic-public');
  await route();
  await expect(switcher).toHaveAttribute('aria-checked', 'false');
  await expect(destinations).toHaveCount(0);
  await switcher.click();
  await destinations.fill('::/0');
  // The standalone harness uses the app's console toast adapter.
  await Promise.all([
    page.waitForEvent('console', (message) => message.text().includes(enUS.meshInbound.lanForwardInvalid)),
    save(page),
  ]);
  expect(await savedPolicy(page, name)).toBeNull();
  await destinations.fill(targetCidrs[0]);
  await destinations.press('End');
  await destinations.pressSequentially(', ' + targetCidrs[1]);
  await expect(destinations).toHaveValue(targetCidrs.join(', '));
  await save(page);
  await expect.poll(() => savedPolicy(page, name)).toEqual({ mode: 'services', forward: true, targetCidrs });

  await page.reload();
  await route();
  await expect(switcher).toHaveAttribute('aria-checked', 'true');
  await switcher.click();
  await expect(destinations).toHaveCount(0);
  await save(page);
  await expect.poll(() => savedPolicy(page, name)).toEqual({ mode: 'services', forward: false, targetCidrs });

  await page.reload();
  await route();
  await expect(switcher).toHaveAttribute('aria-checked', 'false');
  await switcher.click();
  await expect(destinations).toHaveValue(targetCidrs.join(','));
});
