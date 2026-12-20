/**
 * 网络场景命中态（N4）事件名两侧逐字一致：`ipc-channels.ts` 与 Rust `events.rs` 各写一份字符串，
 * 漂了订阅静默收不到。
 */
import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { IPC_CHANNELS } from '@/domain/ipc-channels';

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), 'utf8');

describe('网络场景命中态：事件名', () => {
  it('事件名与 Rust events.rs 逐字一致', () => {
    const rust = read('../../../src-tauri/src/events.rs');
    const m = rust.match(/EVENT_NETWORK_PROFILE_MATCH_CHANGED:\s*&str\s*=\s*"([^"]+)"/);
    expect(m, 'events.rs 缺 EVENT_NETWORK_PROFILE_MATCH_CHANGED').not.toBeNull();
    expect(IPC_CHANNELS.EVENT_NETWORK_PROFILE_MATCH_CHANGED).toBe(m![1]);
  });
});
