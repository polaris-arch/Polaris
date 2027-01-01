import { lstatSync } from 'node:fs';
import { join } from 'node:path';

const BRAND_SOURCE = 'assets/branding/polaris-logo.svg';
const TRAY_SOURCE = 'assets/branding/tray/tray-star-filled.svg';

// Authored source admission only: no render, resource copy, or archive check.
export function verifyBrandSource(root, { desktop = false } = {}) {
  const source = lstatSync(join(root, BRAND_SOURCE), { throwIfNoEntry: false });
  if (!source?.isFile() || source.size === 0) {
    throw Error(`R01 requires the nonempty shared brand source: ${BRAND_SOURCE}`);
  }
  if (desktop) {
    const tray = lstatSync(join(root, TRAY_SOURCE), { throwIfNoEntry: false });
    if (!tray?.isFile() || tray.size === 0) {
      throw Error(`Tray artwork requires the nonempty shared master: ${TRAY_SOURCE}`);
    }
  }
}
