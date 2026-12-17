import type { ReactElement } from 'react';

/** Two labels share one grid cell, so swapping them never changes the button width. */
export function StableLabel({ base, alt, showAlt }: { base: string; alt: string; showAlt: boolean }): ReactElement {
  return <span className="m-stable-label">
    <span aria-hidden={showAlt || undefined}>{base}</span>
    <span aria-hidden={!showAlt || undefined}>{alt}</span>
  </span>;
}
