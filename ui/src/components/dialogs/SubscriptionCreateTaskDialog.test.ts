import { describe, expect, it, vi } from 'vitest';
import type { SubscriptionCreateResult } from '@/contracts/subscription-create-operation';
import { settleSubscriptionCreateCompletion } from '@/contracts/subscription-create-operation';
import { subscriptionCreateTaskCloseLocked } from './SubscriptionCreateTaskDialog';

const result = {
  subscription: { id: 'sub-1', name: 'Example', url: 'https://example.test/sub', autoUpdate: false, createdAt: '2026-12-05' },
  nodeCount: 1,
  addedServers: 1,
} as SubscriptionCreateResult;

describe('subscription create recovery task close gate', () => {
  it('succeeded 的首个 render 已封锁 X/ESC/scrim/footer，不能等 effect 设置 settling 才锁', () => {
    expect(subscriptionCreateTaskCloseLocked({
      phase: 'succeeded', cancelling: false, settling: false,
    })).toBe(true);
  });

  it('deferred force-load 后若 task 已卸载，不抢占公告；重建可再次发布', () => {
    const claimAnnouncement = vi.fn(() => true);
    const input = { result, publishedSubscriptions: [{ id: 'sub-1' }], claimAnnouncement };
    expect(settleSubscriptionCreateCompletion({ ...input, hasInstance: () => false })).toEqual({ status: 'gone' });
    expect(claimAnnouncement).not.toHaveBeenCalled();
    expect(settleSubscriptionCreateCompletion({ ...input, hasInstance: () => true }))
      .toEqual({ status: 'finalized', toastKey: 'sub.added' });
  });

  it('未发布到 store 时不抢占公告、不调 onPublished', () => {
    const claimAnnouncement = vi.fn(() => true);
    const onPublished = vi.fn();
    for (const publishedSubscriptions of [undefined, [], [{ id: 'other' }]]) {
      expect(settleSubscriptionCreateCompletion({
        result, publishedSubscriptions, hasInstance: () => true, claimAnnouncement, onPublished,
      })).toEqual({ status: 'unpublished' });
    }
    expect(claimAnnouncement).not.toHaveBeenCalled();
    expect(onPublished).not.toHaveBeenCalled();
  });

  it('partial 用 sub.addedPartial；公告被别的面板抢占时无文案；onPublished 先于抢占', () => {
    const order: string[] = [];
    const base = { publishedSubscriptions: [{ id: 'sub-1' }], hasInstance: () => true };
    expect(settleSubscriptionCreateCompletion({
      ...base, result: { ...result, partial: true }, claimAnnouncement: () => true,
    })).toEqual({ status: 'finalized', toastKey: 'sub.addedPartial' });
    expect(settleSubscriptionCreateCompletion({
      ...base, result, claimAnnouncement: () => { order.push('claim'); return false; },
      onPublished: () => order.push('published'),
    })).toEqual({ status: 'finalized', toastKey: null });
    expect(order).toEqual(['published', 'claim']);
  });
});
