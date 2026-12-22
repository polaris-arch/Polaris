import type { PopupAction } from '@/contracts/types/update';

const decimal = /^[1-9][0-9]{0,19}$/;

function receiptParts(receipt: unknown): [string, string, string] | undefined {
  if (typeof receipt !== 'string') return;
  const [generation, publication, invitation, extra] = receipt.split(':');
  if (generation && publication && invitation && extra === undefined
    && [generation, publication, invitation].every((part) => decimal.test(part))) {
    return [generation, publication, invitation];
  }
}

/** Do not let late events replace the displayed publication or change its window. */
export function isNewPopupPublication(incoming: unknown, current?: string): boolean {
  const next = receiptParts(incoming);
  if (!next) return false;
  const previous = receiptParts(current);
  if (!previous) return true;
  if (next[0] !== previous[0]) return false;
  // Decimal comparison avoids JavaScript losing the precision of a Rust u64.
  return next[1].length > previous[1].length
    || (next[1].length === previous[1].length && next[1] > previous[1]);
}

export function popupActionArgs(
  action: PopupAction,
  frameReceipt?: string,
  bootstrapMissing = false,
): { action: PopupAction; frameReceipt?: string; bootstrapMissing?: true } | undefined {
  if (typeof frameReceipt === 'string' && receiptParts(frameReceipt)) return { action, frameReceipt };
  if (frameReceipt === undefined && bootstrapMissing && action === 'close') {
    return { action, bootstrapMissing: true };
  }
}
