#!/usr/bin/env node
// Bounded validation of committed formal inputs; no publication authority.
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { appendFileSync, closeSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { loadReleaseContract, verifyPackagedRelease } from './release-consumer.mjs';
import { CRONET_REQUIRED_EXPORTS } from '../lib/cronet-payload.mjs';
import { inspectNativePayload } from '../native-payload-input.mjs';

export const TARGETS = Object.freeze({
  linux: { host: 'linux', arch: 'x64', target: 'linux', core: 'resources/linux/sing-box', library: 'resources/linux/libcronet.so' },
  win: { host: 'win32', arch: 'x64', target: 'windows', core: 'resources/win/sing-box.exe', library: 'resources/win/libcronet.dll' },
  'mac-x64': { host: 'darwin', arch: 'x64', target: 'macos-x64', core: 'resources/mac-x64/sing-box' },
  'mac-arm64': { host: 'darwin', arch: 'arm64', target: 'macos-arm64', core: 'resources/mac-arm64/sing-box' },
});
const COMMAND_TIMEOUT_MS = 20 * 60_000;
const SERIES_TIMEOUT_MS = 150 * 60_000;
const MAX_LOG_BYTES = 32 * 1024 * 1024;
const EXCLUDED_DHCP = '⚠ 跳过 dhcp 起核门：不触网前置只在 Linux 上可证';
const requireGate = (ok, message) => { if (!ok) throw Error(message); };
const sha256 = (value) => createHash('sha256').update(value).digest('hex');

// A strict formal contract is selected only by committed manifest bytes.
export function loadFormalGateSelection(root, manifest = JSON.parse(readFileSync(join(root, 'src-tauri/core-manifest.json')))) {
  return loadReleaseContract(root, manifest);
}

// The reusable formal route retains the original CI caller's event/ref.
export function formalWorkflowContext(candidate, env = process.env) {
  requireGate(env.GITHUB_ACTIONS === 'true' && env.GITHUB_REPOSITORY === 'polaris-arch/Polaris'
    && env.GITHUB_REPOSITORY_ID === '1347028220' && /^[a-f0-9]{40}$/.test(candidate ?? '')
    && candidate === env.GITHUB_SHA && (!env.CORE_CANDIDATE || env.CORE_CANDIDATE === candidate)
    && ['push', 'pull_request', 'merge_group', 'workflow_dispatch'].includes(env.GITHUB_EVENT_NAME)
    && /^refs\/(heads|tags|pull)\/.+/.test(env.GITHUB_REF ?? '')
    && ['ci.yml', 'package.yml'].some((name) => env.GITHUB_WORKFLOW_REF === `${env.GITHUB_REPOSITORY}/.github/workflows/${name}@${env.GITHUB_REF}`)
    && /^[1-9][0-9]*$/.test(env.GITHUB_RUN_ID ?? '') && /^[1-9][0-9]*$/.test(env.GITHUB_RUN_ATTEMPT ?? '')
    && (!Object.hasOwn(env, 'POLARIS_NATIVE_DNS_FORMAL') || env.POLARIS_NATIVE_DNS_FORMAL === '1')
    && !Object.hasOwn(env, 'POLARIS_NATIVE_DNS_CANDIDATE')
    && !Object.hasOwn(env, 'POLARIS_NATIVE_PAYLOAD_VALIDATION')
    && !Object.hasOwn(env, 'POLARIS_SINGBOX_PATH') && env.POLARIS_NO_KERNEL_RUN !== '1',
  'Exact committed formal App/caller/run context required');
  return { mode: 'formal-default', repository: env.GITHUB_REPOSITORY, repositoryId: env.GITHUB_REPOSITORY_ID,
    candidate, runId: env.GITHUB_RUN_ID, attempt: env.GITHUB_RUN_ATTEMPT,
    workflowRef: env.GITHUB_WORKFLOW_REF, ref: env.GITHUB_REF };
}
export function formalGateContext(root, env = process.env, run = execFileSync) {
  const manifest = JSON.parse(readFileSync(join(root, 'src-tauri/core-manifest.json')));
  const contract = loadFormalGateSelection(root, manifest);
  requireGate(contract, 'Committed strict upstream formal release required');
  const context = formalWorkflowContext(env.GITHUB_SHA, env);
  // Match loadReleaseContract's explicit 8 MiB bound while retaining the
  // complete committed-byte comparison; Node's default is only 1 MiB.
  const options = { cwd: root, encoding: 'utf8', maxBuffer: 8 * 1024 * 1024, env: { ...env } };
  for (const key of ['GIT_DIR', 'GIT_WORK_TREE', 'GIT_INDEX_FILE']) delete options.env[key];
  requireGate(String(run('git', ['rev-parse', 'HEAD'], options)).trim() === context.candidate
    && String(run('git', ['status', '--porcelain', '--untracked-files=no'], options)).trim() === '',
  'Formal App checkout differs or tracked source is dirty');
  const tree = String(run('git', ['rev-parse', 'HEAD^{tree}'], options)).trim();
  requireGate(/^[a-f0-9]{40}$/.test(tree), 'Actual formal App tree required');
  for (const path of ['src-tauri/core-manifest.json', manifest.desktopRelease.contractPath])
    requireGate(String(run('git', ['show', `HEAD:${path}`], options)) === readFileSync(join(root, path), 'utf8'),
      'Formal source selection is not the committed checkout');
  return { ...context, tree, contractSha256: manifest.desktopRelease.contractSha256,
    kernelSourceCommit: contract.sourceCommit, kernelSourceTree: contract.sourceTree,
    ...(contract.sourceKind === 'development'
      ? { sourceKind: contract.sourceKind, assetIndex: contract.assetIndex }
      : { releaseId: contract.releaseId, tag: contract.tag, tagObject: contract.tagObject }) };
}
// All four carriers are inputs to host gates. --platform selects the native
// run/finalize plan, not a subset of this before/after payload proof.
export function verifyFormalGatePayloads(root, env = process.env) {
  const context = formalGateContext(root, env);
  const manifest = JSON.parse(readFileSync(join(root, 'src-tauri/core-manifest.json')));
  const contract = loadReleaseContract(root, manifest), payloads = {};
  for (const [platform, item] of Object.entries(TARGETS)) {
    const receipt = verifyPackagedRelease(root, manifest, platform, join(root, item.core));
    const row = contract.platforms[platform];
    payloads[platform] = { path: item.core, core: row.core, sidecar: row.sidecar,
      goVersion: row.goVersion, buildID: row.buildID, receiptFingerprint: receipt.fingerprint,
      contractSha256: context.contractSha256 };
  }
  return { context, payloads };
}

export function gatePlan(key, root = process.cwd()) {
  const target = TARGETS[key];
  requireGate(target, `Unsupported native platform: ${key}`);
  const cargo = (id, pkg, kind, name, exact) => ({
    id, program: 'cargo', args: ['test', '--locked', '-p', pkg, kind, name,
      ...(exact ? [exact] : []), '--', ...(exact ? ['--exact'] : []), '--nocapture', '--test-threads=1'],
    rustTests: true,
  });
  const plan = [
    ...['core_build_matrix', 'core_schema_surface',
      'kernel_accepts_outbounds', 'kernel_accepts_full_config', 'network_profile_runtime',
      'subscription_update_guard_runtime', 'mesh_inbound_runtime']
      .map((name) => cargo(name, 'polaris-config-engine', '--test', name)),
    cargo('tailscale_login_kernel_check', 'polaris-mesh', '--test', 'tailscale_login_kernel_check'),
    cargo('bundled_core_wire', 'polaris-singbox-grpc', '--test', 'bundled_core_wire', 'vendored_proto_matches_every_bundled_core'),
    { id: 'native_clash_mode', program: 'cargo', rustTests: true,
      args: ['test', '--locked', '-p', 'polaris-singbox-grpc', '--test', 'native_clash_mode',
        'native_core_lists_and_switches_the_two_compiled_modes', '--', '--exact', '--ignored', '--nocapture', '--test-threads=1'] },
    ...['local_import_round_trips_through_the_bundled_core',
      'remote_subscription_protocol_parity_round_trips_through_the_bundled_core',
      'remote_openvpn_static_key_mode_omits_tls_and_checks_with_core'].map((name) => ({
      id: name, program: 'cargo', rustTests: true,
      args: ['test', '--locked', '-p', 'polaris-net-stack', '--lib', `singbox_import::tests::${name}`,
        '--', '--exact', '--nocapture', '--test-threads=1'],
    })),
  ];
  if (target.library) plan.push({
    id: 'native_cronet_payload', rustTests: false, proofRequired: true,
  });
  return plan;
}

// One existing crate test has a Linux-only fallback. Supply its exact already
// verified native payload only to that child; formal Cronet proof and App
// lifecycle continue to reject a process-wide core-path override.
export function gateEnvironment(gate, key, root, env) {
  requireGate(TARGETS[key], `Unsupported native platform: ${key}`);
  requireGate(!Object.hasOwn(env, 'POLARIS_SINGBOX_PATH'), 'Formal gates must not inherit a core path override');
  if (gate.id !== 'native_clash_mode') return { ...env };
  const expected = gatePlan(key, root).find((item) => item.id === 'native_clash_mode');
  requireGate(gate.program === expected.program && JSON.stringify(gate.args) === JSON.stringify(expected.args),
    'Exact native clash-mode command required for its host-path override');
  return { ...env, POLARIS_SINGBOX_PATH: join(root, TARGETS[key].core) };
}

export function classifyResult(gate, raw, key) {
  const text = typeof raw.stdout === 'string' ? raw.stdout : '';
  const channels = [text, typeof raw.stderr === 'string' ? raw.stderr : ''];
  const summaries = [...text.matchAll(/test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;/g)];
  const testsPassed = summaries.reduce((sum, match) => sum + Number(match[1]), 0);
  const testsIgnored = summaries.reduce((sum, match) => sum + Number(match[3]), 0);
  const exclusions = gate.id === 'network_profile_runtime' && key !== 'linux'
    && channels.some((value) => value.includes(EXCLUDED_DHCP)) ? [EXCLUDED_DHCP] : [];
  // libtest may prefix nocapture output with "test name ... " on the same line.
  const skipped = channels.some((value) => /(?:⚠|⛔)[^\n]*(?:跳过|skip)|NOT_EXECUTED|\bnot executed:/i
    .test(exclusions.length ? value.replaceAll(EXCLUDED_DHCP, '') : value));
  const passed = raw.status === 0 && !raw.error && !raw.timedOut && !raw.cleanupUncertain
    && !raw.interrupted
    && typeof raw.stdout === 'string' && typeof raw.stderr === 'string'
    && !skipped && (!gate.rustTests || (testsPassed > 0 && testsIgnored === 0))
    && (!gate.proofRequired || raw.proofValid === true);
  return { id: gate.id, state: passed ? 'passed' : 'failed', exitCode: raw.status ?? null,
    testsPassed: gate.rustTests ? testsPassed : null, testsIgnored: gate.rustTests ? testsIgnored : null,
    platformExclusions: exclusions, skippedEvidence: skipped, timedOut: Boolean(raw.timedOut),
    cleanupUncertain: Boolean(raw.cleanupUncertain), interrupted: Boolean(raw.interrupted), error: raw.error ?? null,
    logSha256: raw.logSha256 ?? null, logBytes: raw.logBytes ?? null,
    stdoutSha256: raw.stdoutSha256 ?? null, stdoutBytes: raw.stdoutBytes ?? null,
    stderrSha256: raw.stderrSha256 ?? null, stderrBytes: raw.stderrBytes ?? null,
    ...(gate.proofRequired ? { proofValid: raw.proofValid === true,
      receiptSha256: raw.receiptSha256 ?? null, steps: raw.steps ?? [] } : {}) };
}

// Tests inject an in-memory executor. The CLI never accepts an alternate executor.
export async function collectGates(plan, key, execute, checkpoint = () => {}) {
  const results = [];
  let stopped = false;
  for (const gate of plan) {
    let result;
    if (stopped) result = { id: gate.id, state: 'blocked', error: 'Runner interrupted or earlier child cleanup is uncertain' };
    else {
      try { result = classifyResult(gate, await execute(gate), key); }
      catch (error) { result = { id: gate.id, state: 'failed', error: String(error.message ?? error) }; }
    }
    results.push(result);
    stopped ||= Boolean(result.cleanupUncertain || result.interrupted);
    checkpoint(results);
  }
  return results;
}

export function executeCommand(gate, { root, env, directory, timeout }) {
  const logPath = join(directory, `${gate.id}.log`);
  const stdoutPath = join(directory, `${gate.id}.stdout.log`);
  const stderrPath = join(directory, `${gate.id}.stderr.log`);
  writeFileSync(logPath, `${JSON.stringify({ program: gate.program, args: gate.args })}\n`);
  writeFileSync(stdoutPath, '', { mode: 0o600 });
  writeFileSync(stderrPath, '', { mode: 0o600 });
  if (timeout <= 0) return Promise.resolve({ status: null, error: 'Overall candidate gate deadline exhausted', output: '', stdout: '', stderr: '' });
  return new Promise((done) => {
    const descriptors = [];
    try {
      for (const path of [logPath, stdoutPath, stderrPath]) descriptors.push(openSync(path, 'a'));
    } catch (cause) {
      for (const fd of descriptors) closeSync(fd);
      throw cause;
    }
    const [fd, stdoutFd, stderrFd] = descriptors;
    let bytes = 0, timedOut = false, error = null, cleanupUncertain = false, settled = false, interrupted = false;
    let child, timer, hardTimer;
    const terminate = (reason) => {
      error ||= reason;
      if (!child?.pid) return;
      try {
        if (process.platform === 'win32') {
          const killed = spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { encoding: 'utf8', timeout: 10_000 });
          cleanupUncertain ||= killed.status !== 0;
        } else process.kill(-child.pid, 'SIGKILL');
      } catch (killError) { cleanupUncertain ||= killError.code !== 'ESRCH'; }
    };
    const interrupt = () => { interrupted = true; terminate('Runner interrupted'); };
    function finish(status) {
      if (settled) return;
      settled = true;
      clearTimeout(timer); clearTimeout(hardTimer);
      process.removeListener('SIGTERM', interrupt); process.removeListener('SIGINT', interrupt);
      for (const descriptor of descriptors) {
        try { closeSync(descriptor); } catch (cause) { error ||= `Gate log close failed: ${cause.message}`; }
      }
      const read = (path) => {
        try { return readFileSync(path); }
        catch (cause) { error ||= `Gate log read failed: ${cause.message}`; return null; }
      };
      const output = read(logPath), stdout = read(stdoutPath), stderr = read(stderrPath);
      let protocol = '';
      if (stdout) {
        try { protocol = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(stdout); }
        catch { error ||= 'Gate stdout is not complete valid UTF-8'; }
      }
      done({ processId: child?.pid ?? null, status, error, timedOut, cleanupUncertain, interrupted,
        output: output?.toString('utf8') ?? '', stdout: protocol, stderr: stderr?.toString('utf8') ?? '',
        logSha256: output ? sha256(output) : null, logBytes: output?.length ?? null,
        stdoutSha256: stdout ? sha256(stdout) : null, stdoutBytes: stdout?.length ?? null,
        stderrSha256: stderr ? sha256(stderr) : null, stderrBytes: stderr?.length ?? null });
    }
    const consume = (chunk, channelFd, stream) => {
      if (settled) return;
      bytes += chunk.length;
      if (bytes > MAX_LOG_BYTES) { terminate('Gate log budget exceeded'); return; }
      try {
        appendFileSync(fd, chunk);
        appendFileSync(channelFd, chunk);
        stream.write(chunk);
      } catch (cause) { terminate(`Gate log write failed: ${cause.message}`); }
    };
    try {
      child = spawn(gate.program, gate.args, { cwd: root, env, shell: false,
        detached: process.platform !== 'win32', stdio: ['ignore', 'pipe', 'pipe'] });
    } catch (cause) { error = cause.message; finish(null); return; }
    timer = setTimeout(() => { timedOut = true; terminate('Gate deadline exceeded'); }, timeout);
    hardTimer = setTimeout(() => { cleanupUncertain = true; terminate('Child did not settle after termination'); finish(null); }, timeout + 30_000);
    process.once('SIGTERM', interrupt);
    process.once('SIGINT', interrupt);
    child.stdout.on('data', (chunk) => consume(chunk, stdoutFd, process.stdout));
    child.stderr.on('data', (chunk) => consume(chunk, stderrFd, process.stderr));
    child.stdout.once('error', (cause) => terminate(`Gate stdout read failed: ${cause.message}`));
    child.stderr.once('error', (cause) => terminate(`Gate stderr read failed: ${cause.message}`));
    child.once('error', (cause) => { error = cause.message; });
    child.once('close', (status) => finish(status));
  });
}

