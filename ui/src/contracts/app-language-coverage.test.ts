import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

import { SUPPORTED_LANGUAGES } from '../domain/language';

describe('Apple bundle localizations', () => {
  it('declares the Polaris languages using Apple language and script identifiers', () => {
    const plist = readFileSync(new URL('../../../src-tauri/Info.plist', import.meta.url), 'utf8');
    const block = /<key>CFBundleLocalizations<\/key>\s*<array>([\s\S]*?)<\/array>/.exec(plist);
    const declared = [...(block?.[1] ?? '').matchAll(/<string>([^<]+)<\/string>/g)].map((m) => m[1]);
    const bundleCode = { 'en-US': 'en', 'zh-CN': 'zh-Hans', 'zh-TW': 'zh-Hant', ru: 'ru', fa: 'fa' };

    expect(declared.sort()).toEqual(SUPPORTED_LANGUAGES.map((language) => bundleCode[language]).sort());
  });
});
