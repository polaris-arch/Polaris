import { readFileSync } from 'node:fs';
import { join } from 'node:path';

// Recognize the literal fields in these reviewed Cargo tables. Do not
// silently pick a second version or invoke Cargo/dependency resolution.
function cargoTable(toml, name) {
  const starts = [...toml.matchAll(/^[ \t]*\[([^\]\r\n]+)\][ \t]*(?:#[^\r\n]*)?\r?$/gmu)];
  const indexes = starts.flatMap((match, index) => match[1] === name ? [index] : []);
  if (indexes.length !== 1) throw new Error(`Cargo.toml must have exactly one [${name}] table`);
  const index = indexes[0], table = starts[index];
  return toml.slice(table.index + table[0].length, starts[index + 1]?.index ?? toml.length);
}

function isVersion(value) {
  if (typeof value !== 'string' || value.length > 128) return false;
  const parts = /^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/u.exec(value);
  return parts !== null && !parts[1]?.split('.').some(identifier => /^0[0-9]+$/u.test(identifier));
}

export function cargoDesktopAppVersion(workspace, app) {
  const rootFields = [...cargoTable(workspace, 'workspace.package').matchAll(/^[ \t]*version\b[^\r\n]*/gmu)];
  const appFields = [...cargoTable(app, 'package').matchAll(/^[ \t]*version\b[^\r\n]*/gmu)];
  const literal = /^[ \t]*version[ \t]*=[ \t]*(?:"([^"\r\n]+)"|'([^'\r\n]+)')[ \t]*(?:#[^\r\n]*)?$/u.exec(rootFields[0]?.[0] ?? '');
  const value = literal?.[1] ?? literal?.[2];
  if (rootFields.length !== 1 || !isVersion(value)) throw new Error('Cargo [workspace.package] must declare one literal App version');
  if (appFields.length !== 1 || !/^[ \t]*version[ \t]*\.[ \t]*workspace[ \t]*=[ \t]*true[ \t]*(?:#[^\r\n]*)?$/u.test(appFields[0][0])) {
    throw new Error('Desktop App Cargo [package] must inherit the workspace version');
  }
  return value;
}

export function readDesktopAppVersion(root) {
  return cargoDesktopAppVersion(readFileSync(join(root, 'Cargo.toml'), 'utf8'),
    readFileSync(join(root, 'src-tauri/Cargo.toml'), 'utf8'));
}

// Only packagers still using the legacy bundle metadata need this mirror.
export function verifyLegacyDesktopAppVersion(nativeVersion, config) {
  if (config?.version !== nativeVersion) {
    throw new Error(`Desktop bundle version differs: Cargo=${nativeVersion}, legacy bundle=${JSON.stringify(config?.version)}`);
  }
}
