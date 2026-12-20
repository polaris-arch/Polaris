import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const REPO_ROOT = fileURLToPath(new URL('../../..', import.meta.url));
const read = (name: string) => readFileSync(join(REPO_ROOT, '.github/workflows', name), 'utf8');

/**
 * 截出一个顶层 job 的段落：`  <name>:` 那行起，到下一个同级 job 头（两空格缩进）为止。
 *
 * 扫描型判据必须先收射程：`/\n  package:[\s\S]*?…/` 从 `package:` 起可以一路延伸到文件尾，
 * 于是「package job 不带 strategy 矩阵」这条否定断言实际问的是「整份 YAML 此后再没有 strategy」——
 * 取材面宽于意图面，同形字面量落在后面任何 job 里都会误红。
 */
const jobSection = (src: string, name: string, file: string) => {
  const lines = src.split('\n');
  const start = lines.findIndex((l) => l === `  ${name}:`);
  expect(start, `${file} 里找不到 job \`${name}\` —— 取材面塌了，本门此刻没有判据`).toBeGreaterThanOrEqual(0);
  let end = lines.length;
  for (let i = start + 1; i < lines.length; i += 1) {
    if (/^ {2}[A-Za-z_][\w-]*:/.test(lines[i])) {
      end = i;
      break;
    }
  }
  // 切片自检：段边界确实找到了（不是一路吃到文件尾 —— 那就等于没收射程）。
  expect(end, `${file} 的 job \`${name}\` 之后没有同级 job 头，切片延伸到了文件尾`).toBeLessThan(
    lines.length
  );
  return lines.slice(start, end).join('\n');
};

const classifyScript = (risk: string) => {
  const lines = jobSection(risk, 'classify', 'release-risk.yml').split('\n');
  const classifyStep = lines.indexOf('      - name: Classify changed paths');
  expect(classifyStep, 'classify 缺路径分类步骤').toBeGreaterThanOrEqual(0);
  const start = lines.indexOf('        run: |', classifyStep);
  expect(start, 'classify 缺 shell 脚本').toBeGreaterThanOrEqual(0);
  const end = lines.findIndex((line, index) => index > start && line.startsWith('      - '));
  return lines.slice(start + 1, end === -1 ? undefined : end).map((line) => line.slice(10)).join('\n');
};

function hasStrictResultGate(body: string, variable: string): boolean {
  const result = `"\\$${variable}"`;
  const fail = '(?:echo (?:"[^"\\n]*"|\'[^\'\\n]*\');?\\s*)?exit 1;?\\s*';
  const negative = new RegExp(`^\\s*if (?:\\[ "\\$[A-Z_]+" = true \\] && )?\\[ ${result} != success \\];?\\s*then\\s*${fail}fi(?:\\s*$)`, 'm');
  const atom = '\\[ "\\$[A-Z_]+" = success \\]';
  const positive = new RegExp(`^\\s*(${atom}(?: && ${atom})*) \\|\\| \\{\\s*${fail}\\}(?:\\s*$)`, 'gm');
  return negative.test(body) || [...body.matchAll(positive)].some((match) =>
    new RegExp(`\\[ ${result} = success \\]`).test(match[1]));
}

