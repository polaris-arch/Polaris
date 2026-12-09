import { describe, expect, it } from 'vitest';
import type { Rule } from '@/contracts/types';
import { dnsResourceRules, resourceRefs } from './ResourceRefsHoverCard';

const resourceRule = (remarks: string, enabled = true): Rule => ({
  id: remarks, type: 'ruleSet', values: ['res:geosite-demo'], action: 'proxy', enabled, remarks,
});

describe('rule resource references across routing and DNS', () => {
  const legacy = [resourceRule('shared')];
  const route = [resourceRule('route')];
  const dns = [resourceRule('dns'), resourceRule('disabled', false)];
  const list = (rules: Rule[], dnsRules: readonly Rule[]) =>
    resourceRefs('geosite-demo', rules, [], [], undefined, dnsRules);

  it('shows each enabled independent DNS reference with its own kind', () => {
    expect(list(route, dns)).toEqual([{ kind: 'route', label: 'route' }, { kind: 'dns', label: 'dns' }]);
  });

  it('counts a common legacy plane once but keeps a distinct DNS fallback', () => {
    expect(list(legacy, dnsResourceRules({ policyRules: legacy }, []))).toEqual([
      { kind: 'route', label: 'shared' },
    ]);
    expect(list(route, dnsResourceRules({ trafficRules: route, policyRules: legacy }, []))).toEqual([
      { kind: 'route', label: 'route' }, { kind: 'dns', label: 'shared' },
    ]);
  });

  it('respects an explicitly empty or staged DNS plane instead of falling back', () => {
    expect(dnsResourceRules({ trafficRules: route, policyRules: legacy, dnsRules: [] }, [])).toEqual([]);
    expect(dnsResourceRules({ policyRules: legacy }, dns)).toBe(dns);
  });
});
