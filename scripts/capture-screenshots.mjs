/**
 * capture-screenshots.mjs — 为 README 生成界面截图。
 *
 * # 为什么不截真 app
 *
 * 真 app 要先出安装包、装上、起核，而起核会碰系统代理/DNS —— 截图不值得付那个代价。
 * 前端是纯 React，`ipc-client.ts` 在非 Tauri 环境本就有 mock 回落，故直接用无头 Chrome 渲染
 * 构建产物即可。代价是数据全空，所以这里注入一份**桩数据**让界面呈现真实使用状态。
 *
 * # 桩注入点
 *
 * `isTauri()` 的判据是 `'__TAURI_INTERNALS__' in window`。页面脚本执行前塞一个同名对象，
 * 其 `invoke` 按命令名查表返回。表只覆盖「让界面有内容」所需的少数命令，其余返回 undefined
 * （与真实 mock 回落同语义，不会崩）。
 *
 * # 用法
 *
 *   node scripts/capture-screenshots.mjs            # 全部
 *   node scripts/capture-screenshots.mjs home nodes # 指定
 *
 * 临时截图默认落 `ui/test-results/readme-captures/<name>.png`（不入库）；可用
 * `POLARIS_SCREENSHOT_OUT` 指定目录。需要先 `cd ui && npx vite build`。
 */
import { createServer } from 'node:http';
import { readFile, mkdir, realpath, stat } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { extname, join, dirname, resolve, relative, isAbsolute } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const DIST = join(ROOT, 'ui/dist');
const OUT = process.env.POLARIS_SCREENSHOT_OUT ? resolve(process.env.POLARIS_SCREENSHOT_OUT) : join(ROOT, 'ui/test-results/readme-captures');
const PORT = 4731;

// playwright 是 `ui/` 的 devDep，本脚本在仓根跑 ⇒ ESM 解析不到。从 ui 的 node_modules 显式解析，
// 而不是把脚本挪进 ui/（它产出的是仓库文档资产，不属于前端构建）。
const require_ = createRequire(join(ROOT, 'ui/package.json'));


const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.json': 'application/json',
  '.woff2': 'font/woff2',
};

const CAPTURE_TIME = Date.now();
const DEMO_CONNECTIONS = [
  ['docs.example.com', 'direct', 'reference-docs', 6_024_520],
  ['media.example.net', '香港 · 01', 'media-library', 32_883_114],
  ['updates.example.org', 'direct', 'reference-docs', 2_335_904],
  ['cdn.example.net', '香港 · 01', 'media-library', 13_235_776],
].map(([host, outbound, ruleId, download], index) => ({
  id: `demo-${index}`, chains: [outbound], rule: 'domainSuffix', ruleId,
  metadata: { host, network: 'tcp', destinationPort: '443' },
  download, upload: Math.round(download / (20 + index * 4)),
  start: new Date(CAPTURE_TIME - (index + 1) * 12_000).toISOString(),
}));
const DEMO_AGGREGATE = {
  total: DEMO_CONNECTIONS.length, at: CAPTURE_TIME,
  hosts: DEMO_CONNECTIONS.map(row => ({
    name: row.metadata.host, count: 1, recent: false,
    flows: [{ outbound: row.chains[0], count: 1 }],
  })),
  outbounds: ['direct', '香港 · 01'].map(name => ({ name, count: 2 })),
};

