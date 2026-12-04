/**
 * 连接页 M8 显示迟滞接线守卫：连接表每秒换串是 graphics 表面爆炸的直接驱动。
 *
 * 为什么是源码结构守卫：本仓 vitest 是 node 环境，`ConnectionsScreen` 的订阅回调与缓存生命周期
 * 在这一层驱动不起来，逻辑单测照不出「迟滞没接上」。
 */
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

/** 去注释后的源码：注释里逐字写着被守的条件，扫原文会让「改了 JSX、留着注释」照样绿。 */
const code = (src: string): string =>
  src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/.*$/gm, '$1');

const SRC = code(
  readFileSync(fileURLToPath(new URL('./ConnectionsScreen.tsx', import.meta.url)), 'utf8'),
);

describe('M8 显示迟滞接线（连接表每秒换串是 graphics 表面爆炸的直接驱动）', () => {
  it('applyDetailUpdate 对 rate.d / rate.u / total 三值走 stickyDisplay', () => {
    const at = SRC.indexOf('const applyDetailUpdate');
    expect(at).toBeGreaterThan(0);
    const body = SRC.slice(at, SRC.indexOf('setActiveLoaded(true);', at));
    expect((body.match(/stickyDisplay\(/g) ?? []).length).toBe(3);
    expect(body).toContain('sticky.get(entry.id)');
    expect(body).toContain('sticky.set(entry.id,');
  });

  it('迟滞缓存生命周期与行缓存同拍（reset / 移除 / 切走清理）', () => {
    expect(SRC).toContain('activeStickyRef.current.clear()');
    expect(SRC).toContain('activeStickyRef.current.delete(id)');
  });
});
