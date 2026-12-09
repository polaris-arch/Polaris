// Canonical one-column reading order is also the order within either lane.
export const HOME_LANE_CARDS = [
  'current', 'unlock-detection', 'traffic-chart', 'traffic-composition', 'rule-hits', 'host-traffic-top',
] as const;
export type HomeLaneCard = typeof HOME_LANE_CARDS[number];
export type HomeLanePlan = Readonly<Record<HomeLaneCard, 0 | 1>>;
export type HomeLaneHeights = Readonly<Record<HomeLaneCard, readonly [number, number]>>;

/** Keep the controls together; balance the rest by known card height, not device names. */
export function balanceHomeLanes(heights: HomeLaneHeights, active: boolean, gap: number): HomeLanePlan {
  const totals = [0, 0];
  const plan = {} as Record<HomeLaneCard, 0 | 1>;
  const put = (card: HomeLaneCard, lane: 0 | 1) => {
    plan[card] = lane;
    totals[lane] += heights[card][lane] + gap;
  };
  put('current', 0);
  put('unlock-detection', 0);
  if (active) put('traffic-chart', 1);
  const rest = HOME_LANE_CARDS.filter(card => !(card in plan));
  rest.sort((a, b) => Math.max(...heights[b]) - Math.max(...heights[a]));
  for (const card of rest) {
    put(card, totals[1] + heights[card][1] < totals[0] + heights[card][0] - 0.5 ? 1 : 0);
  }
  return plan;
}