export function checkCronetProof(proof, context, admittedInput) {
  requireGate(proof?.schema === 'polaris-native-payload-proof-v1'
    && isDeepStrictEqual(proof.transport, context) && isDeepStrictEqual(proof.input, admittedInput),
  'Native proof input or original Actions context differs');
  const { capi, actualCore: actual, signatureBeforeNative: before, signatureAfterNative: after } = proof;
  const digest = admittedInput.library.sha256;
  requireGate(capi?.schema === 'polaris-cronet-capi-smoke-v1' && capi.librarySha256 === digest
    && capi.engineInitialized === true && typeof capi.version === 'string' && capi.version.length > 0
    && Object.keys(capi.symbols ?? {}).length === CRONET_REQUIRED_EXPORTS.length
    && CRONET_REQUIRED_EXPORTS.every((name) => /^0x[1-9a-f][0-9a-f]*$/i.test(capi.symbols?.[name]?.address)
      && typeof capi.symbols[name].owner === 'string' && capi.symbols[name].owner.length > 0),
  'Rust Cronet C ABI receipt disagrees with the admitted payload');
  requireGate(actual?.started === true && Number.isSafeInteger(actual.pid) && actual.pid > 0
    && actual.mappedLibrary?.sha256 === digest && typeof actual.mappedLibrary.path === 'string'
    && actual.mappedLibrary.path.length > 0 && /^[a-f0-9]{64}$/.test(actual.configurationSha256)
    && typeof actual.log === 'string' && actual.log.includes('sing-box started'),
  'Rust Core mapping receipt disagrees with the admitted payload');
  const unsigned = (value) => value?.status === 'NotSigned' && value.signerThumbprint === null;
  requireGate(isDeepStrictEqual(before, after)
    && ((admittedInput.platform === 'linux' && before?.state === 'not-applicable')
      || (admittedInput.platform === 'win' && unsigned(before?.core) && unsigned(before?.library))),
  'Native proof omitted or changed the required signature observation');
}

