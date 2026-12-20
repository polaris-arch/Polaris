import { describe, expect, it } from 'vitest';
import { placeUpperRailPopup } from './rail-popup-layout';

describe('upper rail popup', () => {
  it.each([
    [300, 16, 710, 240, 180], // center on the action
    [82, 16, 360, 240, 82], // prefer down when there is no centered fit above
    [330, 16, 360, 240, 90], // prefer up near the bottom
    [120, 16, 360, 290, 16], // fit whole surface using both sides
    [210, 16, 360, 500, 16], // scroll only when the whole safe viewport is too short
  ])('places center %s in [%s, %s] for %s px at %s', (center, top, bottom, height, y) => {
    expect(placeUpperRailPopup(center, top, bottom, height)).toEqual({ y, maxHeight: bottom - top });
  });
});
