import { describe, expect, it } from 'vitest';
import { HOME_LANE_CARDS, balanceHomeLanes, type HomeLaneHeights } from './home-lanes';

const heights = (left: number[], right: number[]): HomeLaneHeights => Object.fromEntries(
  HOME_LANE_CARDS.map((card, i) => [card, [left[i], right[i]]]),
) as unknown as HomeLaneHeights;

describe('home lane balance', () => {
  it('leaves the connection and detection at the start of the same lane', () => {
    const plan = balanceHomeLanes(heights([171, 194, 172, 77, 77, 97], [171, 194, 172, 77, 77, 97]), false, 10);
    expect(HOME_LANE_CARDS.filter(card => plan[card] === 0)).toEqual(['current', 'unlock-detection']);
    expect(HOME_LANE_CARDS.filter(card => plan[card] === 1)).toEqual([
      'traffic-chart', 'traffic-composition', 'rule-hits', 'host-traffic-top',
    ]);
  });

  it('packs the smaller cards by actual lane dimensions and keeps their reading order', () => {
    const plan = balanceHomeLanes(heights([154, 149, 182, 77, 77, 97], [154, 149, 182, 77, 77, 97]), false, 10);
    expect(HOME_LANE_CARDS.filter(card => plan[card] === 0)).toEqual(['current', 'unlock-detection', 'rule-hits']);
    expect(HOME_LANE_CARDS.filter(card => plan[card] === 1)).toEqual(['traffic-chart', 'traffic-composition', 'host-traffic-top']);
  });

  it('anchors live trend in the other lane', () => {
    const plan = balanceHomeLanes(heights([154, 149, 172, 131, 159, 426], [154, 149, 182, 131, 178, 426]), true, 10);
    expect(plan['traffic-chart']).toBe(1);
    expect(plan['host-traffic-top']).toBe(1);
    expect(plan['rule-hits']).toBe(0);
  });
});
