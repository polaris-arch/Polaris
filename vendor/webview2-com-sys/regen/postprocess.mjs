#!/usr/bin/env node
// Turns windows-bindgen 0.101 `--package` output for Microsoft.Web.WebView2.Win32 into the flat
// src/bindings.rs of webview2-com-sys: points dependency types at the `windows` crate (what the old
// `--reference windows,skip-root,Windows` did) and drops the package feature gates, since
// webview2-com-sys always enables those `windows` features. Run `rustfmt --edition 2021` on the
// result. The full regeneration steps are in vendor/README.md.
// Usage: node postprocess.mjs <Win32/mod.rs> <bindings.rs>
import { readFileSync, writeFileSync } from 'node:fs';

const [src, dst] = process.argv.slice(2);
if (!src || !dst) throw new Error('usage: node postprocess.mjs <Win32/mod.rs> <bindings.rs>');

const out = [];
let skipNext = false;
for (const line of readFileSync(src, 'utf8').split('\n')) {
  const s = line.trim();
  if (skipNext) {
    // The placeholder field a package build puts in place of a type whose feature is off.
    skipNext = false;
    if (!/^[A-Za-z0-9_]+: usize,$/.test(s)) throw new Error(`unexpected gated line: ${line}`);
    continue;
  }
  if (/^#\[cfg\(not\((all\()?feature = .*\)\]$/.test(s)) {
    skipNext = true;
    continue;
  }
  if (/^#\[cfg\((all\()?feature = .*\)\]$/.test(s)) continue;
  out.push(line);
}
const text = out.join('\n').replaceAll('super::super::super::super::Windows::', 'windows::');
if (text.includes('super::') || text.includes('feature =')) {
  throw new Error('unhandled package path or feature gate left in the output');
}
writeFileSync(dst, text);
