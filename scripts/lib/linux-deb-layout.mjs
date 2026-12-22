// Installed paths already used by the Linux package verifier.
const bundleResources = '_up_/resources';
const policyMember = '/usr/share/polkit-1/actions/com.polarisarch.polaris.privacy.policy';
const policySource = '../packaging/linux/deb/com.polarisarch.polaris.privacy.policy';
// The pinned Tauri bundler reads these OS-owned sources from the app directory
// and writes them as fixed postinst/prerm members of the Debian control archive.
const controlHooks = [
  ['postInstallScript', '../packaging/linux/deb/postinst'],
  ['preRemoveScript', '../packaging/linux/deb/prerm'],
];

// The product library component is the same productName compiled by src-tauri/build.rs.
export function linuxBundleResourceRoot({ productName }) {
  if (typeof productName !== 'string' || !productName.trim() || productName === '.' || productName === '..' ||
      /[/\\\x00-\x1f]/.test(productName)) {
    throw new Error('tauri.conf.json productName must be a non-empty single path component');
  }
  return `usr/lib/${productName}/${bundleResources}`;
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
