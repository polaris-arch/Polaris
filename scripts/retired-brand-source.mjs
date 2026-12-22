import { lstatSync } from 'node:fs';
import { join } from 'node:path';

const BRAND_SOURCE = 'assets/branding/polaris-logo.svg';
const RETIRED_MIRRORS = [
  'src-tauri/icons/polaris-logo.svg',
  'ui/public/polaris-logo.svg',
];

// R01 source admission only, not an archive inventory check. lstat rejects
// even dormant links (including dangling links) at either retired leaf.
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
}
