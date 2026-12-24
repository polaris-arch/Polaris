#!/usr/bin/env node
// Standard Android build entry: bind the pinned NDK and select variants in the existing Gradle project.
//   node scripts/build-android-apk.mjs --apk --split-per-abi --target aarch64 --ci
import { spawnSync } from 'node:child_process';
import { readFileSync, realpathSync, statSync } from 'node:fs';
import { constants, homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { verifyRetiredBrandSource } from './retired-brand-source.mjs';
import { readAndroidProductSdkLevels } from './verify-apk.mjs';

const root = realpathSync(resolve(dirname(fileURLToPath(import.meta.url)), '..'));
const pinned = (name) => readFileSync(join(root, 'scripts', name), 'utf8').replace(/\n+$/, '');
const fail = (...lines) => {
  for (const line of lines) console.error(line);
  process.exit(1);
};
try { verifyRetiredBrandSource(root); }
catch (error) { fail(error.message); }
const env = process.env;
const sdk = env.ANDROID_HOME || env.ANDROID_SDK_ROOT || join(homedir(), 'Android/Sdk');
const rustNdkVersion = pinned('android-rust-ndk.version');

// Gradle selects the Rust linker from its NDK; btls-sys uses ANDROID_NDK_HOME.
let selected = env.ANDROID_NDK_HOME || env.NDK_HOME || join(sdk, 'ndk', rustNdkVersion);
if (!['source.properties', 'build/cmake/android.toolchain.cmake']
  .every((file) => statSync(join(selected, file), { throwIfNoEntry: false })?.isFile())) {
  fail(`Rust NDK is missing or incomplete: ${selected}`,
    `Install ndk;${rustNdkVersion} with sdkmanager, or point both NDK variables to an installed copy of that version`);
}
selected = realpathSync(selected);
for (const name of ['ANDROID_NDK_HOME', 'NDK_HOME', 'ANDROID_NDK_ROOT']) {
  const value = env[name];
  if (value && (!statSync(value, { throwIfNoEntry: false })?.isDirectory() || realpathSync(value) !== selected)) {
    fail(`${name} conflicts with the selected Rust NDK; use one NDK for all Android build tools`);
  }
}
const revision = /^Pkg.Revision[^\S\n]*=[^\S\n]*([^\n]*)/m
  .exec(readFileSync(join(selected, 'source.properties'), 'utf8'))?.[1];
if (revision !== rustNdkVersion) {
  fail(`Rust NDK Pkg.Revision must be ${rustNdkVersion} (found: ${revision || 'missing'})`);
}
Object.assign(env, { ANDROID_HOME: sdk, ANDROID_NDK_HOME: selected, NDK_HOME: selected, ANDROID_NDK_ROOT: selected });
// btls-sys 0.5.6 runs bindgen with an unversioned triple, which NDK r30 headers reject
// ("Unversioned target triples are not supported"). Use the app's NDK API level.
const { minSdk } = readAndroidProductSdkLevels(root);
for (const triple of ['aarch64-linux-android', 'armv7-linux-androideabi', 'i686-linux-android', 'x86_64-linux-android']) {
  env[`BINDGEN_EXTRA_CLANG_ARGS_${triple.replaceAll('-', '_')}`] ??= `--target=${triple}${minSdk}`;
}

const targets = new Map([
  ['aarch64', { abi: 'arm64-v8a', flavor: 'arm64' }],
  ['armv7', { abi: 'armeabi-v7a', flavor: 'arm' }],
  ['i686', { abi: 'x86', flavor: 'x86' }],
  ['x86_64', { abi: 'x86_64', flavor: 'x86_64' }],
]);
// The established invocation accepts several values following one --target.
const args = [];
const argumentsFromUser = process.argv.slice(2);
const separator = argumentsFromUser.indexOf('--');
const supplied = separator < 0 ? argumentsFromUser : argumentsFromUser.slice(0, separator);
const cargoArgs = separator < 0 ? [] : argumentsFromUser.slice(separator + 1);
for (let index = 0; index < supplied.length; index += 1) {
  const arg = supplied[index];
  args.push(arg);
  const multi = { '--target': 'target', '-t': 'target', '--features': 'features', '-f': 'features' }[arg];
  if (!multi) continue;
  if (!supplied[index + 1] || supplied[index + 1].startsWith('-')) fail(`${arg} requires a value`);
  args.push(supplied[++index]);
  while (supplied[index + 1] && !supplied[index + 1].startsWith('-')) {
    args.push(`--${multi}`, supplied[++index]);
  }
}
// Keep Gradle's project selection separate from Cargo's inputs.
const { values } = parseArgs({ args, options: {
  target: { type: 'string', short: 't', multiple: true },
  debug: { type: 'boolean', short: 'd' },
  apk: { type: 'boolean' },
  aab: { type: 'boolean' },
  'split-per-abi': { type: 'boolean' },
  ci: { type: 'boolean' },
  features: { type: 'string', short: 'f', multiple: true },
  'no-default-features': { type: 'boolean' },
  config: { type: 'string', short: 'c', multiple: true },
  open: { type: 'boolean', short: 'o' },
  verbose: { type: 'boolean', short: 'v' },
} });
const selectedTargets = [...new Set(values.target ?? targets.keys())];
if (selectedTargets.some((target) => !targets.has(target))) {
  fail(`Android target must be one of ${[...targets.keys()].join(', ')}`);
}
const output = selectedTargets.map((target) => targets.get(target));
const variants = values['split-per-abi'] ? output.map(({ flavor }) => flavor) : ['universal'];
const profile = values.debug ? 'Debug' : 'Release';
const cap = (value) => value[0].toUpperCase() + value.slice(1);
const buildApk = values.apk || !values.aab;
const buildAab = values.aab || !values.apk;
const tasks = variants.flatMap((flavor) => [
  ...(buildApk ? [`:app:assemble${cap(flavor)}${profile}`] : []),
  ...(buildAab ? [`:app:bundle${cap(flavor)}${profile}`] : []),
]);
if (values.features?.length) env.POLARIS_ANDROID_CARGO_FEATURES = values.features.join(',');
if (values['no-default-features']) env.POLARIS_ANDROID_CARGO_NO_DEFAULT_FEATURES = '1';
if (cargoArgs.length) env.POLARIS_ANDROID_CARGO_ARGS = JSON.stringify(cargoArgs);

for (const configArg of values.config ?? []) {
  const overlay = JSON.parse(configArg.trimStart().startsWith('{') ? configArg : readFileSync(configArg, 'utf8'));
  const androidConfig = overlay?.bundle?.android;
  if (overlay?.version !== undefined) {
    if (typeof overlay.version !== 'string' || !/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.+-]+)?$/.test(overlay.version)) {
      fail('Android version override must be a valid version string');
    }
    env.POLARIS_ANDROID_VERSION_NAME = overlay.version;
  }
  if (androidConfig?.versionCode !== undefined) {
    if (!Number.isInteger(androidConfig.versionCode) || androidConfig.versionCode <= 0 || androidConfig.versionCode > 2147483647) {
      fail('Android versionCode override must be a positive Android package version');
    }
    env.POLARIS_ANDROID_VERSION_CODE = String(androidConfig.versionCode);
  }
  if (androidConfig?.minSdkVersion !== undefined && androidConfig.minSdkVersion !== minSdk) {
    fail('Android config cannot override the product minimum SDK');
  }
}

