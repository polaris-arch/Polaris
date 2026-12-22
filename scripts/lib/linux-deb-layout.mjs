// Installed paths already used by the Linux package verifier.
const bundleResources = '_up_/resources';
const linuxPrefix = `${bundleResources}/linux`;
const policyMember = '/usr/share/polkit-1/actions/com.polarisarch.polaris.privacy.policy';
const policySource = 'linux/com.polarisarch.polaris.privacy.policy';
const controlHooks = [
  ['postInstallScript', 'linux/polaris-postinst'],
  ['preRemoveScript', 'linux/polaris-prerm'],
];

// The product library component is the same productName compiled by src-tauri/build.rs.
export function linuxBundleResourceRoot({ productName }) {
  if (typeof productName !== 'string' || !productName.trim() || productName === '.' || productName === '..' ||
      /[/\\\x00-\x1f]/.test(productName)) {
    throw new Error('tauri.conf.json productName must be a non-empty single path component');
  }
  return `usr/lib/${productName}/${bundleResources}`;
}

// Relative to the product library directory, in both DEB and AppImage.
export function linuxReleaseResourceRows(releaseMembers) {
  if (new Set(releaseMembers).size !== releaseMembers.length || releaseMembers.some(name =>
    typeof name !== 'string' || !name.startsWith('core-release/') || /[\\\x00-\x1f]/.test(name) ||
    name.split('/').some(part => !part || part === '.' || part === '..'))) {
    throw new Error('Invalid Linux release resource member');
  }
  return releaseMembers.map(id => ({ id, member: `${linuxPrefix}/${id}` }));
}

export function linuxDebBindingViolations(config) {
  const deb = config.bundle?.linux?.deb;
  const violations = controlHooks.filter(([key, source]) => deb?.[key] !== source)
    .map(([key, source]) => `bundle.linux.deb.${key} must use "${source}"`);
  if (deb?.files?.[policyMember] !== policySource) {
    violations.push(`bundle.linux.deb.files must bind "${policyMember}" to "${policySource}"`);
  }
  return violations;
}
