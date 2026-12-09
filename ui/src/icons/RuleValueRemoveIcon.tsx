import type { SVGProps } from 'react';

/** Existing minus glyph, not the trash glyph for deleting the whole rule. */
export function RuleValueRemoveIcon(props: SVGProps<SVGSVGElement>) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2}
    aria-hidden="true" focusable="false" {...props}><path d="M6 12h12" /></svg>;
}
