/**
 * package(all) → reusable CI 的矩阵入口契约。
 *
 * GitHub workflow_call 会继承外层 workflow_dispatch 的 event_name/payload。package.yml 的输入叫
 * `platform`，没有 ci.yml 自身手动入口的 `os`；因此 package(all) 调 CI 时
 * `github.event.inputs.os === ''`。空串若只经过 `!= 'all'` 判定，会被误当成具体平台并生成 `[""]`，
 * 最终是 `runs-on: ""` / labels=[] 的永久 pending job（run 32357370395 的真实失败形态）。
 */

import { describe, expect, it, onTestFinished } from 'vitest';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFile, spawnSync } from 'node:child_process';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { runInNewContext } from 'node:vm';

const REPO_ROOT = fileURLToPath(new URL('../../..', import.meta.url));

function workflow(name: string): string {
  return readFileSync(join(REPO_ROOT, '.github/workflows', name), 'utf8');
}

function workflowConcurrency(source: string, caller: string, eventName = 'workflow_dispatch',
  ref = 'refs/heads/collab/contract', preserve = false, runId = 1,
  selection: { platform?: string; platforms?: string; pullRequestNumber?: number;
    mergeGroupHead?: string; eventPreserveRun?: boolean } = {}) {
  const match = source.match(/^  group: (.+)\n  cancel-in-progress: \$\{\{ (.+) \}\}$/m);
  expect(match, 'workflow concurrency must be executable').not.toBeNull();
  const context = {
    github: { workflow: caller, event_name: eventName, ref, run_id: runId,
      event: { inputs: { preserve_run: preserve || selection.eventPreserveRun ? 'true' : 'false' },
        pull_request: { number: selection.pullRequestNumber }, merge_group: { head_sha: selection.mergeGroupHead } } },
    inputs: { preserve_run: preserve, platform: selection.platform ?? '', platforms: selection.platforms ?? '' },
    startsWith: (value: string, prefix: string) => value.startsWith(prefix),
    format: (value: string, argument: number) => value.replace('{0}', String(argument)),
  };
  return { group: match![1].replace(/\$\{\{ (.+?) \}\}/g,
    (_text, expression: string) => String(runInNewContext(expression, context))),
  cancels: runInNewContext(match![2], context) };
}

/**
 * 取出 `jobs:` 下某个 job 的整段文本（含其注释），从 `\n  <name>:\n` 到下一个同缩进 job 键为止。
 *
 * 为什么必须按 job 切片、而不是对整个文件 `toContain`：判据是「这套 allowlist 挂在**哪个** job 上」。
 * 2026-09-04 打包腿与质量门改并行，两门的 allowlist 从 `package` 搬到了发布写入腿；如果断言只看
 * 全文，搬家前后同样通过——门在，但对「挂错 job」这件事完全没有牙。
 */
function jobBlock(src: string, name: string): string {
  const start = src.indexOf(`\n  ${name}:\n`);
  if (start < 0) throw new Error(`package.yml 里找不到 job '${name}' —— 取材面塌了，本门此刻没有判据`);
  const rest = src.slice(start + 1);
  const next = rest.slice(1).search(/\n {2}[a-z][a-z0-9_-]*:\n/);
  return next < 0 ? rest : rest.slice(0, next + 1);
}

/** 取出 job 内一个具名 step，避免跨 step 的同名环境变量让接线断言假绿。 */
function stepBlock(src: string, name: string): string {
  const start = src.indexOf(`\n      - name: ${name}\n`);
  if (start < 0) throw new Error(`job 里找不到 step '${name}' —— 取材面塌了，本门此刻没有判据`);
  const rest = src.slice(start + 1);
  const next = rest.slice(1).search(/\n {6}- (?:name:|uses:)/);
  return next < 0 ? rest : rest.slice(0, next + 1);
}

/**
 * 剥掉整行注释，只留 job 的可执行部分。
 *
 * 为什么必须剥：本文件的判据字符串（`needs.package.result == 'success'` 等）在同一段 YAML 的
 * **解释性注释里也逐字出现**。不剥注释就是「判据被自己污染」——把 `if:` 里的那条判据整行删掉，
 * 断言仍然从注释里读到同一串字而通过。2026-09-04 的变异实测确实出现过这个假绿。
 */
