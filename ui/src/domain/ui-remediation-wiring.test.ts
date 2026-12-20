import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { renderToStaticMarkup } from 'react-dom/server';
import { createElement } from 'react';
import { Segmented } from '@/components/screens/settings/Primitives';
const read = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');

describe('UI remediation boundary wiring', () => {
  it('disabled segmented control emits native disabled buttons', () => {
    const html = renderToStaticMarkup(createElement(Segmented, {
      id: 'capability', ariaLabel: 'Capability', value: 'off', disabled: true,
      options: [{ value: 'off', label: 'Off' }, { value: 'on', label: 'On' }], onChange: () => {},
    }));
    expect(html.match(/disabled=""/g)).toHaveLength(2);
  });
});

it('shared mobile form logic stays outside desktop hosts without hiding it from the audit surface', () => {
  const shared = read('shared/vpn/VpnAuthForm.tsx');
  expect(shared).not.toMatch(/from ['"][^'"]*(?:Modal|FormSheet|components\/screens)/);
  expect(shared).not.toMatch(/import ['"][^'"]+\.css/);
});
