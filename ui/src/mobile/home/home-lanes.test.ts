import { describe, expect, it } from 'vitest';
import { HOME_LANE_CARDS, homeLane } from './home-lanes';

describe('home lanes', () => {
  it.each([
    [true, ['current', 'unlock-detection', 'traffic-chart'], ['traffic-composition', 'rule-hits', 'host-traffic-top']],
    [false, ['current', 'unlock-detection', 'rule-hits'], ['traffic-chart', 'traffic-composition', 'host-traffic-top']],
  ] as const)('keeps one fixed arrangement while active is %s', (active, first, second) => {
    expect(HOME_LANE_CARDS.filter(card => homeLane(card, active) === 0)).toEqual(first);
    expect(HOME_LANE_CARDS.filter(card => homeLane(card, active) === 1)).toEqual(second);
  });
});
