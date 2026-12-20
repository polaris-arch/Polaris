import type { SVGProps } from 'react';

// Existing LogsScreen glyphs shared with the mobile Operations card.
const paths = {
  'diagnostic': <><path d="M9 3h6M10 3v6l-5 8a2 2 0 001.7 3h10.6a2 2 0 001.7-3l-5-8V3" /><path d="M8 14h8" /></>,
  'export': <><path d="M12 15V4M8 8l4-4 4 4M4 19h16" /></>,
  'follow': <><path d="M12 5v14M6 13l6 6 6-6" /></>,
  'redact': <><rect x="5" y="11" width="14" height="9" rx="2" /><path d="M8 11V8a4 4 0 018 0v3" /></>,
  'copy': <><rect x="9" y="9" width="11" height="11" rx="2" /><path d="M5 15V5a2 2 0 012-2h10" /></>,
  'clear': <><path d="M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13" /></>,
  'legacy-delete': <><path d="M4 7h16M6 7l1 13h10l1-13M9 7V4h6v3" /></>,
} as const;

export function LogActionIcon({ kind, ...svg }: SVGProps<SVGSVGElement> & { kind: keyof typeof paths }) {
  return <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" {...svg}>{paths[kind]}</svg>;
}
