import type { ReactNode } from 'react';

export function DiagnosticRow({ label, children }: { label: ReactNode; children: ReactNode }) {
  return <div className="diagnostic-row"><dt>{label}</dt><dd>{children}</dd></div>;
}

export function DiagnosticStatus({ tone = 'neutral', children }: {
  tone?: 'ok' | 'warn' | 'err' | 'neutral'; children: ReactNode;
}) {
  return <span className="diagnostic-status" data-tone={tone}>
    {tone !== 'neutral' && <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor"
      strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d={tone === 'ok' ? 'm3 8 3 3 7-7' : tone === 'err' ? 'm4 4 8 8m0-8-8 8' : 'M8 3v6m0 3v.1'} />
    </svg>}{children}
  </span>;
}

/** Installation evidence only. Unavailable is not a failed verification. */
export function coreVerificationTone(state: string | null): 'ok' | 'warn' | 'err' | 'neutral' {
  return state === 'present' ? 'ok' : state === 'invalid' ? 'err' : state === 'absent' ? 'warn' : 'neutral';
}

/** Preserve producer line breaks without guessing the structure of free-form output. */
export function DiagnosticDetail({ children }: { children: string }) {
  return <pre className="diagnostic-detail" dir="auto">{children}</pre>;
}
