// The existing Web display preference has one storage key. An upgrade reader
// must distinguish an explicit off from missing, unreadable or invalid data.
export const LOG_MASK_PREFERENCE_KEY = 'polaris.logRedactSensitive';

type LegacyLogMaskPreference =
  | 'always-mask'
  | 'mask-when-locked'
  | 'missing'
  | 'unavailable'
  | 'invalid';

export interface LegacyLogMaskHandoff {
  schema: 'polaris.log-mask.v1';
  preference: LegacyLogMaskPreference;
}

/** Read only the existing key. Produce no raw value, settings, or log rows. */
export function readLegacyLogMaskHandoff(
  getItem: (key: string) => string | null = (key) => localStorage.getItem(key),
): LegacyLogMaskHandoff {
  let preference: LegacyLogMaskPreference;
  try {
    const raw = getItem(LOG_MASK_PREFERENCE_KEY);
    switch (raw) {
      case 'true':
        preference = 'always-mask';
        break;
      case 'false':
        preference = 'mask-when-locked';
        break;
      case null:
        preference = 'missing';
        break;
      default:
        preference = 'invalid';
    }
  } catch {
    preference = 'unavailable';
  }
  return { schema: 'polaris.log-mask.v1', preference };
}
