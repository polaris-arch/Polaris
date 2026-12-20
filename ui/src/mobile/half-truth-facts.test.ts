/**
 * 「**半真**文案」的事实门。
 *
 * # 半真是什么，为什么它比纯缺席更坏
 *
 * 「文案说这个平台不支持 X，而代码里 X 其实已经能用（至少能用一半）」。
 * 它比「什么都没写」更坏，因为：
 *  ① 用户照着它做决定会做错 —— 被告知「去桌面端做」，于是他真的去了，而这边本来就能做；
 *  ② 它把一个**已经存在的能力**藏起来，最后没人知道那条腿是通的，下一批还会再实现一遍。
 *
 * 本门的做法：**不断言文案，断言事实。**
 *
 * # 两组事实
 *
 *  A. **导出腿**（日志 / 备份）：两个命令模块都**真的处理了 content URI**（不再有 `into_path().ok()`
 *     那个吞掉 SAF 目标的形态）。2026-09-06（W-18）之前 Rust 侧 `into_path().ok()` 会把 SAF 的
 *     `content://` 吃成「用户取消」：用户选好了保存位置，界面上什么都不会发生。
 *  B. **toast 宿主**：立项时全仓唯一的 `setToastImpl` 注入点是 `components/layout/Toaster.tsx`，它只挂在
 *     桌面外壳上 ⇒ `lib/error-handler.ts` 的门面在移动端**落 console**，`RulesScreen.tsx` 那 24 处
 *     `toast.*` 一条都到不了用户眼前。W-25 补上了移动端自己的宿主（`mobile/MobileToaster.tsx`），
 *     本组断言：
 *       ① 注入点恰好两个，且第二个是**移动端自己的**（不是把桌面 Toaster 引了进来 —— 那会违约契约 A1）；
 *       ② 移动树里没有任何人装载桌面 `Toaster`（A1 那条边界一格没松）。
 *     「宿主组件真的在 effect 里注入」由 `app-wiring.test.tsx` ⑪ 按行为守。
 *
 * # 射程自曝
 *
 *  · 本门是**源码级**判据，**不证明它在真机上跑通**（真机验收）。
 *  · 它不检查文案。文案怎么改（接上 / 改成说实话）是产品决定，本门只保证那个决定有事实可依。
 */
import { describe, expect, it } from 'vitest';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative as nativeRelative } from 'node:path';
import { fileURLToPath } from 'node:url';

import { IS_TEST_ONLY_MODULE } from '@/contracts/test-only-modules';

const relative = (from: string, to: string): string => nativeRelative(from, to).replaceAll('\\', '/');

const REPO_DIR = fileURLToPath(new URL('../../../', import.meta.url));
const UI_SRC_DIR = fileURLToPath(new URL('..', import.meta.url));
const MOBILE_DIR = fileURLToPath(new URL('.', import.meta.url));

function readRepoFile(relativePath: string): string {
  const full = join(REPO_DIR, relativePath);
  if (!existsSync(full)) throw new Error(`取材面缺失：${relativePath}（路径变了就该红，不该静默跳过）`);
  return readFileSync(full, 'utf8');
}

/** 去掉块注释与行注释 —— 注释里提到一个符号不等于调用它（本仓正是这么被喂绿过）。 */
function stripComments(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .split('\n')
    .map((line) => line.replace(/(^|[^:])\/\/.*$/, '$1'))
    .join('\n');
}

function walkTypeScript(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir).sort()) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) walkTypeScript(full, out);
    else if (/\.tsx?$/.test(full) && !IS_TEST_ONLY_MODULE.test(full)) out.push(full);
  }
  return out;
}

/* ══════════════ A 组：导出腿 ══════════════ */

const LOGS_RS = 'src-tauri/src/commands/misc/logs.rs';
const BACKUP_RS = 'src-tauri/src/commands/misc/backup.rs';

/* ══════════════ B 组：toast 宿主 ══════════════ */

const TOAST_IMPL_DEFINITION = join(UI_SRC_DIR, 'lib', 'error-handler.ts');

