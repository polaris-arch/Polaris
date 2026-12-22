import { describe, expect, it, vi } from 'vitest';
import { LOG_MASK_PREFERENCE_KEY, readLegacyLogMaskHandoff } from './log-mask-preference';

describe('legacy Logs masking preference handoff', () => {
  it.each([
    ['true', 'always-mask'],
    ['false', 'mask-when-locked'],
    [null, 'missing'],
    ['TRUE', 'invalid'],
    ['', 'invalid'],
    ['opaque', 'invalid'],
  ])('maps %j without transferring raw data', (value, preference) => {
    const read = vi.fn(() => value);
    expect(readLegacyLogMaskHandoff(read)).toEqual({ schema: 'polaris.log-mask.v1', preference });
    expect(read).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledWith(LOG_MASK_PREFERENCE_KEY);
  });

  it('does not turn storage denial into explicit off', () => {
    const read = vi.fn(() => { throw new Error('inert storage denial'); });
    expect(readLegacyLogMaskHandoff(read)).toEqual({
      schema: 'polaris.log-mask.v1', preference: 'unavailable',
    });
    expect(read).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledWith(LOG_MASK_PREFERENCE_KEY);
  });
});
