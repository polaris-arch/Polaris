// Stable paths of the shipped desktop carriers. A new producer can implement
// this layout without using the framework that originally generated it.
const coreKeys = new Set(['linux', 'win', 'mac-arm64', 'mac-x64']);

export function desktopBundleCoreDirectory(coreKey) {
  return `_up_/${coreDirectory(coreKey)}`;
}

function coreDirectory(coreKey) {
  if (!coreKeys.has(coreKey)) throw new Error('Invalid desktop release platform');
  return `resources/${coreKey}`;
}

export function desktopBundleResources(config, coreKey) {
  return [...config.bundle.resources, `../${coreDirectory(coreKey)}/`];
}

export function desktopBundleReleaseRows(coreKey, releaseMembers) {
  const directory = desktopBundleCoreDirectory(coreKey);
  if (!Array.isArray(releaseMembers) || new Set(releaseMembers).size !== releaseMembers.length ||
      releaseMembers.some(name =>
        typeof name !== 'string' || !name.startsWith('core-release/') || /[\\\x00-\x1f]/.test(name) ||
        name.split('/').some(part => !part || part === '.' || part === '..'))) {
    throw new Error('Invalid desktop release resource member');
  }
  return releaseMembers.map(id => ({ id, member: `${directory}/${id}` }));
}
