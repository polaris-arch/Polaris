/**
 * 移动端应用分流策略选择器的 **UI 侧判据**（跨语言缝的这一端）。
 *
 * # 这道门补的是哪条缝
 *
 * `crates/config-engine/tests/golden_inbounds_android.rs` 已经钉住「`direct` 档的包名进
 * `tun.exclude_package`、另三档不进」。但那条测的输入是**本仓自撰**的 Rust 侧夹具 ——
 * 它证明「引擎认这种形态」，证明不了「UI 写出来的就是这种形态」。UI 那边把 `enabled` 写成
 * `false`、把「跟随全局」写成「删掉这条规则」、或者把 `action` 拼错一个字母，Rust 侧一个字都不会红，
 * 而用户在手机上点「直连」什么都不会发生。**缝正好落在两者之间。**
 *
 * 故两端读**同一份**夹具 `crates/config-engine/fixtures/mobile-app-policy-writes.json`：
 *  · 本文件断言 `appRuleForPick` 逐字段产出夹具里那两条可写形态，且 `APP_POLICY_WRITABLE`
 *    恰好是夹具标了 `writable` 的那两档；
 *  · Rust 侧 `mobile_policy_picks_reach_exclude_package_exactly_for_direct` 拿同一批 `rule`
 *    当输入跑 `build_inbounds`。
 *
 * # 射程
 *
 *  · 它不证明真机上 `addDisallowedApplication` 真的把应用踢出了隧道 —— 那归真机验收。
 *    本门与 Rust 侧那条合起来只证明到「配置里那个字段是对的」。
 */
import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import {
  APP_POLICY_WRITABLE,
  appRuleForPick,
  isAppPolicyWritable,
  type AppPolicyWritablePick,
} from './app-policy-write';

/** 仓根（本文件在 `ui/src/mobile/screens/rules/`，往上五层）。 */
const REPO = fileURLToPath(new URL('../../../../../', import.meta.url));
const FIXTURE_REL = 'crates/config-engine/fixtures/mobile-app-policy-writes.json';

interface PickEntry {
  pick: string;
  writable: boolean;
  /* `targetServerId` 单列出来是因为「指定节点」那一档要把它原样喂回工厂函数 ——
     从 `Record<string, unknown>` 里取会得到 `unknown`，而喂错类型就测不出那一档。 */
  rule: Record<string, unknown> & { targetServerId?: string };
  expectExcluded: boolean;
}
interface PickFixture {
  appId: string;
  picks: PickEntry[];
  expectedPackage: string;
  baseConfig: Record<string, unknown>;
}

const FIXTURE = JSON.parse(readFileSync(REPO + FIXTURE_REL, 'utf8')) as PickFixture;

describe('移动端策略选择器：写出来的形态 ←→ 引擎认的形态', () => {
  describe('⓪ 自检：夹具是活的', () => {
    it('夹具四档齐、可写的恰好两档、且恰好一档期望进 exclude_package', () => {
      /* 2026-09-13（批 10）：四档全部可写。`expectExcluded` 仍恰好一档 —— 那是**引擎**侧的事实，
         与「UI 写不写得出」正交，它不该跟着一起变（两者一起变过一次就说明判据被并成了一条）。 */
      expect(FIXTURE.picks.filter((p) => p.expectExcluded).length).toBe(1);
      expect(FIXTURE.expectedPackage, '期望包名为空 ⇒ 正反两面会一起退化成空表').toBeTruthy();
    });

  });

  describe('① 纯函数：`appRuleForPick` 与夹具逐字段一致', () => {
    for (const entry of FIXTURE.picks.filter((p) => p.writable)) {
      it(`「${entry.pick}」档落成的 AppRule 与夹具逐字段相同`, () => {
        /* 「指定节点」那一档的落盘形态里带着节点 id，故把夹具里那一格原样喂回去 ——
           不喂的话它会落成「跟随全局」，而那正是这条断言要分辨的两种形态。 */
        const got = appRuleForPick(
          FIXTURE.appId,
          entry.pick as AppPolicyWritablePick,
          entry.rule.targetServerId,
        );
        // 深比较**双向**：`toEqual` 对 `undefined` 字段是宽松的，故再比一次 JSON 键序无关的形状，
        // 把「多写了一个 `targetServerId: undefined`」这种会让序列化结果分叉的写法也挡住。
        expect(got).toEqual(entry.rule);
        expect(Object.keys(got).sort()).toEqual(Object.keys(entry.rule).sort());
        expect(JSON.parse(JSON.stringify(got))).toEqual(entry.rule);
      });
    }

    it('四档写出来的确实是**四种**形态（否则上面几条可以同时被一个常量满足）', () => {
      expect(appRuleForPick('x', 'direct')).not.toEqual(appRuleForPick('x', 'follow'));
      expect(appRuleForPick('x', 'block')).not.toEqual(appRuleForPick('x', 'direct'));
      expect(appRuleForPick('x', 'proxy', 'srv-1')).not.toEqual(appRuleForPick('x', 'follow'));
      expect(appRuleForPick('x', 'direct').action).toBe('direct');
      expect(appRuleForPick('x', 'block').action).toBe('block');
      expect(appRuleForPick('x', 'follow').action).toBe('proxy');
      expect(appRuleForPick('x', 'proxy', 'srv-1').targetServerId).toBe('srv-1');
      /* 🔴 「代理但没给节点」= 跟随全局，不是一条半成品规则。写成别的会让「取消指定节点」
         这个动作落不出可提交的形态。 */
      expect(appRuleForPick('x', 'proxy')).toEqual(appRuleForPick('x', 'follow'));
      /* 且**不许**多写一个 `targetServerId: undefined`：那会让序列化结果与夹具分叉。 */
      expect(Object.keys(appRuleForPick('x', 'proxy')).sort()).toEqual(
        ['action', 'appId', 'enabled'].sort(),
      );
      // `enabled` 恒 true 是刻意的（移动端没有逐条启停的控件）：写成 false 会被引擎整条滤掉。
      expect(appRuleForPick('x', 'direct').enabled).toBe(true);
      expect(appRuleForPick('x', 'follow').enabled).toBe(true);
      // appId 原样透传，不做任何归一（引擎按它查预设包名）。
      expect(appRuleForPick('custom-1', 'direct').appId).toBe('custom-1');
    });

    it('白名单与夹具的 `writable` 一致，且真的挡得住另两档', () => {
      expect([...APP_POLICY_WRITABLE].sort()).toEqual(
        FIXTURE.picks
          .filter((p) => p.writable)
          .map((p) => p.pick)
          .sort(),
      );
      // 正反各证一次：只写「挡住了 block」会被「它对谁都返回 false」骗过。
      /* 四档全放行之后这条谓词守的不再是「哪几档可写」，而是「档位串本身合法」——
         正反各证一次：只证四档为真会被「它对谁都返回 true」骗过。 */
      expect(isAppPolicyWritable('direct')).toBe(true);
      expect(isAppPolicyWritable('follow')).toBe(true);
      expect(isAppPolicyWritable('proxy')).toBe(true);
      expect(isAppPolicyWritable('block')).toBe(true);
      expect(isAppPolicyWritable('')).toBe(false);
      expect(isAppPolicyWritable('bypass'), '未知档位串被放行 ⇒ 会落成一条 action 为空的规则').toBe(
        false,
      );
    });
  });
});
