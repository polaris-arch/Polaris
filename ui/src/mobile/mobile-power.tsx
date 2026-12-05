import type { ReactElement } from 'react';
import type { ProxyStatus } from '@/contracts/types';
import type { CoreLifecycle } from './home/view-model';

export function mobileCoreLifecycle(
  status: ProxyStatus | null,
  starting: boolean,
  stopping: boolean,
  checking: boolean,
  errorCode = status?.errorCode,
): CoreLifecycle {
  if (starting || status?.starting) return 'starting';
  if (stopping) return 'stopping';
  if (status?.running) return 'running';
  if (checking) return 'checking';
  return errorCode === undefined ? 'stopped' : 'error';
}

export function MobilePowerGlyph({ stop = false }: { stop?: boolean }): ReactElement {
  return (
    <svg className="h-acticon" viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth="1.8" aria-hidden="true">
      {stop ? <rect x="6" y="6" width="12" height="12" rx="3" />
        : <path d="M12 3v9M6.5 6.8a7 7 0 108.9 0" strokeLinecap="round" />}
    </svg>
  );
}
