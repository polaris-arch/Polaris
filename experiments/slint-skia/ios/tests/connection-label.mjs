// Emit an opt-in iOS probe label from the existing application translations.
// stdout contains the label only; there is no locale state or asset to copy.
import { readFileSync } from 'node:fs';

const [locale, ...unexpected] = process.argv.slice(2);
if (unexpected.length || !['en-US', 'zh-CN', 'zh-TW'].includes(locale)) {
  throw new Error('usage: node connection-label.mjs en-US|zh-CN|zh-TW');
}
const content = JSON.parse(readFileSync(
  new URL(`../../../../ui/src/i18n/locales/${locale}.json`, import.meta.url), 'utf8'));
const template = content.common?.viewDetails;
const title = content.connections?.pageTitle;
if (typeof template !== 'string' || template.split('{{title}}').length !== 2
    || typeof title !== 'string' || !title.trim()) {
  throw new Error('Missing or invalid common.viewDetails / connections.pageTitle');
}
const label = template.replace('{{title}}', () => title);
if (!label.trim() || Buffer.byteLength(label) > 1024 || label.includes('\0') || label.startsWith('--')) {
  throw new Error('Translation does not fit the probe UTF-8 label contract');
}
process.stdout.write(label);
