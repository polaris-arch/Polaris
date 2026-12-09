// A regular, unsplit UIKit phone viewport can be the flat inner portrait
// canvas. Use native geometry instead of window orientation or a model name.
export function isIosInnerFlatPortrait(): boolean {
  if (typeof window === 'undefined' || document.documentElement.dataset.mobileOs !== 'ios') return false;
  const value = window.__polarisIosViewport?.value;
  return !!value && value.isPad === false && value.horizontalSizeClass === 'regular'
    && value.verticalSizeClass === 'regular' && value.verticalBarSide === 'unspecified'
    && value.multiWindow !== true && Number.isFinite(value.width) && Number.isFinite(value.height)
    && value.width > 0 && value.width <= value.height && Array.isArray(value.reservedRegions)
    && !value.reservedRegions.some((region) => region.kind === 'division');
}
