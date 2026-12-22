/**
 * CI 影响分类器的**完备性门**（门 4，2026-08-30）。
 *
 * # 背景：一道 fail-open 造出的「绿而零信息量」
 *
 * `scripts/classify-ci-impact.mjs` 枚举「哪些路径影响打包」，其余一律默认无影响。实测后果：改动
 * `crates/system-integration/`、`crates/helper-client/`、`crates/stats-engine/`、
 * `src-tauri/src/runtime/` 时分类器输出 `kernel=false platforms=[] preflight=false hasPackage=false`
 * ⇒ `release-risk.yml` 的 preflight / package 两个 job 全 skip ⇒ gate job 的三条断言（`PREFLIGHT_REQUIRED`
 * / `PACKAGE_REQUIRED` 为 false 时）全不生效 ⇒ **required check 绿，但一个字节的打包信息都没有**。
 *
 * 这不是「这次漏了」：每新增一个 crate、每新建一个 `src-tauri/src` 子树，它就永久落在全部打包门
 * 之外，且没有任何东西会提醒。本门把「有没有判过」与「判成什么」拆开：
 *
 *  - 分类器持有两张表（`PACKAGE_IMPACT_SCOPES` / `NO_PACKAGE_IMPACT_SCOPES`），后者带理由；
 *  - 本门按**文件系统实况**枚举 scope，逐个要求它出现在某张表里 —— 新增 crate ⇒ 硬红；
 *  - 登记根第三条腿 `resources/`（2026-08-30 补）：`resources/data/` 的 28 个 `.srs` 入库且被四份 conf
 *    的 `bundle.resources` 带进每个安装包，而分类器此前对 `resources/**` 输出全 false —— 与 `crates/`、
 *    `src-tauri/` 同一个 fail-open。往 `resources/` 加子目录而不登记，现在同样硬红；
 *  - 分类器自身对登记根内的未登记路径 fail-closed（内核门 + 四平台 + `unregisteredScopes` 自曝），
 *    所以「本门没跑」时默认后果是多花钱，不是静默放行。
 *
 * # 这门抓不到什么（如实登记）
 *
 * - **登记根之外**（`ui/`、`scripts/`、`packaging/`、仓库根文件）没有可枚举边界，本门不做完备性
 *   断言；只用两条反向断言兜住其中风险最高的两类（下面第 4、5 条）：打包 workflow 真正 `run:` 的
 *   脚本、verify-packaging 当判据读的源文件。
 * - **判定内容的对错**：本门只保证「有人显式判过并留了理由」，不保证那句理由是对的。
 *   `crates/x/` 被判成不影响打包而其实影响，本门不会红 —— 这是本门的设计边界，不是漏洞：
 *   判定质量由第 4、5 条（按下游**实际读取面**反推）与 review 覆盖。
 * - **scope 内部的更细粒度**：`src-tauri/src/runtime/` 整体判为不影响（`proxy.rs` 的历史单列例外
 *   已随 F8 消失，见分类器登记表本条注释）。若将来又有 runtime 文件成为打包判据源而没重新单列，
 *   只有第 4 条能抓到它（前提是抓取方是 verify-packaging）。
 * - **YAML / JS 注释剥离**是行级的（只丢整行注释），行尾注释仍会进取材面。方向是「多取」，
 *   失败形态是多要求登记一个脚本，而不是漏掉一个。
 */
import { describe, expect, it } from 'vitest';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, symlinkSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { fileURLToPath, pathToFileURL } from 'node:url';

const REPO_ROOT = fileURLToPath(new URL('../../..', import.meta.url));

type Impact = {
  kernel: boolean;
  platforms: string[];
  preflight: boolean;
  hasPackage: boolean;
  android: boolean;
  localesOnly: boolean;
  unregisteredScopes: string[];
};

type Classifier = {
  classifyImpact: (paths: string[], options?: { forceFull?: boolean }) => Impact;
  scopeOf: (path: string) => string | null;
  isScopeRegistered: (scopeKey: string) => boolean;
  ALL_PACKAGE_PLATFORMS: readonly string[];
  REGISTRY_ROOTS: readonly string[];
  PACKAGE_IMPACT_SCOPES: Record<string, { kernel: boolean; platforms: readonly string[]; why: string }>;
  NO_PACKAGE_IMPACT_SCOPES: Record<string, string>;
};

