// Installed paths already used by the Linux package verifier.
const linuxPrefix = '_up_/resources/linux';
const policyMember = '/usr/share/polkit-1/actions/com.polarisarch.polaris.privacy.policy';
const policySource = 'linux/com.polarisarch.polaris.privacy.policy';
const controlHooks = [
  ['postInstallScript', 'linux/polaris-postinst'],
  ['preRemoveScript', 'linux/polaris-prerm'],
];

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
