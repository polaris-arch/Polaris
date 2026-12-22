// Source paths are relative to the live producer's app directory; destinations to .app/Contents.
export const macosInfoOverrideSource = '../packaging/macos-metadata/Info.macos.plist';

export function macosInfoOverrideViolations(config) {
  return config.bundle?.macOS?.infoPlist === macosInfoOverrideSource ? []
    : [`bundle.macOS.infoPlist must bind "${macosInfoOverrideSource}"`];
}

const locales = ['en', 'zh-Hans', 'zh-Hant', 'ru', 'fa'];

export const macosInfoLocalizationRows = Object.freeze(locales.map(locale => {
  const resource = `${locale}.lproj/InfoPlist.strings`;
  return Object.freeze({
    locale,
    source: `../packaging/macos-localizations/${resource}`,
    destination: `Resources/${resource}`,
    resource,
  });
}));

// Check the existing producer's bindings without imposing rules on unrelated
// overrides. The installed .app inventory separately checks the destinations.
export function macosInfoLocalizationViolations(config) {
  const files = config.bundle?.macOS?.files;
  return macosInfoLocalizationRows
    .filter(({ source, destination }) => files?.[destination] !== source)
    .map(({ source, destination }) => `bundle.macOS.files must bind "${destination}" to "${source}"`);
}