const classifier: Classifier = await import(
  pathToFileURL(join(REPO_ROOT, 'scripts/classify-ci-impact.mjs')).href
);

const {
  classifyImpact,
  scopeOf,
  REGISTRY_ROOTS,
  isScopeRegistered,
  ALL_PACKAGE_PLATFORMS,
  PACKAGE_IMPACT_SCOPES,
  NO_PACKAGE_IMPACT_SCOPES,
} = classifier;

/** 目录 → `<path>/`，文件 → `<path>`；与分类器 `scopeOf` 的归一形态一致。 */
function scopeKeys(relDir: string, root = REPO_ROOT): string[] {
  return readdirSync(join(root, relDir), { withFileTypes: true })
    .map((entry) => {
      // Local Tauri builds may leave ignored links to fetched resource directories. Dirent
      // describes the link itself; classify its directory target as the same scope as CI's
      // fetched directory. Unknown linked directories still reach the registration gate.
      const path = join(root, relDir, entry.name);
      const isDirectory = entry.isDirectory() || (entry.isSymbolicLink() && statSync(path).isDirectory());
      return isDirectory ? `${relDir}/${entry.name}/` : `${relDir}/${entry.name}`;
    })
    .sort();
}

/**
 * 文件系统实况：登记根内的全部 scope（`src-tauri/src` 展开一层）。
 *
 * `resources/` 只展开一层：data/ dashboard/ 与四个平台目录各是一个 scope。其中除 data/ 与
 * `.gitkeep` 外全部被 .gitignore（CI 现拉），**在没 fetch 过的机器上根本不在盘上** ⇒ 枚举面
 * 因机器而异。这不削弱本门：枚举到的每一条都必须登记（多枚举 ⇒ 多要求一次登记，方向是严不是松），
 * 而没枚举到的那几条已经预先登记在表里，第 2 条断言照样按分类器实际输出校验它们。
 */
function scopesOnDisk(): string[] {
  const srcTauri = scopeKeys('src-tauri').filter((key) => key !== 'src-tauri/src/');
  return [
    ...REGISTRY_ROOTS.filter((root) => root !== 'src-tauri/' &&
      (root !== 'vendor/' || existsSync(join(REPO_ROOT, root))))
      .flatMap((root) => scopeKeys(root.slice(0, -1))),
    ...srcTauri,
    ...scopeKeys('src-tauri/src'),
  ].sort();
}

/** scope key → 一条落在它内部的探针路径（用来问分类器「你实际怎么判这块」）。 */
function probeOf(key: string): string {
  return key.endsWith('/') ? `${key}__scope_probe__.rs` : key;
}

function compact(paths: string[]) {
  const { kernel, platforms, preflight, hasPackage } = classifyImpact(paths);
  return { kernel, platforms, preflight, hasPackage };
}

/** 行级剥注释：只丢整行注释（`//` `#` `*` 开头），不动行尾 —— 方向是「宁可多取」。 */
function stripLineComments(source: string, kind: 'js' | 'yaml'): string {
  const isComment =
    kind === 'js'
      ? (line: string) => /^\s*(\/\/|\/\*|\*)/.test(line)
      : (line: string) => /^\s*#/.test(line);
  return source
    .split('\n')
    .map((line) => (isComment(line) ? '' : line))
    .join('\n');
}