const android = join(root, 'app/mobile/android');
if (values.open) {
  const studio = env.ANDROID_STUDIO_EXECUTABLE || (process.platform === 'darwin' ? 'open' : 'studio');
  const studioArgs = !env.ANDROID_STUDIO_EXECUTABLE && process.platform === 'darwin' ? ['-a', 'Android Studio'] : [];
  const opened = spawnSync(studio, [...studioArgs, android], { cwd: android, env, stdio: 'inherit' });
  if (opened.error) throw opened.error;
  process.exit(opened.status ?? 1);
}
const gradleArgs = [
  ...tasks,
  `-PtargetList=${selectedTargets.join(',')}`,
  `-ParchList=${output.map(({ flavor }) => flavor).join(',')}`,
  `-PabiList=${output.map(({ abi }) => abi).join(',')}`,
  ...(values.ci ? ['--no-daemon'] : []),
  ...(values.verbose ? ['--info'] : []),
];
const isWindows = process.platform === 'win32';
const build = spawnSync(isWindows ? 'cmd.exe' : 'bash', [
  ...(isWindows ? ['/d', '/c', 'gradlew.bat'] : ['./gradlew']),
  ...gradleArgs,
], { cwd: android, env, stdio: 'inherit' });
if (build.error) throw build.error;
// A signal-terminated build reports the shell's 128+N status, as the former `exec` did to bash callers.
process.exit(build.status ?? (build.signal ? 128 + constants.signals[build.signal] : 1));
