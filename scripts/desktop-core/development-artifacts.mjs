import { execFile } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { promisify } from 'node:util';
import { parseZipEntries, readZipEntry, zipName } from '../lib/zip-archive.mjs';
import { canonical, digest, kernelRepositoryIdentity, requireGraph as demand } from './source-graph.mjs';

const repository = 'polaris-arch/sing-box-polaris';
const workflow = '.github/workflows/build.yml';
const maximum = 512 * 1024 * 1024;
const jsonLimit = 32 * 1024 * 1024;
const versionPattern = new RegExp(JSON.parse(readFileSync(new URL('../lib/polaris-version.json', import.meta.url), 'utf8')).pattern);
const run = promisify(execFile);
const positive = (value) => Number.isSafeInteger(value) && value > 0;
const sha256 = (value) => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
const gitHash = (value) => typeof value === 'string' && /^[a-f0-9]{40}$/.test(value);
const size = (value) => positive(value) && value <= maximum;

async function github(path, { pages = false, limit = jsonLimit, timeout = 120_000, token } = {}) {
  const env = { ...process.env };
  delete env.POLARIS_RELEASE_API_TOKEN;
  if (token) env.GH_TOKEN = token;
  try {
    const { stdout } = await run('gh', ['api', '--hostname', 'github.com',
      ...(pages ? ['--paginate', '--slurp'] : []), `repos/${repository}/${path}`],
    { encoding: 'buffer', env, maxBuffer: limit, timeout });
    return stdout;
  } catch (error) {
    const status = /HTTP [0-9]{3}/.exec(String(error.stderr))?.[0];
    throw new Error(`Cannot read Core Actions ${path} (${status ?? 'gh'}). Check artifact retention and Core Actions read access.`);
  }
}

async function githubList(request, path, field) {
  const pages = JSON.parse(await request(`${path}?per_page=100`, { pages: true }));
  return pages.flatMap((page) => page[field]);
}

async function actionsZip(artifact, request, token) {
  demand(positive(artifact?.id) && size(artifact.bytes) && sha256(artifact.sha256), 'Core Actions ZIP pin differs');
  // A native bundle can take nearly six minutes to download on the build host.
  const zip = await request(`actions/artifacts/${artifact.id}/zip`, { limit: artifact.bytes, timeout: 7 * 60_000, token });
  demand(zip.length === artifact.bytes && digest(zip) === artifact.sha256, 'Core Actions ZIP bytes differ');
  const entries = parseZipEntries(zip, { zip64: true, maxEntries: 3, decodeName: zipName, strictMetadata: true });
  return { entries, read: (name, limit) => readZipEntry(entries.get(name),
    (start, length) => zip.subarray(start, start + length), { name, maximum: limit }) };
}

function archiveBytes(zip, pin) {
  demand(size(pin?.bytes) && sha256(pin.sha256) && typeof pin.name === 'string'
    && /^sing-box-[A-Za-z0-9.+-]+\.(?:tar\.gz|zip)$/.test(pin.name), 'Core native archive pin differs');
  const bytes = zip.read(pin.name, pin.bytes);
  demand(bytes.length === pin.bytes && digest(bytes) === pin.sha256, 'Core native archive bytes differ');
  return bytes;
}

export async function developmentArchive(row, request = github, token) {
  return archiveBytes(await actionsZip(row.actionsArtifact, request, token), row.archive);
}

export function developmentArtifactName({ os, arch }) {
  return `binary-${os}_${arch}${os === 'linux' ? '-purego' : ''}`;
}

