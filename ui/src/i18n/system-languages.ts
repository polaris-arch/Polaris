declare global {
  interface Window {
    __POLARIS_SYSTEM_LANGUAGES__?: readonly string[];
  }
}

/** macOS seeds its global preferences before page scripts. Other hosts use the webview. */
export function getSystemLanguages(): readonly string[] {
  if (typeof window !== 'undefined' && window.__POLARIS_SYSTEM_LANGUAGES__) {
    return window.__POLARIS_SYSTEM_LANGUAGES__;
  }
  return typeof navigator !== 'undefined' && Array.isArray(navigator.languages)
    ? navigator.languages
    : [];
}
