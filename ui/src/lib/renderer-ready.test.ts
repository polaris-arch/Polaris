/**
 * W27：主窗 ready 必须描述“真实页面已提交”，不能描述 App 外壳已提交。行为门锁文档级去重。
 */

import { beforeEach, describe, expect, it, vi } from 'vitest';

const invokeMock = vi.hoisted(() => vi.fn());

vi.mock('@tauri-apps/api/core', () => ({ invoke: invokeMock }));

beforeEach(() => {
  invokeMock.mockReset();
  invokeMock.mockResolvedValue(undefined);
  vi.resetModules();
});

describe('renderer-ready 文档级出口', () => {
  it('同一文档的重复 commit 只回报一次', async () => {
    const { reportRendererReady } = await import('./renderer-ready');
    reportRendererReady();
    reportRendererReady();
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith('renderer_ready');
  });

  it('IPC 失败后解除去重，后续兜底仍可补发', async () => {
    invokeMock.mockRejectedValueOnce(new Error('transport down'));
    const { reportRendererReady } = await import('./renderer-ready');
    reportRendererReady();
    await Promise.resolve();
    reportRendererReady();
    expect(invokeMock).toHaveBeenCalledTimes(2);
  });
});
