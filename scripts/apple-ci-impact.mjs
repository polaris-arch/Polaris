import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

// Orthogonal to desktop package/Android selection: shared source and final
// iOS link changes require the real unsigned App+PacketTunnel build.
export function appleRequired(paths, full = false) {
  return full || paths.some((path) => {
    if (typeof path !== 'string' || path.startsWith('/') || path.includes('..') || path.includes('\\')) {
      throw new Error('Apple impact requires normalized repository paths');
    }
    // This module and its entry points are compiled only on Linux.
    if (path === 'src-tauri/src/deb_removal.rs') return false;
    return ['Cargo.toml', 'Cargo.lock', '.cargo/config.toml', 'NOTICE', 'LICENSE', 'THIRD-PARTY-LICENSES.md'].includes(path)
      || ['crates/', 'ui/', 'vendor/', 'resources/data/', 'src-tauri/src/', 'src-tauri/capabilities/', 'src-tauri/gen/apple/',
        'scripts/mobile-core/'].some((prefix) => path.startsWith(prefix))
      || /^src-tauri\/(?:Cargo\.toml|build\.rs|tauri(?:\.ios)?\.conf\.json)$/.test(path)
      || ['.github/workflows/apple.yml', '.github/workflows/release-risk.yml',
        'scripts/apple-ci-impact.mjs', 'scripts/classify-ci-impact.mjs',
        'scripts/apple-carrier.mjs', 'scripts/fetch-dashboard.mjs', 'scripts/fetch-protoc.mjs',
        'scripts/lib/extract-zip.mjs', 'scripts/lib/bounded-download.mjs', 'scripts/gate-node-test.mjs'].includes(path);
  });
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const paths = readFileSync(0, 'utf8').split('\0').filter(Boolean);
  console.log(appleRequired(paths, process.argv.includes('--full')));
}
