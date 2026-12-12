import { describe, expect, it } from 'vitest';
import { parseProcessNames } from './process-selection';
import { formatConditionValues } from './rule-cond';

describe('process selection normalization', () => {
  it('preserves commas when appending lines to a selection and removes exact duplicates', () => {
    const picked = formatConditionValues('processName', ['Desk,Notes', 'Desk Notes']);
    expect(parseProcessNames(picked + '\r\n desk,notes \r\nDesk,Notes\n\n')).toEqual([
      'Desk,Notes',
      'Desk Notes',
      'desk,notes',
    ]);
  });
});