describe('合入前发布风险门', () => {
  const risk = read('release-risk.yml');

  it('分类脚本回放正常范围、未登记范围、手动 tag 拒绝与取证失败', () => {
    const temp = mkdtempSync(join(tmpdir(), 'polaris-release-risk-contract-'));
    try {
      const git = join(temp, 'git');
      writeFileSync(git, `#!/bin/sh
case "$1" in
  fetch) [ "$FAIL_FETCH" != 1 ] ;;
  rev-parse) printf 'expected-head\\n' ;;
  merge-base) printf 'expected-base\\n' ;;
  cat-file) exit 0 ;;
  diff) printf '%s\\0' "$CHANGED_PATH" ;;
  *) exit 9 ;;
esac
`);
      chmodSync(git, 0o755);
      const script = classifyScript(risk);
      const run = (overrides: Record<string, string> = {}) => {
        const output = join(temp, 'output');
        writeFileSync(output, '');
        const result = spawnSync('bash', ['-c', script], {
          cwd: REPO_ROOT,
          env: {
            ...process.env,
            PATH: `${temp}:${process.env.PATH}`,
            EVENT_NAME: 'workflow_dispatch',
            DISPATCH_REF: 'refs/heads/ci/d1-check',
            DISPATCH_SHA: 'expected-head',
            CHANGED_PATH: 'crates/config-engine/src/builder/mesh_inbound.rs',
            FAIL_FETCH: '0',
            ...overrides,
            RUNNER_TEMP: temp,
            GITHUB_OUTPUT: output,
          },
          encoding: 'utf8',
        });
        return { result, outputs: readFileSync(output, 'utf8') };
      };

      const events: Record<string, string>[] = [
        { EVENT_NAME: 'workflow_dispatch' },
        { EVENT_NAME: 'pull_request', PR_BASE: 'base', PR_HEAD: 'head' },
        { EVENT_NAME: 'push', PUSH_BASE: 'base', PUSH_HEAD: 'head' },
        { EVENT_NAME: 'merge_group', MERGE_BASE: 'base', MERGE_HEAD: 'head' },
      ];
      for (const event of events) {
        const known = run(event);
        expect(known.result.status, known.result.stderr).toBe(0);
        expect(known.outputs).toContain('preflight=true');
        expect(known.result.stdout).not.toContain('无法取得可靠 diff');

        const unknown = run({ ...event, CHANGED_PATH: 'crates/unregistered-contract/src/lib.rs' });
        expect(unknown.result.status, unknown.result.stderr).toBe(0);
        expect(unknown.result.stderr).toContain('未登记的影响面 scope：crates/unregistered-contract/');
        expect(unknown.outputs).toContain('platforms=["linux","windows","macos-arm64","macos-x64"]');
        expect(unknown.outputs).toContain('android=true');
        // 自动选中安装包时，取核和资源校验已由 Package 执行。手动路径仍做完整静态预检。
        expect(unknown.outputs).toContain('preflight=' + (event.EVENT_NAME === 'workflow_dispatch'));
      }

      const movedHead = run({ DISPATCH_SHA: 'stale-head' });
      expect(movedHead.result.status, movedHead.result.stderr).toBe(0);
      expect(movedHead.result.stdout).toContain('无法取得可靠 diff');
      expect(movedHead.outputs).toContain('android=true');

      const tag = run({ DISPATCH_REF: 'refs/tags/v1.0.0' });
      expect(tag.result.status).toBe(1);
      expect(tag.result.stdout).toContain('手动发布风险门只接受 branch ref');
      expect(tag.result.stdout).not.toContain('无法取得可靠 diff');

      const failure = run({ FAIL_FETCH: '1' });
      expect(failure.result.status, failure.result.stderr).toBe(0);
      expect(failure.result.stdout).toContain('无法取得可靠 diff');
      expect(failure.outputs).toContain('platforms=["linux","windows","macos-arm64","macos-x64"]');
      expect(failure.outputs).toContain('android=true');
    } finally {
      rmSync(temp, { recursive: true, force: true });
    }
  });

  it('每条选择性腿都必须被 gate 要求，且它的选择开关必须真的接出来', () => {
    // 缺口形态（2026-09-04 加 Android 腿时发现）：本文件此前逐条点名 preflight / package，
    // 对「**新增**一条腿」结构性失明 —— 新腿可以不进 gate 的 needs、gate 可以不判它的 result，
    // 全程零转红。那正是本仓「门在但没牙」的形状，只是这次门是本文件自己。
    // 改成**类**断言：从文件里枚举 job 与 selector，逐个要求接线成立。
    const lines = risk.split('\n');
    // 先收射程到 `jobs:` 之后：两空格缩进的键在 `on:` 下面也有（pull_request / merge_group / push），
    // 不收射程的话枚举面里会混进触发器名，本门会为一个不存在的 job 要求 gate 接线（假红）。
    const jobsAt = lines.indexOf('jobs:');
    expect(jobsAt, 'release-risk.yml 里找不到 `jobs:`').toBeGreaterThanOrEqual(0);
    const jobsBlock = lines.slice(jobsAt).join('\n');
    const jobNames = [...jobsBlock.matchAll(/^ {2}([A-Za-z_][\w-]*):$/gm)].map((m) => m[1]);

    // gate 是最后一个 job，jobSection 的「必须有同级后继」自检对它不成立，故单独切到文件尾。
    const gateStart = lines.findIndex((l) => l === '  gate:');
    expect(gateStart, 'release-risk.yml 里找不到 gate job').toBeGreaterThanOrEqual(0);
    const gate = lines.slice(gateStart).join('\n');

    for (const job of jobNames.filter((n) => n !== 'classify' && n !== 'gate')) {
      // ① gate 必须 needs 它 —— 不 needs 的话 `needs.<job>.result` 求值为空串，
      //    「非 success 就红」那条断言恒不成立，等于**恒绿**。
      expect(
        gate,
        `gate 的 needs 里没有 ${job} —— 它的 result 会是空串，下面那条断言恒绿`,
      ).toMatch(new RegExp(`needs: \\[[^\\]]*\\b${job}\\b`));

      // ② result 必须被读进 env。
      const envMatch = gate.match(
        new RegExp(`^\\s+([A-Z_]+): \\$\\{\\{ needs\\.${job}\\.result \\}\\}$`, 'm'),
      );
      expect(envMatch, `gate 没有读取 needs.${job}.result —— 这条腿挂了也不会拦住合入`).not.toBeNull();

      // ③ 必须有一条「非 success 就 exit 1」的断言。
      expect(
        hasStrictResultGate(gate, envMatch![1]),
        `gate 读了 ${job} 的 result 却没有据它判红 —— 读进来不等于判据`,
      ).toBe(true);
    }

    // ④ 每个「选哪条腿」的开关都必须在 classify 的 outputs 与 impact step 里真的接出来。
    //    少接一处 ⇒ `needs.classify.outputs.<X>` 恒为空串 ⇒ 那条腿**永远不跑**，且没有任何东西会说。
    const classify = jobSection(risk, 'classify', 'release-risk.yml');
    const selectors = [
      ...new Set([...risk.matchAll(/needs\.classify\.outputs\.([a-z_]+)/g)].map((m) => m[1])),
    ].sort();
    for (const selector of selectors) {
      // candidate is immutable event identity, not a classifier decision or
      // impact-step bool. Its original provenance must remain explicit.
      if (selector === 'candidate') {
        expect(classify).toContain('candidate: ${{ github.event.pull_request.head.sha || github.sha }}');
        continue;
      }
      expect(
        classify,
        `classify job 没有声明 output \`${selector}\` —— 引用它的地方恒为空串`,
      ).toMatch(new RegExp(`^\\s+${selector}: \\$\\{\\{ steps\\.impact\\.outputs\\.${selector} \\}\\}$`, 'm'));
      expect(
        classify,
        `impact step 没有写出 \`${selector}\` —— output 声明了但没人赋值`,
      ).toContain(`echo "${selector}=`);
    }
  });
});
