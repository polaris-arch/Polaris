import { describe, expect, it } from 'vitest';
import { IpcError } from '@/ipc/ipc-client';
import {
  canPublishLocalImportParse,
  canPublishLocalImportFileRead,
  localImportCloseLocked,
  localImportParseErrorMessage,
  localImportPrimaryActionDisabled,
} from './local-import-parse-state';

describe('local import parse lifecycle', () => {
  const attempt = { generation: 7, input: 'old content' };

  it('deferred parse after an edit, source switch, or close has no visible continuation', () => {
    expect(canPublishLocalImportParse(attempt, {
      generation: 8, input: 'new content', hasInstance: true,
    }), 'editing invalidates the old result').toBe(false);
    expect(canPublishLocalImportParse(attempt, {
      generation: 8, input: 'old content', hasInstance: true,
    }), 'switching source invalidates even identical text').toBe(false);
    expect(canPublishLocalImportParse(attempt, {
      generation: 7, input: 'old content', hasInstance: false,
    }), 'closing invalidates both result and error toast').toBe(false);
  });

  it('concurrent file drops and a closed dialog cannot publish a stale file read', () => {
    expect(canPublishLocalImportFileRead({ generation: 4 }, {
      generation: 5, hasInstance: true,
    }), 'a newer drop supersedes the older read').toBe(false);
    expect(canPublishLocalImportFileRead({ generation: 4 }, {
      generation: 4, hasInstance: false,
    }), 'close invalidates a pending file read').toBe(false);
  });

  it('parse is visibly busy but remains closable; only import/force-load is close-locked', () => {
    expect(localImportPrimaryActionDisabled(true, false)).toBe(true);
    expect(localImportCloseLocked(false)).toBe(false);
    expect(localImportCloseLocked(true)).toBe(true);
  });

  it('only a typed Naive trust failure can show its backend reason', () => {
    const message = 'Naive import cannot preserve tls.certificate';
    expect(localImportParseErrorMessage(
      new IpcError('local_import_parse', message, 'IMPORT_NAIVE_TRUST_UNSUPPORTED'),
      'generic failure',
    )).toBe(message);
    expect(localImportParseErrorMessage(
      new IpcError('local_import_parse', message),
      'generic failure',
    )).toBe('generic failure');
  });
});