async function verifyNativeCronet(root, key, context, env, directory, deadline) {
  const target = TARGETS[key];
  requireGate(env.POLARIS_NATIVE_DNS_FORMAL === '1' && !Object.hasOwn(env, 'POLARIS_SINGBOX_PATH')
    && env.POLARIS_NO_KERNEL_RUN !== '1' && target.library && process.platform === target.host
    && process.arch === target.arch, 'Exact formal native runner required for the Cronet proof');
  const transport = {candidate: context.candidate, runId: context.runId, attempt: context.attempt};
  const core = join(root, target.core), library = join(root, target.library);
  const input = inspectNativePayload(root, key, core, library);
  requireGate(input.candidate === context.candidate, 'Native proof candidate differs');
  const receiptPath = join(directory, 'native-cronet.json');
  rmSync(receiptPath, { force: true });
  const childEnv = { ...env };
  for (const key of ['LD_PRELOAD', 'LD_LIBRARY_PATH', 'DYLD_LIBRARY_PATH', 'DYLD_INSERT_LIBRARIES']) delete childEnv[key];
  const steps = [];
  let last;
  const observe = async (id, program, args, timeout, stepEnv = childEnv) => {
    last = await executeCommand({ id, program, args }, { root, env: stepEnv, directory,
      timeout: Math.min(timeout, deadline - Date.now()) });
    const {status, logSha256, logBytes, stdoutSha256, stdoutBytes, stderrSha256, stderrBytes} = last;
    steps.push({ id, status, logSha256, logBytes, stdoutSha256, stdoutBytes, stderrSha256, stderrBytes });
    requireGate(status === 0 && !last.timedOut && !last.cleanupUncertain && !last.interrupted && !last.error,
      `Native proof step ${id} failed: ${last.error ?? status}`);
    return JSON.parse(last.stdout);
  };
  const signatureState = async (phase) => {
    if (key !== 'win') return { state: 'not-applicable' };
    const result = {};
    for (const [name, path] of [['core', core], ['library', library]]) {
      // The path travels in the environment, never through command-line quoting.
      const observed = await observe(`cronet-signature-${phase}-${name}`, 'pwsh', ['-NoProfile', '-NonInteractive', '-Command',
        `Set-StrictMode -Version Latest; $ErrorActionPreference = 'Stop'
        $status = (Get-AuthenticodeSignature -LiteralPath $env:POLARIS_SIGNATURE_PATH).Status
        if ($status -ne 'NotSigned') { throw "expected explicit unsigned distribution state: $status" }
        @{ status = $status.ToString(); signerThumbprint = $null } | ConvertTo-Json -Compress`], 30_000,
      { ...childEnv, POLARIS_SIGNATURE_PATH: path });
      requireGate(observed?.status === 'NotSigned' && observed.signerThumbprint === null, 'Expected original unsigned Windows payload');
      result[name] = observed;
    }
    return result;
  };
  try {
    const before = await signatureState('before');
    const args = ['run', '--locked', '--quiet', '-p', 'polaris-core-supervisor', '--example', 'native_cronet_proof', '--'];
    const capi = await observe('cronet-rust-capi', 'cargo', [...args, 'capi'], COMMAND_TIMEOUT_MS);
    const actualCore = await observe('cronet-rust-core', 'cargo', [...args, 'core'], 90_000);
    const after = await signatureState('after');
    const proof = { schema: 'polaris-native-payload-proof-v1', transport, input,
      signatureBeforeNative: before, signatureAfterNative: after, capi, actualCore };
    checkCronetProof(proof, transport, inspectNativePayload(root, key, core, library));
    const receipt = `${JSON.stringify(proof, null, 2)}\n`;
    writeFileSync(receiptPath, receipt, { flag: 'wx', mode: 0o600 });
    return { status: 0, stdout: receipt, stderr: '', proofValid: true, receiptSha256: sha256(receipt), steps };
  } catch (error) {
    return { ...last, error: error.message, steps };
  }
}

