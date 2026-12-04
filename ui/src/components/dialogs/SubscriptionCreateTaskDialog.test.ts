import { describe, expect, it } from 'vitest';
import {
  subscriptionCreateTaskCloseLocked,
  subscriptionCreatePublicationCanFinalize,
} from './SubscriptionCreateTaskDialog';

describe('subscription create recovery task close gate', () => {
  it('succeeded 的首个 render 已封锁 X/ESC/scrim/footer，不能等 effect 设置 settling 才锁', () => {
    expect(subscriptionCreateTaskCloseLocked({
      phase: 'succeeded', cancelling: false, settling: false,
    })).toBe(true);
  });

  it('deferred force-load 后若 task 已卸载，不消费 handled；重建可再次发布', () => {
    expect(subscriptionCreatePublicationCanFinalize(true, false)).toBe(false);
    expect(subscriptionCreatePublicationCanFinalize(true, true)).toBe(true);
  });
});
