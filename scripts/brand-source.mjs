import { lstatSync } from 'node:fs';
import { join } from 'node:path';

const BRAND_SOURCE = 'assets/branding/polaris-logo.svg';
const TRAY_MASTER_NAMES = ['connecting', 'error', 'filled', 'outline'];

// Authored source admission only: no render, resource copy, or archive check.
export function verifyBrandSource(root) {
  const source = lstatSync(join(root, BRAND_SOURCE), { throwIfNoEntry: false });
  if (!source?.isFile() || source.size === 0) {
    throw Error(`R01 requires the nonempty shared brand source: ${BRAND_SOURCE}`);
  }
  for (const kind of TRAY_MASTER_NAMES) {
    const leaf = `tray-star-${kind}.svg`;
    const canonical = `assets/branding/tray/${leaf}`;
    const master = lstatSync(join(root, canonical), { throwIfNoEntry: false });
    if (!master?.isFile() || master.size === 0) {
      throw Error(`Tray artwork requires the nonempty shared master: ${canonical}`);
    }
  }
}