function observedRow(zip, artifact, source, target, latestAttempt, repositoryId) {
  const root = `sing-box-${source.version}-${target.os}-${target.arch}`;
  const rowName = `native-row-${root}.json`;
  const manifestNames = [...zip.entries.keys()].filter((name) => name.startsWith('polaris-candidate-manifest-'));
  demand(zip.entries.size === 3 && manifestNames.length === 1, 'Core Actions ZIP member set differs');
  if (!zip.entries.has(rowName)) return null;
  const row = JSON.parse(zip.read(rowName, jsonLimit));
  const manifest = JSON.parse(zip.read(manifestNames[0], jsonLimit));
  const pin = row.archive;
  demand(row.schema === 'polaris-upstream-native-receipt-v1' && row.id === root && row.target === `${target.os}/${target.arch}`
    && row.version === source.version && row.tag === `v${source.version}` && row.sourceCommit === source.sourceCommit
    && row.sourceTree === source.sourceTree && pin?.root === root && pin.name === root + target.suffix
    && row.finalPackageCronetSmoke === null, 'Core Actions native row differs');
  const settings = row.buildGraph?.settings;
  demand(settings?.['vcs.revision'] === source.sourceCommit && settings['vcs.modified'] === 'false'
    && settings.GOOS === target.os && settings.GOARCH === target.arch && settings.CGO_ENABLED === target.cgo,
  'Core Actions native build metadata differs');
  const runAttempt = Number(manifest.workflowAttempt), file = manifest.files?.[0];
  demand(manifest.schema === 'polaris-upstream-candidate-files-v1' && manifest.repository === repository
    && manifest.repositoryId === repositoryId && manifest.sourceCommit === source.sourceCommit && manifest.sourceTree === source.sourceTree
    && manifest.workflowRunId === String(artifact.runId) && positive(runAttempt) && runAttempt <= latestAttempt
    && manifest.workflowAttempt === String(runAttempt) && typeof manifest.job === 'string' && /^[a-z0-9_]+$/.test(manifest.job)
    && typeof manifest.matrixKey === 'string' && /^[a-z0-9_-]+$/.test(manifest.matrixKey)
    && manifestNames[0] === `polaris-candidate-manifest-${manifest.job}-${manifest.matrixKey}.json`
    && manifest.signatureState === 'unsigned-candidate' && manifest.releasePublication === false && manifest.runtimeAcceptance === false
    && Array.isArray(manifest.files) && manifest.files.length === 1
    && file?.path === pin.name && file.bytes === pin.bytes && file.sha256 === pin.sha256, 'Core Actions candidate manifest differs');
  archiveBytes(zip, pin);
  // Keep the same deterministic field order as the publisher's native index.
  return { ...JSON.parse(canonical(row)), actionsArtifact: { ...artifact, runAttempt } };
}

export async function developmentRows(runIds, { sourceCommit, sourceTree, version }, targets, request = github) {
  demand(Array.isArray(runIds) && runIds.length && runIds.every(positive) && new Set(runIds).size === runIds.length,
    'Explicit distinct Core Actions run IDs are required');
  demand(gitHash(sourceCommit) && gitHash(sourceTree) && typeof version === 'string'
    && versionPattern.exec(version)?.[0] === version && /\.dev\.[0-9]+$/.test(version),
    'Fixed Core Actions commit, tree and version are required');
  const source = { sourceCommit, sourceTree, version }, found = {};
  const repositoryId = kernelRepositoryIdentity(repository).id;
  for (const runId of runIds) {
    const missing = Object.entries(targets).filter(([key]) => !Object.hasOwn(found, key));
    if (!missing.length) break;
    const path = `actions/runs/${runId}`;
    const workflowRun = JSON.parse(await request(path));
    demand(workflowRun.id === runId && workflowRun.repository?.id === repositoryId && workflowRun.repository.private === false
      && workflowRun.head_repository?.id === repositoryId && workflowRun.path === workflow && workflowRun.event === 'workflow_dispatch'
      && positive(workflowRun.run_attempt),
    'Core Actions workflow identity differs');
    if (workflowRun.head_sha !== sourceCommit) continue;
    const artifacts = await githubList(request, `${path}/artifacts`, 'artifacts');
    for (const [key, target] of missing) {
      const name = developmentArtifactName(target);
      for (const item of artifacts.filter((item) => item.name === name && item.expired === false)) {
        const origin = item.workflow_run;
        demand(origin?.id === runId && origin.head_sha === sourceCommit && origin.repository_id === repositoryId
          && origin.head_repository_id === repositoryId && typeof item.digest === 'string' && item.digest.startsWith('sha256:'),
        'Core Actions artifact origin differs');
        const pin = { id: item.id, runId, name: item.name, sha256: item.digest.slice(7), bytes: item.size_in_bytes };
        const row = observedRow(await actionsZip(pin, request), pin, source, target, workflowRun.run_attempt, repositoryId);
        if (!row) continue;
        found[key] = row;
        break;
      }
    }
  }
  const remaining = Object.keys(targets).filter((key) => !Object.hasOwn(found, key));
  demand(!remaining.length, `Core Actions artifact unavailable for ${remaining.join(', ')}`);
  return found;
}
