// Canonical one-column reading order is also the order within either lane.
export const HOME_LANE_CARDS = [
  'current', 'unlock-detection', 'traffic-chart', 'traffic-composition', 'rule-hits', 'host-traffic-top',
] as const;
export type HomeLaneCard = typeof HOME_LANE_CARDS[number];

/** Cards change lane only when the VPN starts or stops, never as live content grows. */
export function homeLane(card: HomeLaneCard, active: boolean): 0 | 1 {
  return card === 'current' || card === 'unlock-detection' || card === 'rule-hits'
    || (active && card === 'traffic-composition') ? 0 : 1;
}
