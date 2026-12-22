import { describe, expect, it } from 'vitest';
import { isNewPopupPublication, popupActionArgs } from './publication';

describe('the existing popup publication receipt', () => {
  it('preserves all digits and rejects replays, older publications and a different window', () => {
    const previous = '7:18446744073709551614:2';
    const current = '7:18446744073709551615:2';
    expect(isNewPopupPublication(current, previous)).toBe(true);
    expect(isNewPopupPublication(previous, current)).toBe(false);
    expect(isNewPopupPublication(current, current)).toBe(false);
    expect(isNewPopupPublication('8:1:1', current)).toBe(false);
    expect(popupActionArgs('update', current)).toEqual({ action: 'update', frameReceipt: current });
  });

  it('keeps multiple progress publications with the same invitation in order', () => {
    let rendered = '7:8:6';
    const received = ['7:9:6', '7:9:6', '7:8:6', '7:10:6', '7:12:6', '7:11:6'];
    const decisions = received.map((next) => {
      const accept = isNewPopupPublication(next, rendered);
      if (accept) rendered = next;
      return accept;
    });
    expect(decisions).toEqual([true, false, false, true, true, false]);
    expect(popupActionArgs('close', rendered, true)).toEqual({ action: 'close', frameReceipt: '7:12:6' });
  });

  it('keeps missing-bootstrap Escape separate from every regular action', () => {
    expect(popupActionArgs('close', undefined, true)).toEqual({ action: 'close', bootstrapMissing: true });
    expect(popupActionArgs('close')).toBeUndefined();
    expect(popupActionArgs('close', 'invalid', true)).toBeUndefined();
    for (const action of ['update', 'retry', 'skip', 'viewLog', 'later', 'cancel', 'manualDownload'] as const) {
      expect(popupActionArgs(action, undefined, true)).toBeUndefined();
    }
  });
});