describe('CI 影响分类器的完备性（fail-open 根治）', () => {
  it('实际核身份采集入口的变更同时点亮真核门与桌面包装，不能只登记包装腿', () => {
    expect(compact(['scripts/native-payload-input.mjs'])).toEqual({
      kernel: true,
      platforms: [...ALL_PACKAGE_PLATFORMS],
      preflight: true,
      hasPackage: true,
    });
  });
  it('实际编译前安装身份入口和共享进程租约覆盖全部桌面载体', () => {
    for (const path of ['scripts/prepare-core-identity.mjs', 'crates/helper/src/process_lease.rs']) {
      const actual = classifyImpact([path]);
      expect(actual.platforms).toEqual([...ALL_PACKAGE_PLATFORMS]);
      expect(actual.hasPackage).toBe(true);
      expect(actual.unregisteredScopes).toEqual([]);
    }
  });
  it('本地资源目录 symlink 按目录 scope 枚举，未知目录仍会触发登记门', () => {
    const root = mkdtempSync(join(tmpdir(), 'polaris-impact-scopes-'));
    try {
      mkdirSync(join(root, 'resources'));
      mkdirSync(join(root, 'fetched'));
      for (const name of ['dashboard', 'linux', '__not_registered__']) {
        symlinkSync(join(root, 'fetched'), join(root, 'resources', name), process.platform === 'win32' ? 'junction' : 'dir');
      }
      expect(readdirSync(join(root, 'resources'), { withFileTypes: true }).every((entry) => entry.isSymbolicLink())).toBe(true);
      const scopes = scopeKeys('resources', root);
      expect(scopes).toEqual([
        'resources/__not_registered__/', 'resources/dashboard/', 'resources/linux/',
      ]);
      expect(scopes.filter((key) => !isScopeRegistered(key))).toEqual(['resources/__not_registered__/']);
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });

  it('每个 crate / 每个 src-tauri 顶层子树都显式落在两张登记表之一', () => {
    const onDisk = scopesOnDisk();

    // 「算不算已登记」只有分类器那一份实现（含 `foo.rs` ↔ `foo/` 模块别名）。在这里另写一份
    // `new Set(Object.keys(...)).has(key)` 就是同一事实两处实现：本门会因此与真正的分类结果背离
    // —— 门说「没登记」而分类器说「登记了」，或者反过来（后者是静默放行）。
    const missing = onDisk.filter((key) => !isScopeRegistered(key));
    expect(
      missing,
      `这些 scope 在 scripts/classify-ci-impact.mjs 的两张表里都没有：\n` +
        missing.map((key) => `  · ${key}`).join('\n') +
        `\n新增 crate / 新建 src 子树时必须显式判一次：影响打包 ⇒ 写进 PACKAGE_IMPACT_SCOPES` +
        `（带 kernel / platforms）；不影响 ⇒ 写进 NO_PACKAGE_IMPACT_SCOPES 并附一句理由。` +
        `不判的默认后果是分类器 fail-closed 成内核门 + 四平台。`,
    ).toEqual([]);
  });

  it('单实例传输源码只选实际链接它的平台包', () => {
    for (const platform of ['linux'] as const) {
      const scope = `crates/polaris-${platform}-instance/`;
      expect(isScopeRegistered(scope)).toBe(true);
      for (const source of ['Cargo.toml', 'src/lib.rs', 'README.md']) {
        expect(classifyImpact([scope + source])).toMatchObject({
          kernel: false,
          platforms: [platform],
          preflight: true,
          hasPackage: true,
          android: false,
          unregisteredScopes: [],
        });
      }
    }
  });

  it('登记表不是装饰：每条登记的判定必须等于分类器对该 scope 的实际输出', () => {
    // 表里写「四平台」而分类器实际什么都不加（或反过来），在这里红。
    // 没有这条，两张表就退化成注释——注释对执行没有强制力。
    for (const [key, decision] of Object.entries(PACKAGE_IMPACT_SCOPES)) {
      const actual = compact([probeOf(key)]);
      expect(actual.kernel, `PACKAGE_IMPACT_SCOPES['${key}'].kernel 与实际分类不一致`).toBe(
        decision.kernel,
      );
      expect(actual.platforms, `PACKAGE_IMPACT_SCOPES['${key}'].platforms 与实际分类不一致`).toEqual(
        ALL_PACKAGE_PLATFORMS.filter((platform) => decision.platforms.includes(platform)),
      );
      expect(
        decision.why.trim().length,
        `PACKAGE_IMPACT_SCOPES['${key}'] 缺少可读的判据（why）`,
      ).toBeGreaterThan(0);
    }

    const removalHook = 'packaging/linux/deb/prerm';
    const installHook = 'packaging/linux/deb/postinst';
    const removalModule = 'src-tauri/src/deb_removal.rs';
    const historicalHooks = ['src-tauri/linux/polaris-prerm', 'src-tauri/linux/polaris-postinst'];
    for (const paths of [[removalHook], [installHook], [removalModule], [removalHook, removalModule],
      ...historicalHooks.map(path => [path])]) {
      expect(classifyImpact(paths)).toMatchObject({
        kernel: false,
        platforms: ['linux'],
        preflight: true,
        hasPackage: true,
        android: false,
        unregisteredScopes: [],
      });
    }
    const mixed = [removalHook, removalModule, 'src-tauri/src/lib.rs'];
    expect(classifyImpact(mixed).android).toBe(true);
    const copy = ['ui/src/i18n/locales/auxiliary/ru.json', 'ui/src/i18n/locales/en-US.json'];
    expect(classifyImpact(copy).localesOnly).toBe(true);
    expect(classifyImpact([...copy, 'ui/src/i18n/index.ts']).localesOnly).toBe(false);
    expect(classifyImpact([], { forceFull: true }).localesOnly).toBe(false);
    const nativeOnly = [
      'src-tauri/gen/apple/PacketTunnel/TunnelPlatform.swift',
      'src-tauri/src/windows_session_end.rs',
      'crates/config-engine/src/builder/dns/tests/mod.rs',
    ];
    expect(classifyImpact(nativeOnly)).toMatchObject({ preflight: false, android: false });
    expect(classifyImpact(['src-tauri/tauri.windows.conf.json'])).toMatchObject({
      platforms: ['windows'], android: false,
    });
    for (const path of ['src-tauri/gen/android/app/build.gradle.kts', 'crates/store/src/backup.rs']) {
      expect(classifyImpact([...nativeOnly, path]).android).toBe(true);
    }

    for (const [key, why] of Object.entries(NO_PACKAGE_IMPACT_SCOPES)) {
      expect(
        compact([probeOf(key)]),
        `NO_PACKAGE_IMPACT_SCOPES['${key}'] 声称不影响打包，但分类器对它加了腿/内核门 —— 两者必须同真值`,
      ).toEqual({ kernel: false, platforms: [], preflight: false, hasPackage: false });
      expect(why.trim().length, `NO_PACKAGE_IMPACT_SCOPES['${key}'] 缺少判据`).toBeGreaterThan(0);
    }
  });

  it('登记根内的未登记路径 fail-closed 为内核门 + 四平台，并在输出里自曝', () => {
    // 「本门没跑 / 有人绕过本门」时的兜底：默认后果必须是多花钱，不是静默放行。
    for (const [probe, scope] of [
      ['crates/__not_registered__/src/lib.rs', 'crates/__not_registered__/'],
      ['src-tauri/src/__not_registered__/mod.rs', 'src-tauri/src/__not_registered__/'],
      ['src-tauri/__not_registered__.json', 'src-tauri/__not_registered__.json'],
      ['resources/__not_registered__/x.srs', 'resources/__not_registered__/'],
      ['vendor/__not_registered__/src/lib.rs', 'vendor/__not_registered__/'],
    ]) {
      const result = classifyImpact([probe]);
      expect(scopeOf(probe), `scopeOf('${probe}') 归一结果与预期 scope 不一致`).toBe(scope);
      expect(result.android).toBe(true);
      expect(result.kernel, `${probe} 未登记却没触发内核门`).toBe(true);
      expect(result.platforms, `${probe} 未登记却没触发四平台`).toEqual([...ALL_PACKAGE_PLATFORMS]);
      expect(
        result.unregisteredScopes,
        `${probe} 未登记却没进 unregisteredScopes —— 「为什么这次全量」在日志里读不出来`,
      ).toEqual([scope]);
    }

    // 反向对照：已登记的路径不得进自曝表（否则上面那条恒真，等于没检查）。
    expect(classifyImpact(['crates/stats-engine/src/lib.rs']).unregisteredScopes).toEqual([]);
    expect(classifyImpact(['resources/data/geosite-cn.srs']).unregisteredScopes).toEqual([]);
  });

  it('真实 `.srs` 资源变更必须点亮预检与四平台打包腿', () => {
    expect(compact(['resources/data/geosite-cn.srs'])).toEqual({
      kernel: true,
      platforms: [...ALL_PACKAGE_PLATFORMS],
      preflight: true,
      hasPackage: true,
    });
  });

  it('verify-packaging 当判据读的每个 src-tauri 源文件都必须触发打包腿', () => {
    // 根因形态：判据的**消费者**（verify-packaging.mjs）在影响表里，判据的**来源**却不在。
    // 历史形态：改 proxy.rs 的 LINUX_BUNDLE_PRODUCT_DIR 不触发任何腿，confs 门要等下一次真打包才炸。
    // 那个常量已随 F8 消失（productName 由 build.rs 注入，事实只剩一份），但本门要守的是**类**，
    // 不是那一个文件：今天的取材面是 build.rs 的 EXPECTED_SRS_COUNT + 两份 conf。
    const source = stripLineComments(
      readFileSync(join(REPO_ROOT, 'scripts/verify-packaging.mjs'), 'utf8'),
      'js',
    );

    const reads = [
      ...source.matchAll(/(?:join|resolve|readJson|readFileSync)\(\s*SRC_TAURI\s*,\s*'([^']+)'/g),
    ].map((match) => `src-tauri/${match[1]}`);

    for (const path of new Set(reads)) {
      expect(
        classifyImpact([path]).hasPackage,
        `${path} 是 verify-packaging confs 的判据源，但改它不触发任何打包腿 —— ` +
          `release-risk.yml 的「Verify packaging conf invariants」步骤条件是 has_package == 'true'，` +
          `不加腿就等于这条不变量在合入前从不被检查`,
      ).toBe(true);
    }
  });

  it('CI workflow 真正执行的每个仓库脚本都必须触发它所在的那条腿', () => {
    // 同一个 fail-open 在 scripts/ 的姊妹腿：package.yml 真跑 `node scripts/fetch-protoc.mjs`，
    // 而它 2026-08-30 前不在任何表里 —— 改坏它，合入前零信号，打包链在发布时才断。
    //
    // 2026-09-04 两处加强：
    //  ① 取材面加入 `android.yml`（Android APK 腿）。它跑的 `verify-apk.mjs` / `build-libbox.sh`
    //     若落表外，就是同一个 fail-open 在 Android 侧原样复发。
    //  ② 断言改成**逐 (脚本, workflow) 对**、且每个 workflow 有各自的「该亮哪条腿」判据。
    //     原判据用 `Map<脚本, workflow>`（后写覆盖先写）：`fetch-protoc.mjs` 同时被 package.yml 与
    //     android.yml 跑，Map 只会留下后一个，另一条腿的要求**静默消失**。
    const requiredLeg: Record<string, { signal: (impact: Impact) => boolean; label: string }> = {
      'package.yml': { signal: (impact) => impact.hasPackage, label: '打包腿' },
      'release-risk.yml': { signal: (impact) => impact.hasPackage, label: '打包腿' },
      'android.yml': { signal: (impact) => impact.android, label: 'Android APK 腿' },
    };

    const invoked: Array<[string, string]> = [];
    for (const workflow of Object.keys(requiredLeg)) {
      const raw = readFileSync(join(REPO_ROOT, '.github/workflows', workflow), 'utf8');
      const source = stripLineComments(raw, 'yaml');
      for (const match of source.matchAll(
        /(?:^|[\s;&|(`])(?:node|sh|bash)\s+(?:--test\s+)?(scripts\/[A-Za-z0-9._/-]+)/g,
      )) {
        invoked.push([match[1], workflow]);
      }
    }

    for (const [script, workflow] of invoked) {
      const { signal, label } = requiredLeg[workflow];
      expect(
        signal(classifyImpact([script])),
        `${workflow} 里真跑 ${script}，但改它不触发${label} —— 那条腿的一环没有合入前信号`,
      ).toBe(true);
    }
  });
});
