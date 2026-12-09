/** Current custom-rule order: known persisted ids first, then new/unlisted ids. */
export function currentRuleOrder(ruleIds: readonly string[], persistedOrder: readonly string[]): string[] {
  const members = new Set(ruleIds);
  return [...new Set([...persistedOrder.filter((id) => members.has(id)), ...ruleIds])];
}

/** Transient add command only; placement is not a persisted Rule property. */
export type RulePlacement =
  | { kind: 'first' }
  | { kind: 'last' }
  | { kind: 'before'; ruleId: string }
  | { kind: 'after'; ruleId: string };

export function insertRuleInOrder(
  current: readonly string[], newId: string, placement: RulePlacement,
): string[] | null {
  const ids = current.filter((id) => id !== newId);
  const at = placement.kind === 'first' ? 0
    : placement.kind === 'last' ? ids.length
    : ids.indexOf(placement.ruleId);
  if (at < 0) return null;
  ids.splice(placement.kind === 'after' ? at + 1 : at, 0, newId);
  return ids;
}
