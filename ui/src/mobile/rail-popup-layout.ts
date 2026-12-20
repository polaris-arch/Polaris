/** Vertical placement beside an action above a low navigation rail. */
export function placeUpperRailPopup(center: number, top: number, bottom: number, contentHeight: number) {
  const maxHeight = Math.max(0, bottom - top);
  const height = Math.min(contentHeight, maxHeight);
  const centered = center - height / 2;
  // Flip only if the opposite side fits the whole surface. Otherwise keep the
  // surface inside both edges; it scrolls only when the viewport itself is short.
  const y = centered < top && center + height <= bottom ? center
    : centered + height > bottom && center - height >= top ? center - height
    : Math.min(Math.max(centered, top), bottom - height);
  return { y, maxHeight };
}
