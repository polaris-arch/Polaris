// The desktop tip and the mobile definition list describe the same system rules.
export const DNS_SYSTEM_RULES = [
  { scope: 'rules.dnsWorkspace.systemRuleNodeTitle', action: 'rules.dnsWorkspace.systemRuleNodeAction' },
  { scope: 'rules.dnsWorkspace.systemRuleBootstrapTitle', action: 'rules.dnsWorkspace.systemRuleBootstrapAction' },
  { scope: 'rules.dnsWorkspace.systemRuleLocalTitle', action: 'rules.dnsWorkspace.systemRuleLocalAction' },
] as const;