/** 桩数据：只覆盖「让界面有内容」所需的命令。 */
const STUB = {
  config_get: {
    servers: [
      { id: 's1', name: '香港 · 01', protocol: 'vless', address: 'hk01.example.com', port: 443, uuid: '6ba7b810-9dad-11d1-80b4-00c04fd430c8', security: 'tls' },
      { id: 's2', name: '日本 · 东京', protocol: 'trojan', address: 'jp-tyo.example.com', port: 443, password: 'x' },
      { id: 's3', name: '新加坡 · 03', protocol: 'hysteria2', address: 'sg03.example.com', port: 443, password: 'x' },
      { id: 's4', name: '美国 · 洛杉矶', protocol: 'vless', address: 'us-lax.example.com', port: 443, uuid: '6ba7b810-9dad-11d1-80b4-00c04fd430c8', security: 'reality' },
    ],
    selectedServerId: 's1',
    proxyMode: 'smart',
    proxyModeType: 'tun',
    tunConfig: { mtu: 9000, autoRoute: true, strictRoute: false },
    customRules: [
      { id: 'reference-docs', type: 'domainSuffix', values: ['example.com', 'example.org'], action: 'direct', enabled: true },
      { id: 'media-library', type: 'domainSuffix', values: ['example.net'], action: 'proxy', enabled: true },
    ],
    appRules: [],
    autoStart: false,
    autoConnect: false,
    mixedPort: 7890,
    dnsConfig: { enableFakeIp: true },
    language: 'zh-CN',
    uiTheme: process.env.POLARIS_SCREENSHOT_THEME === 'light' ? 'light' : 'dark',
  },
  proxy_get_status: { running: true, actualServerId: 's1', mainGeneration: 1, startTime: Date.now() - 4_512_000 },
  server_identity_conflicts: { version: 'screenshot-fixture', groups: [] },
  unlock_get: {
    checkedAt: Date.now() - 4 * 60_000,
    egress: { ip: '203.0.113.24', region: 'HK' },
    results: {
      chatgpt: { status: 'ok', region: 'HK' }, claude: { status: 'restricted' },
      gemini: { status: 'ok', region: 'HK' }, netflix: { status: 'partial', region: 'HK' },
      disney: { status: 'ok', region: 'HK' }, spotify: { status: 'ok', region: 'HK' },
    },
  },
  config_get_privacy_mode: false,
  system_proxy_get_status: { enabled: false },
  stats_project_topology: DEMO_AGGREGATE,
  app_get_version: '1.0.0',
};

const labels = require_('./src/i18n/locales/zh-CN.json');
const SHOTS = [
  { name: 'home', content: '#s-home' },
  { name: 'nodes', nav: labels.sidebar.server, content: '#s-nodes', actions: true },
  { name: 'rules', nav: labels.sidebar.rules, content: '#s-rules' },
  { name: 'connections', nav: labels.sidebar.connections, content: '#s-connections' },
  { name: 'settings', nav: labels.sidebar.settings, content: '.screen[data-sec="general"]' },
  { name: 'mobile-home', mobile: true, content: '[data-home-card="unlock-detection"]' },
  { name: 'mobile-nodes', mobile: true, nav: labels.mobileNav.nodes, content: '.mn', actions: true },
  { name: 'mobile-rules', mobile: true, nav: labels.mobileNav.rules, content: '.mr-screen' },
];

export async function screenshotFile(dist, rawUrl) {
  // Decode before resolving; URL() would normalize away raw dot segments.
  const pathname = decodeURIComponent((rawUrl || '/').split('?')[0]);
  if (!pathname.startsWith('/') || pathname.includes('\\') || pathname.includes('\0') ||
      pathname.split('/').includes('..')) throw new Error('invalid asset path');
  const root = await realpath(dist);
  const inside = (path) => { const rel = relative(root, path); return rel !== '..' && !rel.startsWith(`..${process.platform === 'win32' ? '\\' : '/'}`) && !isAbsolute(rel); };
  let file = resolve(root, `.${pathname === '/' ? '/index.html' : pathname}`);
  if (!inside(file)) throw new Error('asset outside dist');
  try { file = await realpath(file); }
  catch (error) {
    if (error.code !== 'ENOENT') throw error;
    file = await realpath(join(root, 'index.html')); // SPA fallback still passes containment/type checks.
  }
  if (!inside(file) || !(await stat(file)).isFile()) throw new Error('invalid asset file');
  return file;
}

export function serve(dist = DIST, port = PORT) {
  return new Promise((ok, reject) => {
    const s = createServer(async (req, res) => {
      try {
        const file = await screenshotFile(dist, req.url);
        const buf = await readFile(file);
        res.writeHead(200, { 'content-type': MIME[extname(file)] ?? 'application/octet-stream' });
        res.end(buf);
      } catch {
        res.writeHead(404).end();
      }
    });
    s.once('error', reject);
    s.listen(port, '127.0.0.1', () => ok(s));
  });
}

