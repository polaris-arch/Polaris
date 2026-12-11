import type { TFunction } from 'i18next';

/** Translate app copy at render time while preserving literal user and diagnostic text. */
export type ConfirmText = string | ((t: TFunction) => string);

export function resolveConfirmText(text: ConfirmText, t: TFunction): string {
  return typeof text === 'function' ? text(t) : text;
}