export function summaryFor(key, env, plan, results = [], failure = null) {
  const complete = results.length === plan.length && plan.every((gate, index) =>
    results[index]?.id === gate.id && results[index].state === 'passed');
  return {
    schema: 'polaris-native-dns-runtime-gates-v1', platform: key,
    selection: 'formal-default',
    candidate: env.CORE_CANDIDATE ?? null, runId: env.GITHUB_RUN_ID ?? null,
    attempt: env.GITHUB_RUN_ATTEMPT ?? null, workflowRef: env.GITHUB_WORKFLOW_REF ?? null,
    planSha256: sha256(JSON.stringify(plan)), requiredGates: plan.map((gate) => gate.id),
    gates: results, mandatoryGatesPassed: complete && !failure, failure,
    appAccepted: false, packagedAcceptance: false, publicationEligible: false,
    sealedInputCompatibility: 'unvalidated; historical B609 profile remains unchanged',
    nativePolicyBehavior: 'ordinary gates only; fresh cross-repository policy tests and App acceptance remain separate',
  };
}

async function main() {
  const [mode, platformArg, ...extra] = process.argv.slice(2);
  requireGate(['run', 'finalize', 'verify-formal'].includes(mode)
    && platformArg?.startsWith('--platform=') && extra.length === 0,
  'Usage: native-dns-gates.mjs run|finalize|verify-formal --platform=linux|win|mac-x64|mac-arm64');
  const key = platformArg.slice('--platform='.length), root = process.cwd(), target = TARGETS[key];
  requireGate(target, `Unsupported native platform: ${key}`);
  if (mode === 'verify-formal') { console.log(JSON.stringify(verifyFormalGatePayloads(root))); return; }
  const plan = gatePlan(key, root), directory = join(root, 'native-dns-evidence', key);
  mkdirSync(directory, { recursive: true });
  const summaryPath = join(directory, 'summary.json');
  const save = (summary) => writeFileSync(summaryPath, `${JSON.stringify(summary, null, 2)}\n`);
  if (mode === 'finalize') {
    if (!existsSync(summaryPath)) save(summaryFor(key, process.env, plan, [], 'Validation did not start; inspect workflow setup/acquisition failure'));
    const summary = JSON.parse(readFileSync(summaryPath, 'utf8'));
    requireGate(summary.schema === 'polaris-native-dns-runtime-gates-v1' && summary.platform === key
      && summary.candidate === process.env.CORE_CANDIDATE && summary.runId === process.env.GITHUB_RUN_ID
      && summary.attempt === process.env.GITHUB_RUN_ATTEMPT
      && summary.selection === 'formal-default', 'Summary belongs to another candidate/run/attempt');
    if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY,
      `### Native DNS candidate: ${key}\n\nMandatory ordinary gates: ${summary.mandatoryGatesPassed ? 'passed' : 'failed or incomplete'}. App/package acceptance: false. Sealed B609 path: unvalidated.\n\n`
      + summary.gates.map((gate) => `- ${gate.id}: ${gate.state}\n`).join('') + (summary.failure ? `\n${summary.failure}\n` : ''));
    return;
  }
  let results = [], failure = null, inputEvidence = null;
  save(summaryFor(key, process.env, plan, results, 'Validation is still in progress'));
  try {
    requireGate(process.env.POLARIS_NO_KERNEL_RUN !== '1', 'Local no-kernel boundary forbids candidate execution');
    requireGate(process.platform === target.host && process.arch === target.arch, 'Native runner architecture differs');
    requireGate(process.env.POLARIS_NATIVE_DNS_FORMAL === '1', 'Committed formal gate selection required');
    const context = formalGateContext(root);
    const verifyAll = async () => verifyFormalGatePayloads(root).payloads;
    const before = await verifyAll();
    inputEvidence = { schema: 'polaris-native-dns-runtime-inputs-v1', context,
      kernelSourceCommit: context.kernelSourceCommit, kernelSourceTree: context.kernelSourceTree,
      ...(context.sourceKind ? { sourceKind: context.sourceKind, assetIndex: context.assetIndex }
        : { releaseId: context.releaseId, tag: context.tag, tagObject: context.tagObject }),
      before, after: null, appAccepted: false };
    const saveInputs = () => writeFileSync(join(directory, 'input-verification.json'), `${JSON.stringify(inputEvidence, null, 2)}\n`);
    saveInputs();
    const deadline = Date.now() + SERIES_TIMEOUT_MS;
    const env = { ...process.env, POLARIS_REQUIRE_KERNEL_GATE: '1', POLARIS_KERNEL_GATE_TARGET: target.target,
      POLARIS_TEST_CORE: join(root, target.core), CARGO_TERM_COLOR: 'never' };
    results = await collectGates(plan, key, (gate) => gate.proofRequired
      ? verifyNativeCronet(root, key, context, env, directory, deadline)
      : executeCommand(gate, { root, env: gateEnvironment(gate, key, root, env), directory,
        timeout: Math.min(COMMAND_TIMEOUT_MS, deadline - Date.now()) }), (partial) => {
      results = [...partial]; save(summaryFor(key, process.env, plan, results, 'Validation is still in progress'));
    });
    inputEvidence.after = await verifyAll();
    requireGate(JSON.stringify(inputEvidence.before) === JSON.stringify(inputEvidence.after), 'Candidate payload identity changed during validation');
    saveInputs();
  } catch (error) { failure = String(error.message ?? error); }
  const summary = summaryFor(key, process.env, plan, results, failure);
  if (inputEvidence) summary.inputVerificationSha256 = sha256(readFileSync(join(directory, 'input-verification.json')));
  save(summary);
  if (!summary.mandatoryGatesPassed) process.exitCode = 1;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((error) => { console.error(error.message); process.exitCode = 1; });
}