const initScript = (stub, mobile) => `
  window.__TAURI_OS_PLUGIN_INTERNALS__ = { platform: ${JSON.stringify(mobile ? 'android' : 'linux')} };
  const demo = ${JSON.stringify(stub)};
  const events = new Map();
  const emit = (event, payload) => {
    const handler = events.get(event);
    if (handler !== undefined) window[handler]?.({ event, id: handler, payload });
  };
  window.__TAURI_INTERNALS__ = {
    invoke: async (cmd, args = {}) => {
      if (cmd === 'plugin:event|listen') {
        events.set(args.event, args.handler);
        return args.handler;
      }
      if (cmd === 'plugin:event|unlisten') { events.delete(args.event); return; }
      if (cmd === 'stats_subscribe') {
        setTimeout(() => {
          if (args.topic === 'detail') emit('event:connectionsDetail', ${JSON.stringify({
            generation: 1, sequence: 1, reset: true, connections: DEMO_CONNECTIONS, at: CAPTURE_TIME,
          })});
          if (args.topic === 'aggregate') emit('event:connectionsAggregate', {
            ...demo.stats_project_topology, mainGeneration: demo.proxy_get_status.mainGeneration,
          });
          if (args.topic === 'stats') {
            const rates = [118000, 408000, 332000, 960000, 624000, 328000, 542000, 980000, 545000, 428000, 189000, 311000];
            let totalUpload = 7810000, totalDownload = 68012000;
            for (let i = 0; i < rates.length; i++) {
              const downloadSpeed = rates[i], uploadSpeed = Math.round(downloadSpeed / (7 + i % 3));
              totalUpload += uploadSpeed;
              totalDownload += downloadSpeed;
              emit('event:statsUpdated', { uploadSpeed, downloadSpeed, totalUpload, totalDownload,
                activeConnections: 4, trafficSample: { generation: 1, monotonicMs: 60000 + i * 1000, reprime: i === 0 } });
            }
          }
        }, 0);
      }
      return { success: true, data: demo[cmd] };
    },
    transformCallback: (cb) => { const id = Math.random(); window[id] = cb; return id; },
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => Promise.resolve() };
`;

async function main() {
  const { chromium } = require_('@playwright/test');
  if (!existsSync(DIST)) {
    console.error(`缺 ${DIST} —— 先跑 \`cd ui && npx vite build\``);
    process.exit(2);
  }
  const want = process.argv.slice(2);
  const shots = want.length ? SHOTS.filter((s) => want.includes(s.name)) : SHOTS;
  await mkdir(OUT, { recursive: true });
  const server = await serve();
  const executablePath = process.env.POLARIS_TEST_CHROMIUM_PATH || '/usr/bin/google-chrome';
  const browser = await chromium.launch({ executablePath });
  const desktop = await browser.newPage({ viewport: { width: 1120, height: 680 }, deviceScaleFactor: 2 });
  const mobile = await browser.newPage({ viewport: { width: 390, height: 780 }, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  for (const page of [desktop, mobile]) {
    await page.addInitScript(initScript(STUB, page === mobile));
    await page.addInitScript(() => localStorage.setItem('polaris.language', 'zh-CN'));
  }

  let failed = 0;
  // 「截到了但都是同一屏」比空白更隐蔽：文件非空、尺寸正常，肉眼不看就发现不了。
  // 按内容哈希去重，撞了即红。
  const seen = new Map();
  for (const shot of shots) {
    const page = shot.mobile ? mobile : desktop;
    await page.goto(`http://127.0.0.1:${PORT}/${shot.mobile ? 'mobile.html' : ''}`, { waitUntil: 'networkidle' });
    if (shot.nav) {
      const nav = page.locator(shot.mobile ? '.m-nav' : '.side');
      await nav.getByRole('button', { name: shot.nav, exact: true }).click();
    }
    await page.locator(shot.content).first().waitFor({ state: 'visible' });
    if (shot.actions) {
      const launcher = page.locator('.floating-actions-trigger');
      await launcher.click();
      await page.locator('.floating-actions-panel[data-expanded="true"]').waitFor({ state: 'visible' });
    }
    await page.evaluate(() => document.fonts.ready);
    const file = join(OUT, `${shot.name}.png`);
    await page.screenshot({ path: file, animations: 'disabled' });
    // 空白页自曝：全白/全黑的 PNG 压缩后极小，比「截到了但没内容」更该当场发现。
    const { size } = await import('node:fs').then((m) => m.promises.stat(file));
    if (size < 12_000) {
      console.error(`  ✗ ${shot.name}.png 只有 ${size}B —— 多半是空白页`);
      failed++;
    } else {
      const { createHash } = await import('node:crypto');
      const hash = createHash('sha256').update(await readFile(file)).digest('hex').slice(0, 12);
      if (seen.has(hash)) {
        console.error(`  ✗ ${shot.name}.png 与 ${seen.get(hash)}.png 逐字节相同 —— 导航没生效，截的是同一屏`);
        failed++;
      } else {
        seen.set(hash, shot.name);
        console.log(`  ✓ ${shot.name}.png  ${(size / 1024).toFixed(0)}KB`);
      }
    }
  }

  await browser.close();
  server.close();
  if (failed) process.exit(1);
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) main();
