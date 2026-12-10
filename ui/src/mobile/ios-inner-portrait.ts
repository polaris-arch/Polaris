// A sufficiently wide, unsplit UIKit phone viewport can be the inner portrait
// canvas even if UIKit labels its horizontal size class compact.
export function isIosInnerFlatPortrait(): boolean {
  if (typeof window === 'undefined' || document.documentElement.dataset.mobileOs !== 'ios') return false;
  const value = window.__polarisIosViewport?.value;
  return !!value && value.isPad === false && (value.horizontalSizeClass === 'regular' || (value.horizontalSizeClass === 'compact' &&
      value.width - (value.left ?? 0) - (value.right ?? 0) >= 600))
    && value.verticalSizeClass === 'regular' && value.verticalBarSide === 'unspecified'
    && value.multiWindow !== true && Number.isFinite(value.width) && Number.isFinite(value.height)
    && value.width > 0 && value.width <= value.height && Array.isArray(value.reservedRegions)
    && !value.reservedRegions.some((region) => region.kind === 'division');
}