function executable(block: string): string {
  return block
    .split('\n')
    .filter((line) => !/^\s*#/.test(line))
    .join('\n');
}

/** job 级 `if: >-` 折叠块压成一行；喂进来的必须是 `executable()` 剥过注释的 job 块。 */
function foldedJobIf(job: string, name: string): string {
  const match = /^ {4}if: >-\n((?: {6}.*\n)+)/m.exec(job);
  if (!match) throw new Error(`job '${name}' 没有折叠形态的 job 级 if —— 取材面塌了，本门此刻没有判据`);
  return match[1].split('\n').map((line) => line.trim()).filter(Boolean).join(' ');
}

/** 矩阵 job 的 `os: >-` 表达式（去掉 `${{ }}` 外壳、压成一行）。 */
function matrixOsExpression(job: string, name: string): string {
  const match = /^ {8}os: >-\n((?: {10}.*\n)+)/m.exec(job);
  if (!match) throw new Error(`job '${name}' 没有 \`os: >-\` 矩阵表达式 —— 取材面塌了，本门此刻没有判据`);
  const flat = match[1].split('\n').map((line) => line.trim()).filter(Boolean).join(' ');
  const inner = /^\$\{\{ (.+) \}\}$/.exec(flat);
  if (!inner) throw new Error(`job '${name}' 的矩阵表达式不是单个 \${{ }} —— 求值器喂不进去`);
  return inner[1];
}

/**
 * 用 JS 求值一条 Actions 表达式。两者在这里用到的子集上同构（`==` / `!=` / `&&` / `||` / `!`，
 * 且 `&&` / `||` 都返回操作数本身），只差一处：Actions 把**缺失的属性**当 null 并在比较时
 * 强转成 `''`，JS 里它是 undefined 且 `undefined != ''` 为真。故调用方对「没有这个输入」
 * 一律显式传 `''`，那正是 Actions 那一侧比较时看到的值。
 */
function evaluateActions(expression: string, github: { event_name: string; ref: string; os: string }): unknown {
  return runInNewContext(expression, {
    github: { event_name: github.event_name, ref: github.ref, event: { inputs: { os: github.os } } },
    fromJSON: (text: string) => JSON.parse(text),
    format: (template: string, value: string) => template.replace('{0}', value),
  });
}

/** 本仓 ci.yml 会遇到的全部入口（`os` 列：没有该输入的事件按 Actions 语义记作 ''）。 */
const CI_ENTRIES = [
  { label: 'push polaris-main', event_name: 'push', ref: 'refs/heads/polaris-main', os: '' },
  { label: 'push dev', event_name: 'push', ref: 'refs/heads/dev', os: '' },
  { label: 'push work branch', event_name: 'push', ref: 'refs/heads/work/ci-task-branch-validation-20261108', os: '' },
  { label: 'pull_request', event_name: 'pull_request', ref: 'refs/pull/7/merge', os: '' },
  { label: 'merge_group', event_name: 'merge_group', ref: 'refs/heads/gh-readonly-queue/polaris-main/pr-7', os: '' },
  { label: 'package.yml 手动 dispatch 经 workflow_call（payload 无 os）', event_name: 'workflow_dispatch', ref: 'refs/heads/polaris-main', os: '' },
  { label: 'ci dispatch os=all', event_name: 'workflow_dispatch', ref: 'refs/heads/polaris-main', os: 'all' },
  { label: 'ci dispatch os=ubuntu-22.04', event_name: 'workflow_dispatch', ref: 'refs/heads/polaris-main', os: 'ubuntu-22.04' },
  { label: 'ci dispatch os=windows-2025', event_name: 'workflow_dispatch', ref: 'refs/heads/polaris-main', os: 'windows-2025' },
  { label: 'ci dispatch os=macos-26', event_name: 'workflow_dispatch', ref: 'refs/heads/polaris-main', os: 'macos-26' },
] as const;

/**
 * 「四处远端 digest 裁判」那组用例的两个限时。
 *
 * 每条用例真起一个 bash，里面再起 1–3 次 `gh api`（打本机回环上的夹具），脚本自己的重试 sleep 已被
 * 桩掉。本机空载实测单条 90–650ms。此前子进程限时 3500ms + SIGKILL：远端 runner 上整套 vitest
 * 并行跑时（三百多个测试文件抢 4 个核，gh 是个冷启动的 Go 二进制）偶发超过它，子进程被杀、
 * `status` 为 null，用例红 —— 红的是机器负载，不是被测脚本。
 *
 * 20s 约为本机最慢实测的 30 倍：负载抖动撞不到；真挂住（gh 等不到回环夹具的响应）仍会在 20s
 * 被 SIGKILL 并以 status=null 判红，不会无限等。限时保留、只是不再贴着正常耗时。
 * 用例自身的限时必须**大于**子进程限时：vitest 默认 5000ms，若它先到，报出来的是一句没有
 * stdout / stderr 的 `Test timed out`，子进程到底卡在哪就看不到了。
 */
const DIGEST_GUARD_CHILD_TIMEOUT_MS = 20_000;
const DIGEST_GUARD_TEST_TIMEOUT_MS = 30_000;

describe('package 全平台前置 CI 的矩阵输入', () => {
  it('空 os 必须回到完整矩阵，只有显式非 all 的 os 才能走单平台', () => {
    const ci = workflow('ci.yml');

    const lint = matrixOsExpression(executable(jobBlock(ci, 'lint')), 'lint');
    const test = matrixOsExpression(executable(jobBlock(ci, 'test')), 'test');
    expect(test, 'lint 与 test 两个矩阵 job 的 os 表达式不再逐字相同 —— 同一事件下两边跑的平台分家了').toBe(lint);
    const all = ['ubuntu-22.04', 'windows-2025', 'macos-26'];
    const expected: Record<(typeof CI_ENTRIES)[number]['label'], string[]> = {
      'push polaris-main': ['ubuntu-22.04'],
      'push dev': ['ubuntu-22.04'],
      'push work branch': all,
      pull_request: all,
      merge_group: all,
      // run 32357370395 的真实失败形态：这一格若算出 [""]，job 永久 pending。
      'package.yml 手动 dispatch 经 workflow_call（payload 无 os）': all,
      'ci dispatch os=all': all,
      'ci dispatch os=ubuntu-22.04': ['ubuntu-22.04'],
      'ci dispatch os=windows-2025': ['windows-2025'],
      'ci dispatch os=macos-26': ['macos-26'],
    };
    for (const entry of CI_ENTRIES) {
      expect(evaluateActions(lint, entry), entry.label).toEqual(expected[entry.label]);
    }
  });

  it('独立门与 Package 复用门必须按调用方隔离并发组，不能互相取消制造假红', () => {
    for (const name of ['ci.yml', 'ui.yml']) {
      // CI 的手动运行可被同组新运行取消；UI 只随调用方取消。
      const manual = name === 'ci.yml';
      const source = workflow(name);
      const direct = workflowConcurrency(source, name);
      const called = workflowConcurrency(source, 'Package');
      expect(direct.cancels).toBe(manual);
      expect(called.cancels).toBe(manual);
      expect(direct.group).not.toBe(called.group);
      expect(called.group === workflowConcurrency(source, 'Package', undefined, undefined, false, 2).group).toBe(manual);
      const fixed = workflowConcurrency(source, 'Package', undefined, undefined, true, 1);
      expect(fixed.cancels).toBe(false);
      expect(fixed.group === called.group).toBe(!manual);
      expect(fixed.group).not.toBe(workflowConcurrency(source, 'Package', undefined, undefined, true, 2).group);
      for (const event of ['push', 'pull_request']) {
        const automatic = workflowConcurrency(source, 'Package', event);
        expect(automatic.cancels).toBe(true);
        expect(automatic.group).toBe(workflowConcurrency(source, 'Package', event, undefined, false, 2).group);
        expect(automatic.group).not.toBe(workflowConcurrency(source, name, event).group);
      }
    }
  });

  it('标签直接打包，草稿只依赖完整的桌面构建，公开还需 Android 产物', () => {
    const pkg = workflow('package.yml');
    const pkgJob = executable(jobBlock(pkg, 'package'));
    expect(pkgJob).toContain('needs: setup');
    expect(pkgJob).toContain("needs.setup.result == 'success'");
    // 状态函数必须是 `!cancelled()`：`always()` 恒真，run 被取消时在途打包腿不会停，
    // 旧提交的四条腿会把并发组占到跑完（Release Risk run 37638779024 实证，见 package.yml 注释）。
    const condition = foldedJobIf(pkgJob, 'package');
    for (const cancelled of [false, true]) {
      for (const setup of ['success', 'failure', 'cancelled', 'skipped']) {
        const context = { needs: { setup: { result: setup } }, cancelled: () => cancelled };
        const expected = !cancelled && setup === 'success';
        expect(runInNewContext(condition, context), JSON.stringify({ cancelled, setup })).toBe(expected);
      }
    }
    expect(pkgJob).not.toMatch(/needs\.(ci|ui)\./);
    expect(pkg).not.toMatch(/^  (ci|ui):/m);
    expect(executable(jobBlock(pkg, 'windows_system'))).toContain("inputs.windows_system_candidate != ''");
    const desktop = executable(jobBlock(pkg, 'release_desktop'));
    expect(desktop).toContain('needs: [setup, package]');
    expect(desktop).toContain("needs.package.result == 'success'");
    expect(desktop).toContain("needs.setup.outputs.full == 'true'");
    const signing = executable(jobBlock(workflow('android.yml'), 'release-apk'));
    const draft = jobBlock(pkg, 'release_desktop').match(/^    name: (.+)$/m)![1];
    expect(signing).toContain('select(.name == "' + draft + '")');
    const android = executable(jobBlock(pkg, 'android_release'));
    expect(android).toContain('needs: setup');
    expect(android).toContain("startsWith(github.ref, 'refs/tags/v') && needs.setup.outputs.full == 'true'");
    expect(executable(jobBlock(pkg, 'release'))).toContain('needs: [release_desktop, android_release]');
  });

  it('真实 setup 前置只接受同 candidate', () => {
    const resolve = stepBlock(jobBlock(workflow('package.yml'), 'setup'), 'Resolve platform matrix');
    expect(resolve).toContain('EXPECTED_CANDIDATE: ${{ github.event.pull_request.head.sha || github.sha }}');
    expect(resolve).toContain('CORE_CANDIDATE: ${{ inputs.core_candidate || github.event.pull_request.head.sha || github.sha }}');
    expect(resolve).toContain("SYSTEM_CANDIDATE: ${{ inputs.windows_system_candidate || '' }}");
    const runAt = resolve.indexOf('\n        run: |\n');
    const matrixAt = resolve.indexOf('\n          all=', runAt);
    expect(runAt).toBeGreaterThan(0);
    expect(matrixAt).toBeGreaterThan(runAt);
    // Only the actual identity prelude runs: no matrix tools, producers or workflow jobs.
    const script = resolve.slice(runAt + '\n        run: |\n'.length, matrixAt)
      .split('\n').map((line) => line.slice(10)).join('\n');
    const candidate = 'a'.repeat(40);
    const base = {
      CORE_CANDIDATE: candidate, EXPECTED_CANDIDATE: candidate, SYSTEM_CANDIDATE: '',
    };
    const cases: [string, Record<string, string>, number][] = [
      ['exact candidate', {}, 0],
      ['different candidate', { CORE_CANDIDATE: 'b'.repeat(40) }, 1],
      ['malformed candidate', { CORE_CANDIDATE: 'not-a-commit' }, 1],
    ];
    for (const [name, changed, status] of cases) {
      const result = spawnSync('bash', ['-c', script], { env: { ...process.env, ...base, ...changed }, encoding: 'utf8' });
      expect(result.status, `${name}: ${result.stderr}`).toBe(status);
    }
    const system = {
      ...base, SYSTEM_CANDIDATE: candidate, GITHUB_SHA: candidate,
      GITHUB_EVENT_NAME: 'workflow_dispatch', GITHUB_REPOSITORY: 'polaris-arch/Polaris',
      GITHUB_REF: 'refs/heads/polaris-main', PLATFORM: 'all', PLATFORMS_JSON: '',
      LIGHT_BUILD: 'false',
    };
    const systemCases: [string, Record<string, string>, number][] = [
      ['SYSTEM exact candidate', {}, 0],
      ['SYSTEM wrong SHA', { SYSTEM_CANDIDATE: 'b'.repeat(40) }, 1],
      ['SYSTEM malformed SHA', { SYSTEM_CANDIDATE: 'not-a-commit' }, 1],
      ['SYSTEM push', { GITHUB_EVENT_NAME: 'push' }, 1],
      ['SYSTEM other repository', { GITHUB_REPOSITORY: 'other/repo' }, 1],
      ['SYSTEM dev branch', { GITHUB_REF: 'refs/heads/dev' }, 1],
      ['SYSTEM tag', { GITHUB_REF: 'refs/tags/v1.0.0' }, 1],
      ['SYSTEM narrowed platform', { PLATFORM: 'windows' }, 1],
      ['SYSTEM custom matrix', { PLATFORMS_JSON: '["windows"]' }, 1],
      ['SYSTEM light build', { LIGHT_BUILD: 'true' }, 1],
    ];
    for (const [name, changed, status] of systemCases) {
      const result = spawnSync('bash', ['-c', script], { env: { ...process.env, ...system, ...changed }, encoding: 'utf8' });
      expect(result.status, `${name}: ${result.stderr}`).toBe(status);
    }
  });

  it('Package 并发组按调用方、ref 与平台选择隔离，手动 tip 可被同组新运行取消', () => {
    const packageSource = workflow('package.yml');
    const packageGroup = (selection: Parameters<typeof workflowConcurrency>[6] = {},
      caller = 'Package', ref = 'refs/heads/collab/contract', preserve = false, runId = 1,
      event = 'workflow_dispatch') => workflowConcurrency(packageSource, caller, event, ref, preserve, runId, selection);
    const tip = packageGroup();
    expect(tip.cancels).toBe(true);
    expect(tip.group).toBe(packageGroup({}, 'Package', undefined, false, 2).group);
    expect(tip.group).not.toBe(packageGroup({}, 'Release Risk').group);
    expect(tip.group).not.toBe(packageGroup({}, 'Package', 'refs/heads/collab/other').group);
    expect(packageGroup({ platform: 'linux' }).group).not.toBe(packageGroup({ platform: 'windows' }).group);
    expect(packageGroup({ platforms: '["linux"]' }).group).not.toBe(packageGroup({ platforms: '["windows"]' }).group);
    expect(packageGroup({ platforms: '["linux"]', platform: 'windows' }).group).toBe(
      packageGroup({ platforms: '["linux"]' }).group);
    const fixed = packageGroup({}, 'Package', undefined, true);
    expect(fixed.cancels).toBe(false);
    expect(fixed.group).not.toBe(tip.group);
    expect(fixed.group).not.toBe(packageGroup({}, 'Package', undefined, true, 2).group);
    const inherited = packageGroup({ eventPreserveRun: true }, 'Release Risk');
    expect(inherited.cancels).toBe(false);
    expect(inherited.group).not.toBe(packageGroup({ eventPreserveRun: true }, 'Release Risk', undefined, false, 2).group);
    const packageTag = packageGroup({}, 'Package', 'refs/tags/v1.0.0', false, 1, 'push');
    expect(packageTag.cancels).toBe(false);
    expect(packageTag.group).toBe(packageGroup({}, 'Package', 'refs/tags/v1.0.0', false, 2, 'push').group);
    expect(packageTag.group).not.toBe(packageGroup({}, 'Package', 'refs/tags/v2.0.0', false, 1, 'push').group);
    const queue = packageGroup({ mergeGroupHead: 'queued-source' }, 'Package', 'refs/heads/queue', false, 1, 'merge_group');
    expect(queue.cancels).toBe(false);
    expect(queue.group).not.toBe(packageGroup({ mergeGroupHead: 'queued-source' }, 'Package', 'refs/heads/queue', false, 2, 'merge_group').group);
  });

  it.each(([0, 1, 2, 3] as const).flatMap((index) =>
    [true, false].map((matches) => [index, matches] as const),
  ))('四处远端 digest 裁判 %i 经真实 gh/gojq 解析，摘要一致=%s', async (index, matches) => {
    const android = stepBlock(jobBlock(workflow('android.yml'), 'release-apk'), '上传成 release 资产');
    const desktop = stepBlock(jobBlock(workflow('package.yml'), 'release_desktop'),
      'Verify draft desktop asset digests against SHA256SUMS');
    const release = jobBlock(workflow('package.yml'), 'release');
    const combined = stepBlock(release, 'Verify combined asset set and digests');
    const promote = stepBlock(release, 'Promote release to public');
    const guards = [
      android.slice(android.indexOf("          row=''"), android.indexOf('          done < <')),
      desktop.slice(desktop.indexOf('          raw_all=')),
      combined.slice(combined.indexOf('          raw="$(mktemp)"')),
      promote.slice(promote.indexOf('          raw="$(mktemp)"'), promote.indexOf('          gh release edit')),
    ] as const;
    const guard = guards[index];
    const sha = 'a'.repeat(64);
    let assets: Array<{ name: string; digest?: string | null; state?: string }> = [];
    let requests = 0;
    const server = createServer((request, response) => {
      expect(request.method).toBe('GET');
      expect(request.url).toBe('/release');
      requests += 1;
      response.setHeader('Content-Type', 'application/json');
      response.end(JSON.stringify({ assets }));
    });
    const fixture = mkdtempSync(join(tmpdir(), 'polaris-release-digest-'));
    const run = promisify(execFile);
    const controller = new AbortController();
    let cleanup: Promise<void> | undefined;
    const dispose = () => {
      if (cleanup) return cleanup;
      controller.abort();
      server.closeAllConnections();
      cleanup = new Promise<void>((resolve, reject) => {
        if (!server.listening) resolve();
        else server.close((error) => error ? reject(error) : resolve());
      }).finally(() => rmSync(fixture, { recursive: true, force: true }));
      return cleanup;
    };
    onTestFinished(dispose);
    try {
      await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
      const address = server.address();
      if (address === null || typeof address === 'string') throw new Error('REST fixture has no TCP port');
      const name = index === 0 ? 'Polaris_1.0.0_arm64-v8a-android.apk' : 'Polaris_1.0.0_amd64-linux.AppImage';
      assets = [{ name, digest: `sha256:${matches ? sha : 'b'.repeat(64)}`, state: 'uploaded' }];
      const expected = join(fixture, 'expected');
      writeFileSync(expected, `${sha}  ${name}\n`);
      const before = requests;
      // Execute the actual post-upload/read guards, ending before any
      // mutation. Only retry sleeps are elided for the fixed REST fixture.
      const result = await run('bash', ['-c',
        `set -euo pipefail\nsleep() { :; }\n${guard.replace(/^ {10}/gm, '')}`], {
        env: { ...process.env, GH_TOKEN: 'localhost-fixture-not-a-secret',
          GH_CONFIG_DIR: fixture, TMPDIR: fixture, NO_PROXY: '127.0.0.1', no_proxy: '127.0.0.1',
          // The fixture uses a synthetic token, so gh must not wait on the user's desktop keyring.
          DBUS_SESSION_BUS_ADDRESS: `unix:path=${join(fixture, 'no-session-bus')}`,
          api_url: `http://127.0.0.1:${address.port}/release`, name, expected,
          expected_sha: sha, android_asset: 'Polaris_1.0.0_arm64-v8a-android.apk', tag: 'v1.0.0' },
        encoding: 'utf8',
        timeout: DIGEST_GUARD_CHILD_TIMEOUT_MS,
        killSignal: 'SIGKILL',
        signal: controller.signal,
      }).then(({ stdout, stderr }) => ({ status: 0, signal: null as string | null, stdout, stderr }),
        (error: { code: number | null; signal: string | null; stdout: string; stderr: string }) =>
          ({ status: error.code, signal: error.signal, stdout: error.stdout, stderr: error.stderr }));
      // 被限时杀掉时 status 是 null、signal 是 SIGKILL：把它写进失败文案，免得读成「脚本判错了」。
      expect(
        result.status,
        `guard ${index}, matches ${matches} (signal=${result.signal}): ${result.stdout}${result.stderr}`,
      ).toBe(matches ? 0 : 1);
      expect(requests).toBeGreaterThan(before);
    } finally {
      await dispose();
    }
  }, DIGEST_GUARD_TEST_TIMEOUT_MS);
});
