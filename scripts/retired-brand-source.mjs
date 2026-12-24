import { lstatSync } from 'node:fs';
import { join } from 'node:path';

const BRAND_SOURCE = 'assets/branding/polaris-logo.svg';
const RETIRED_MIRRORS = [
  'src-tauri/icons/polaris-logo.svg',
  'ui/public/polaris-logo.svg',
];

const TRAY_MASTER_NAMES = ['connecting', 'error', 'filled', 'outline'];

// Authored source admission only: no render, resource copy, or archive check.
// lstat rejects even dangling links at retired paths.
export function verifyRetiredBrandSource(root) {
  for (const path of RETIRED_MIRRORS) {
    if (lstatSync(join(root, path), { throwIfNoEntry: false }) !== undefined) {
      throw Error(`Retired R01 brand source must not exist: ${path}`);
    }
  }
  const source = lstatSync(join(root, BRAND_SOURCE), { throwIfNoEntry: false });
  if (!source?.isFile() || source.size === 0) {
    throw Error(`R01 requires the nonempty shared brand source: ${BRAND_SOURCE}`);
  }
  for (const kind of TRAY_MASTER_NAMES) {
    const leaf = `tray-star-${kind}.svg`;
    const retired = `src-tauri/icons/${leaf}`;
    if (lstatSync(join(root, retired), { throwIfNoEntry: false }) !== undefined) {
      throw Error(`Retired tray artwork source must not exist: ${retired}`);
    }
    const canonical = `assets/branding/tray/${leaf}`;
    const master = lstatSync(join(root, canonical), { throwIfNoEntry: false });
    if (!master?.isFile() || master.size === 0) {
      throw Error(`Tray artwork requires the nonempty shared master: ${canonical}`);
    }
  }
}