/**
 * 真的**装了实现**的 `setToastImpl(` 调用 —— 不是「文件里出现过这个名字」。
 *
 * 🔴 判据必须认「非空注入」（2026-09-06 变异实测补强）：两个宿主的卸载腿都写着
 * `return () => setToastImpl({})`（恢复 console 兜底）。只匹配 `setToastImpl(` 时，
 * **把四条通道的映射整段删掉**这个变异照样绿 —— 那个文件仍然「含有 setToastImpl(」，
 * 而门面其实已经退回 console。故这里要求括号里那个对象字面量至少带一条通道键。
 */
const NON_EMPTY_INJECTION = /\bsetToastImpl\s*\(\s*\{\s*[\s\S]{0,120}?\b(?:success|error|info|warning)\s*:/;

/** 全仓（除门面自己）真的装了实现的文件，路径相对 `ui/src`。 */
function toastInjectionSites(): string[] {
  return walkTypeScript(UI_SRC_DIR)
    .filter((file) => file !== TOAST_IMPL_DEFINITION)
    .filter((file) => NON_EMPTY_INJECTION.test(stripComments(readFileSync(file, 'utf8'))))
    .map((file) => relative(UI_SRC_DIR, file))
    .sort();
}

/* ══════════════════════════ 断言 ══════════════════════════ */

describe('半真文案的事实门', () => {
  describe('A 组｜导出腿：两条导出腿真的处理了 content URI', () => {
    it('事实：两条导出腿真的处理了 content URI，没把它吃成「用户取消」', () => {
      for (const path of [LOGS_RS, BACKUP_RS]) {
        const code = stripComments(readRepoFile(path));
        expect(
          code,
          `${path} 又出现了 into_path().ok() —— SAF 的 content:// 会重新被吃成「用户取消」，` +
            '而那是一次静默失败：用户选好了保存位置，界面上什么都不会发生',
        ).not.toMatch(/into_path\(\)\s*\.\s*ok\(\)/);
        expect(
          code,
          `${path} 不再经 commands::picked_file 分派 —— 两种目标形态的读写没了统一出口`,
        ).toContain('picked_file::');
      }
    });
  });

  describe('B 组｜toast 宿主：移动端有了自己的一个', () => {
    it('谓词自检：只有「装了实现」才算注入点，光有卸载腿不算', () => {
      // 正面：真正的注入认得出。
      expect(
        NON_EMPTY_INJECTION.test("setToastImpl({\n  success: (m) => push(m),\n});"),
      ).toBe(true);
      // 反面：卸载腿那句 `setToastImpl({})` **不算** —— 变异实测里正是它把本组喂绿过。
      expect(NON_EMPTY_INJECTION.test('return () => setToastImpl({});')).toBe(false);
      expect(NON_EMPTY_INJECTION.test("import { setToastImpl } from '@/lib/error-handler';")).toBe(
        false,
      );
    });

    it('事实：注入点恰好两个 —— 桌面外壳的 Toaster + 移动端自己的宿主', () => {
      expect(
        toastInjectionSites(),
        `toast 注入点集合变了。少了移动端那个 ⇒ 移动端的 toast 调用又回到静音；` +
          '多出第三个 ⇒ 两个宿主会互相顶掉（门面是模块级单例，后注入的赢）',
      ).toEqual(['components/layout/Toaster.tsx', 'mobile/MobileToaster.tsx']);
    });

    it('事实：移动树里没有任何人装载**桌面**的 Toaster（契约 A1 那条边界一格没松）', () => {
      const mounts = walkTypeScript(MOBILE_DIR)
        .filter((file) =>
          /<Toaster\b|from '@\/components\/layout\/Toaster'/.test(
            stripComments(readFileSync(file, 'utf8')),
          ),
        )
        .map((file) => relative(UI_SRC_DIR, file));
      expect(
        mounts,
        '移动端引了桌面 Toaster —— 它的外观全在 prototype.css/index.css 上，' +
          '整条桌面层叠链会被拖进移动包（`mobile-entry.test.ts` 的 CSS 集合恰等会红）',
      ).toEqual([]);
      // 正面对照：谓词认得出真的装载（否则上面那条空数组可能只是正则永远匹不到）。
      expect(/<Toaster\b/.test("return <Toaster />;")).toBe(true);
    });
  });
});
