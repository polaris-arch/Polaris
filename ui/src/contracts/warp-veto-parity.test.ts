/** Cross-language parity for WARP identity and defaults. */
import { describe, it, expect } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

import { WARP_ENDPOINT_DOMAIN, WARP_MTU } from '../domain/warp';
import { moduleSource } from './rust-source.test-support';

function read(rel: string): string {
  return readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');
}

const TS_WARP = read('../domain/warp.ts');
const RUST_WARP = read('../../../crates/config-engine/src/warp.rs');
/**
 * 锁 2 在这份语料上下的是**否定**断言（mesh 不得再写一遍常量字面量），取材面窄一分判据就松一分：
 * 写死 `warp.rs` 时，常量被挪进 `warp/xxx.rs` 这类生产子模块就静默恒真。故取模块生产面
 * （递归覆盖 `warp/**`、剔除 `tests/` —— 测试夹具里的同形串会让否定断言假红）。
 */
const RUST_MESH_WARP = moduleSource('crates/mesh/src/warp');

/** 块注释 + 行注释剔除（Rust 的 `//!` / `///` 同属行注释）。锁 3 全靠这一步，见文件头。 */
function stripComments(src: string): string {
  return src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '');
}

/**
 * 取函数体：锚点 → 参数表配对 `)` → 其后第一个 `{` 起花括号配对。
 *
 * 先过参数表是**必须**的：`isWarpServer` 的形参是内联对象类型（`server: { protocol?: string; … }`），
 * 直接找「锚点后第一个 `{`」会取到形参类型体而不是函数体。
 */
function fnBody(src: string, anchor: string, label: string): string {
  const stripped = stripComments(src);
  const at = stripped.indexOf(anchor);
  expect(at, `${label}：解析不到 \`${anchor}\`（改名/重构了？）—— 必须转红，不得静默放行`).toBeGreaterThanOrEqual(0);

  let i = stripped.indexOf('(', at);
  let depth = 0;
  for (; i < stripped.length; i++) {
    if (stripped[i] === '(') depth++;
    else if (stripped[i] === ')' && --depth === 0) break;
  }
  const open = stripped.indexOf('{', i);
  expect(open, `${label}：参数表之后找不到函数体 \`{\``).toBeGreaterThan(0);

  depth = 0;
  for (let j = open; j < stripped.length; j++) {
    if (stripped[j] === '{') depth++;
    else if (stripped[j] === '}' && --depth === 0) return stripped.slice(open + 1, j);
  }
  throw new Error(`${label}：函数体花括号不配对 —— 解析器失效，必须转红`);
}

/**
 * 函数体里读到的**字段**（≠ 方法调用）：取 `.ident` / `?.ident`，丢掉后面紧跟 `(` 的那些
 * （`toLowerCase()` / `as_ref()` / `is_some()` 都是方法，不是判据字段）。
 */
function fieldsRead(body: string): Set<string> {
  const out = new Set<string>();
  for (const m of body.matchAll(/\??\.\s*([A-Za-z_][A-Za-z0-9_]*)\s*(\(?)/g)) {
    if (m[2] !== '(') out.add(m[1]);
  }
  return out;
}

/** `wireguard_settings` / `wireguardSettings` → 同一个 key，绕开 snake↔camel 的映射细节。 */
function canonical(keys: Set<string>): string[] {
  return [...keys].map((k) => k.replace(/_/g, '').toLowerCase()).sort();
}

const TS_IS_WARP = fnBody(TS_WARP, 'export function isWarpServer(', '前端 isWarpServer');
const RUST_IS_WARP = fnBody(RUST_WARP, 'pub fn is_warp_server(', 'Rust is_warp_server');

describe('解析器自检（解析不到必须自曝，不得让后面的断言恒真）', () => {
  it('剔注释确实生效（否则锁 3 会把注释里的字段读算进去）', () => {
    expect(stripComments('// isWarpServer(server)\nfoo;')).not.toMatch(/isWarpServer/);
    expect(stripComments('/* is_warp_server */ bar;')).not.toMatch(/is_warp_server/);
  });
});

describe('锁 2：WARP 端点域名常量单一真值', () => {
  it('前端与 Rust 的 WARP_ENDPOINT_DOMAIN 逐字相等', () => {
    const m = /pub const WARP_ENDPOINT_DOMAIN:\s*&str\s*=\s*"([^"]+)"/.exec(
      stripComments(RUST_WARP)
    );
    expect(m, 'Rust 侧 WARP_ENDPOINT_DOMAIN 解析失败（改名/移走了？）').not.toBeNull();
    expect(m![1]).toBe(WARP_ENDPOINT_DOMAIN);
  });

  it('前端提示值与 Rust 的 WARP_MTU 逐字相等', () => {
    const m = /pub const WARP_MTU:\s*u32\s*=\s*(\d+)/.exec(stripComments(RUST_WARP));
    expect(m, 'Rust 侧 WARP_MTU 解析失败（改名/移走了？）').not.toBeNull();
    expect(Number(m![1])).toBe(WARP_MTU);
  });

  /**
   * `polaris-mesh` 必须 re-export config-engine 那份，不得自己再写一遍字面量。
   * 牙：在 `crates/mesh/src/warp.rs` 恢复 `pub const WARP_ENDPOINT_DOMAIN: &str = "…";` → 转红。
   */
  it('crates/mesh 不重新定义该常量（re-export，不是第二份字面量）', () => {
    const meshSrc = stripComments(RUST_MESH_WARP);
    expect(meshSrc).not.toMatch(/pub const WARP_ENDPOINT_DOMAIN\s*:/);
    expect(meshSrc).not.toMatch(/pub const WARP_MTU\s*:/);
    expect(meshSrc, 'mesh 侧应 re-export config-engine 的常量').toMatch(
      /pub use polaris_config_engine::warp::WARP_ENDPOINT_DOMAIN\s*;/
    );
  });
});

describe('锁 3：WARP 判据两侧同源', () => {
  /**
   * 牙：删掉 Rust 的 `warpDevice` 那条（或前端的），字段集不等 → 转红。
   * 反向同理：单侧新增一个判据字段（比如改看 `providerName`）也红。
   */
  it('两侧谓词读的 ServerConfig 字段集逐项相等', () => {
    expect(canonical(fieldsRead(RUST_IS_WARP))).toEqual(canonical(fieldsRead(TS_IS_WARP)));
  });
});
