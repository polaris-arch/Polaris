import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { appendFileSync, chmodSync, closeSync, copyFileSync, existsSync, mkdtempSync, openSync, readFileSync, readdirSync, realpathSync, renameSync, statSync, statfsSync, writeFileSync, mkdirSync, rmSync, symlinkSync, unlinkSync } from 'node:fs';
import { devNull, tmpdir } from 'node:os';
import { delimiter, dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import { boundedDownload, DOWNLOAD_TIMEOUT_MS } from './lib/bounded-download.mjs';
import { verifyDashboardArchive, dashboardInventory, dashboardFresh } from './fetch-dashboard.mjs';
import { inspectAppleArchitecture, writeReceipt } from './mobile-core/apple-admission.mjs';
import { AppleBuildInfoBatch, canonical, collectNativeInputs, readReceipt, receiptChunks,
  receiptDigest, receiptFieldBytes, treeInventory, verifyNativeBuildInfo, verifyNativeInputs } from './mobile-core/component-admission.mjs';
import { checkMobileBuildInfo, parseMobileBuildInfo, reviewedSource, validateMobileSource } from './mobile-core/source-admission.mjs';
import { createNativeRunner, groupAlive, nativeCapacity, nativeEnvironment } from './mobile-core/native-runner.mjs';
const nativeId = 'polaris-mobile-' + 'a'.repeat(64);
const requiredNative = ['github.com/metacubex/utls', 'github.com/sagernet/sing-tun'];

test('mobile native capacity observes cgroup ancestors and Darwin reclaimable pages', () => {
  const gib = 1024 ** 3;
  const settings = new Map(Object.entries({
    '/proc/self/status': 'Cpus_allowed_list:\t0-6,10\n',
    '/proc/self/cgroup': '0::/runner/job\n',
    '/proc/meminfo': 'MemAvailable: 16777216 kB\n',
    '/sys/fs/cgroup/runner/job/cpu.max': 'max 100000\n',
    '/sys/fs/cgroup/runner/cpu.max': '200000 100000\n',
    '/sys/fs/cgroup/cpu.max': 'max 100000\n',
    '/sys/fs/cgroup/runner/memory.max': String(7 * gib),
    '/sys/fs/cgroup/runner/memory.current': String(2 * gib),
  }));
  const linux = () => nativeCapacity({ platform: 'linux', logicalCPUs: 16, load1: 0, read: path => settings.get(path) ?? '' });
  const v2 = linux();
  assert.equal(v2.affinityCPUs, 8);
  assert.equal(v2.quotaCPUs, 2);
  assert.equal(v2.jobCap, 2);
  assert.equal(v2.availableMemoryBytes, 5 * gib);
  assert.equal(v2.osMemoryObservationBytes, 16 * gib);
  assert.deepEqual(v2.cgroupMemoryConstraints[0], { version: 2, path: '/sys/fs/cgroup/runner',
    limitBytes: 7 * gib, usageBytes: 2 * gib, headroomBytes: 5 * gib });
  settings.set('/proc/self/cgroup', '2:cpu,cpuacct:/job\n3:memory:/job\n');
  settings.set('/sys/fs/cgroup/cpu,cpuacct/job/cpu.cfs_quota_us', '350000');
  settings.set('/sys/fs/cgroup/cpu,cpuacct/job/cpu.cfs_period_us', '100000');
  settings.set('/sys/fs/cgroup/memory/job/memory.limit_in_bytes', String(6 * gib));
  settings.set('/sys/fs/cgroup/memory/job/memory.usage_in_bytes', String(gib));
  settings.set('/sys/fs/cgroup/memory/memory.limit_in_bytes', '9223372036854771712');
  settings.set('/sys/fs/cgroup/memory/memory.usage_in_bytes', '1');
  const v1 = linux();
  assert.equal(v1.cgroupVersion, 1);
  assert.equal(v1.quotaCPUs, 3.5);
  assert.equal(v1.jobCap, 2);
  assert.equal(v1.memorySource, 'cgroup-v1-headroom');
  assert.match(JSON.stringify(v1), /"limitBytes":9223372036854771712/);
  settings.clear();
  assert.deepEqual(linux().unknown, ['memory', 'cpu-quota', 'container-memory']);
  assert.equal(linux().jobCap, 1);

  const vm = 'Mach Virtual Memory Statistics: (page size of 16384 bytes)\n' +
    'Pages free: 300000.\nPages inactive: 600000.\nPages speculative: 0.\nPages wired down: 9999.\n';
  const darwin = nativeCapacity({ platform: 'darwin', logicalCPUs: 8, load1: 1, observeVM: () => vm });
  assert.equal(darwin.jobCap, 6);
  assert.equal(nativeCapacity({ platform: 'darwin', logicalCPUs: 3, load1: 15, observeVM: () => vm }).jobCap, 3);
  assert.equal(darwin.availableMemoryBytes, 900_000 * 16_384);
  assert.equal(darwin.osMemoryObservationKind, 'reclaimable-page-subset-not-complete-available-memory');
  assert.equal(nativeCapacity({ platform: 'darwin', observeVM: () => '' }).jobCap, 1);
  const original = { CARGO_BUILD_JOBS: '2', GOMAXPROCS: '99', DO_NOT_EXPORT_SECRET: 'fixture' };
  const applied = nativeEnvironment(original, darwin);
  assert.deepEqual(applied.env, { ...original, GOMAXPROCS: '6' });
  assert.deepEqual(applied.observation.appliedEnvironment, { CARGO_BUILD_JOBS: 2, GOMAXPROCS: 6 });
  assert.equal(original.GOMAXPROCS, '99');
  assert.doesNotMatch(JSON.stringify(applied.observation), /DO_NOT_EXPORT_SECRET/);
  for (const invalid of ['0', '-1', 'auto', '١', '', true, 2]) {
    assert.throws(() => nativeEnvironment({ GOMAXPROCS: invalid }, darwin), /positive integer/);
  }
});

const nativeContract = { budget: { buildPeakReserveBytes: 1024, cacheMaxBytes: 1024 } };
const nativeRunnerURL = new URL('./mobile-core/native-runner.mjs', import.meta.url).href;
const unixNative = ['linux', 'darwin'].includes(process.platform);

function nativeFixture(t) {
  const folder = mkdtempSync(join(realpathSync(tmpdir()), 'polaris-native-scope-'));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const env = { ...process.env, POLARIS_BUILD_BUDGET_ROOT: join(folder, 'budget') };
  delete env.POLARIS_BUILD_RESERVATION_FD;
  return { folder, env };
}

test('mobile producer retains held reservation identity and projects pressured original streams in order',
  { skip: !unixNative }, async t => {
    const { folder, env } = nativeFixture(t);
    const runner = createNativeRunner({ env });
    const work = join(folder, 'work'), cache = join(folder, 'cache'), log = join(work, 'original.log');
    assert.equal(runner.hasReservation(), false);
    let release, late;
    await runner.withLease(work, cache, nativeContract, async () => {
      assert.equal(runner.hasReservation(), true);
      late = new Promise(resolve => { release = resolve; }).then(() => runner.run([process.execPath, '-v']));
      const second = createNativeRunner({ env });
      await assert.rejects(second.withReservation(work, nativeContract, () => assert.fail('double lease admitted')), /already owns/);
      await assert.rejects(second.withReservation(join(folder, 'different-work'), nativeContract,
        () => assert.fail('peak oversold'), { reserveBytes: Number.MAX_SAFE_INTEGER }), /exhaust free space/);
      const nested = await runner.run([process.execPath, '--input-type=module', '-e', `
        import { createNativeRunner } from ${JSON.stringify(nativeRunnerURL)};
        const child = createNativeRunner();
        await child.withReservation(${JSON.stringify(join(folder, 'nested'))}, ${JSON.stringify(nativeContract)}, async () => {
          if (!process.env.POLARIS_BUILD_RESERVATION_FD) process.exit(9);
          console.log('nested');
        });
      `]);
      assert.equal(nested, 'nested\n');
      const paths = readdirSync(env.POLARIS_BUILD_BUDGET_ROOT).filter(path => path.endsWith('.reservation'));
      assert.equal(paths.length, 1, 'space rejection leaves no new ledger slot');
      const row = paths.map(path => join(env.POLARIS_BUILD_BUDGET_ROOT, path))
        .find(path => readFileSync(path, 'utf8').includes(JSON.stringify(work)));
      chmodSync(row, 0o644);
      try {
        await assert.rejects(runner.withReservation(join(folder, 'nested'), nativeContract,
          () => assert.fail('insecure inherited lease admitted')), /identity differs/);
      } finally {
        chmodSync(row, 0o600);
      }
      await runner.run([process.execPath, '-e', `
        process.stderr.write('first stderr\\r\\n');
        process.stdout.write(Buffer.alloc(3 * 1024 * 1024, 97));
        process.stdout.write('💡\\r\\n');
        process.stderr.write('last stderr');
      `], { log, capture: 'none' });
      await runner.run([process.execPath, '-e', "process.stdout.write('second stdout')"], { log, capture: 'none' });
      const first = Buffer.concat([Buffer.alloc(3 * 1024 * 1024, 97), Buffer.from('💡\r\n')]);
      const stderr = Buffer.from('first stderr\r\nlast stderr');
      assert.deepEqual(readFileSync(log), Buffer.concat([first, stderr, Buffer.from('second stdout')]));
      assert.deepEqual(readFileSync(log + '.stdout.raw'), Buffer.concat([first, Buffer.from('second stdout')]));
      assert.deepEqual(readFileSync(log + '.stderr.raw'), stderr);
      await assert.rejects(runner.run([process.execPath, '-e', "console.error('real failure'); process.exit(4)"]),
        /actual tool failed.*real failure/);
      const invalid = join(work, 'invalid.log');
      await assert.rejects(runner.run([process.execPath, '-e', 'process.stdout.write(Buffer.from([0xff, 0xfe]))'],
        { log: invalid, capture: 'none' }), /encoded data/);
      assert.deepEqual(readFileSync(invalid), Buffer.from([0xff, 0xfe]));
      assert.deepEqual(JSON.parse(readFileSync(row, 'utf8')).groups, []);
      const progressPath = join(work, 'progress');
      const progressFd = openSync(progressPath, 'w');
      try {
        const output = await runner.run([process.execPath, '-e', `
          const fs = require('node:fs');
          if (process.env.POLARIS_BUILD_RESERVATION_FD !== '4') process.exit(4);
          fs.writeSync(3, 'original side channel\\n');
          console.log('original stdout');
        `], { progressFd: { fd: progressFd, childFd: 3 }, observationPhase: 'carrier-command' });
        assert.equal(output, 'original stdout\n');
      } finally {
        closeSync(progressFd);
      }
      const progressRows = readFileSync(progressPath, 'utf8').trim().split('\n');
      assert.ok(progressRows.includes('original side channel'));
      const observations = progressRows.filter(row => row.startsWith('APPLE_TOOL_PROGRESS='))
        .map(row => JSON.parse(row.slice('APPLE_TOOL_PROGRESS='.length)));
      assert.deepEqual(observations.map(row => row.event), ['start', 'waiting', 'end']);
      assert.equal(observations[2].stdoutBytes, 'original stdout\n'.length);
    });
    assert.equal(JSON.parse(readFileSync(join(work, 'budget-observation.json'), 'utf8')).cleanupPerformed, false);
    assert.equal(runner.hasReservation(), false);
    release();
    await assert.rejects(late, /native reservation scope already closed/);
  });

test('mobile bounded collectors retain an exact capped prefix and wait for original group cleanup',
  { skip: !unixNative }, async t => {
    const { env } = nativeFixture(t), runner = createNativeRunner({ env });
    const chunks = [];
    const append = part => { chunks.push(part); };
    const capped = await runner.runBounded([process.execPath, '-e',
      "process.stdout.write(Buffer.from('abcdefghijkl')); setInterval(() => {}, 1000)"], {
      stdoutLimit: 9, stderrLimit: 0, onStdout: append, onStdoutOverflow: append, chunkBytes: 4,
    });
    assert.deepEqual(capped, { complete: false, reason: 'stdout-budget', cleanupComplete: true,
      stdoutBytesObserved: 10, stderrBytesObserved: 0 });
    assert.equal(Buffer.concat(chunks).toString(), 'abcdefghij');
    const stderr = await runner.runBounded([process.execPath, '-e', "process.stderr.write('a private error')"],
      { stdoutLimit: 32, stderrLimit: 4 });
    assert.deepEqual(stderr, { complete: false, reason: 'stderr-budget', cleanupComplete: true,
      stdoutBytesObserved: 0, stderrBytesObserved: 5 });
    const timed = await runner.runBounded([process.execPath, '-e', 'setInterval(() => {}, 1000)'],
      { stdoutLimit: 32, stderrLimit: 32, timeoutSeconds: 0.15, cleanupSeconds: 1 });
    assert.deepEqual(timed, { complete: false, reason: 'deadline', cleanupComplete: true,
      stdoutBytesObserved: 0, stderrBytesObserved: 0 });
  });

test('mobile producer enforces the filesystem peak and recovers a full reservation ledger',
  { skip: !unixNative }, async t => {
    const { folder, env } = nativeFixture(t);
    const { bavail, frsize } = statfsSync(folder, { bigint: true });
    const available = bavail * frsize - 1024n ** 3n;
    const reserveBytes = Number(available * 3n / 5n);
    assert.ok(Number.isSafeInteger(reserveBytes) && reserveBytes > 0, 'fixture filesystem has observed build headroom');
    const first = createNativeRunner({ env }), second = createNativeRunner({ env });
    const left = join(folder, 'left'), right = join(folder, 'right');
    const peak = { reserveBytes };
    await second.withReservation(right, nativeContract, () => {}, peak);
    await first.withReservation(left, nativeContract, async () => {
      await assert.rejects(second.withReservation(right, nativeContract, () => assert.fail('same peak sold twice'), peak),
        /shared filesystem peak reservations exhaust free space/);
    }, peak);
    await second.withReservation(right, nativeContract, () => {}, peak);

    const budget = env.POLARIS_BUILD_BUDGET_ROOT, filesystem = statSync(budget).dev;
    const slotName = work => createHash('sha256').update(work).digest('hex') + '.reservation';
    const slotPath = work => join(budget, slotName(work));
    const slots = () => readdirSync(budget).filter(name => name.endsWith('.reservation'));
    const rejected = join(folder, 'rejected-after-create');
    mkdirSync(rejected, { mode: 0o700 });
    const savedMask = process.umask(0o200);
    try {
      await assert.rejects(second.withReservation(rejected, nativeContract, () => assert.fail('invalid mode admitted')),
        /budget lock identity differs/);
      assert.equal(existsSync(slotPath(rejected)), false);
    } finally {
      process.umask(savedMask);
    }
    if (process.platform === 'linux') {
      // Escape expansion exceeds the row bound before reaching Linux's path bound.
      const longWork = join(folder, ...Array(7).fill(String.fromCharCode(1).repeat(200)));
      await assert.rejects(second.withReservation(longWork, nativeContract, () => assert.fail('oversized row admitted')),
        /reservation record bounds/);
      assert.equal(existsSync(slotPath(longWork)), false);
      writeFileSync(slotPath(longWork), '', { mode: 0o600 });
      await assert.rejects(second.withReservation(longWork, nativeContract, () => assert.fail('oversized row admitted')),
        /reservation record bounds/);
      assert.equal(statSync(slotPath(longWork)).size, 0, 'error preserves an existing slot');
      unlinkSync(slotPath(longWork));
    }
    const seed = (work, groups = []) => {
      writeFileSync(slotPath(work), JSON.stringify({
        schema: 'polaris-mobile-filesystem-reservation-v1', slot: slotName(work),
        work, filesystem, groups, reserveBytes: 1024,
      }), { mode: 0o600 });
    };
    const missing = [join(folder, 'retired-1'), join(folder, 'retired-2')];
    const retained = join(folder, 'retained-group'), redirect = join(folder, 'redirect');
    const ambiguous = join(redirect, 'missing'), legacy = join(folder, 'legacy-empty');
    const excess = join(folder, 'excess-empty'), next = join(folder, 'next'), denied = join(folder, 'denied');
    await first.withReservation(left, nativeContract, async () => {
      // The held description is still authoritative after the work path disappears.
      rmSync(left, { recursive: true });
      symlinkSync(right, redirect, 'dir');
      seed(ambiguous);
      seed(retained, [2_147_483_647]);
      for (const work of missing) seed(work);
      for (let index = 0; index < 122; index++) {
        const work = join(folder, 'present-' + index);
        mkdirSync(work, { mode: 0o700 });
        seed(work);
      }
      writeFileSync(slotPath(legacy), '', { mode: 0o600 });
      assert.equal(slots().length, 129);
      writeFileSync(slotPath(excess), '', { mode: 0o600 });
      assert.equal(slots().length, 130);
      await assert.rejects(second.withReservation(next, nativeContract, () => assert.fail('unbounded ledger accepted')),
        /reservation ledger slot budget exceeded/);
      assert.equal(slots().length, 130);
      unlinkSync(slotPath(excess));
      await assert.rejects(second.withReservation(next, nativeContract, () => assert.fail('peak oversold'),
        { reserveBytes: Number.MAX_SAFE_INTEGER }), /shared filesystem peak reservations exhaust free space/);
      for (const work of missing) assert.equal(existsSync(slotPath(work)), false);
      for (const work of [left, retained, ambiguous, legacy]) assert.equal(existsSync(slotPath(work)), true);
      assert.equal(existsSync(slotPath(next)), false);
      await second.withReservation(next, nativeContract, () => assert.equal(slots().length, 128));
      await assert.rejects(second.withReservation(denied, nativeContract, () => assert.fail('full ledger accepted')),
        /reservation ledger slot budget exceeded/);
      assert.equal(existsSync(slotPath(denied)), false);
      assert.equal(slots().length, 128);
    });
  });

test('mobile producer SIGTERM waits for native child and descendants before clearing the journal',
  { skip: !unixNative }, async t => {
    const { folder, env } = nativeFixture(t);
    const work = join(folder, 'work'), ready = join(folder, 'ready');
    const descendant = `
      const fs = require('node:fs');
      process.once('SIGTERM', () => process.exit(0));
      fs.writeFileSync(${JSON.stringify(ready)}, process.pid + '\\n');
      setInterval(() => {}, 1000);
    `;
    const tool = `
      const { spawn } = require('node:child_process');
      process.on('SIGTERM', () => {});
      const child = spawn(process.execPath, ['-e', ${JSON.stringify(descendant)}], { stdio: 'inherit' });
      child.once('exit', () => process.exit(143));
    `;
    const fixture = `
      import { createNativeRunner } from ${JSON.stringify(nativeRunnerURL)};
      const runner = createNativeRunner();
      try {
        await runner.withReservation(${JSON.stringify(work)}, ${JSON.stringify(nativeContract)}, () =>
          runner.run([process.execPath, '-e', ${JSON.stringify(tool)}]));
      } catch (error) {
        if (error.message !== 'native operation interrupted') throw error;
        process.exitCode = 5;
      }
    `;
    const child = spawn(process.execPath, ['--input-type=module', '-e', fixture], { env, stdio: 'pipe' });
    let completed = false, pgid;
    const done = once(child, 'close');
    try {
      for (let retries = 0; retries < 300 && !existsSync(ready); retries++) await delay(20);
      assert.ok(existsSync(ready), 'nested native process started');
      const budget = env.POLARIS_BUILD_BUDGET_ROOT;
      const name = readdirSync(budget).find(path => path.endsWith('.reservation'));
      const journal = join(budget, name);
      [pgid] = JSON.parse(readFileSync(journal, 'utf8')).groups;
      const member = Number(readFileSync(ready, 'utf8'));
      assert.ok(groupAlive(pgid));
      assert.doesNotThrow(() => process.kill(member, 0));
      child.kill('SIGTERM');
      assert.deepEqual(await done, [5, null]);
      completed = true;
      assert.equal(groupAlive(pgid), false);
      assert.throws(() => process.kill(member, 0), { code: 'ESRCH' });
      assert.deepEqual(JSON.parse(readFileSync(journal, 'utf8')).groups, []);
      await createNativeRunner({ env }).withReservation(work, nativeContract, () => {});
    } finally {
      if (!completed) {
        if (pgid && groupAlive(pgid)) process.kill(-pgid, 'SIGKILL');
        child.kill('SIGKILL');
        await done;
      }
    }
  });

test('mobile producer preserves the original cancellation and cleanup errors independently',
  { skip: !unixNative }, async t => {
    const { folder, env } = nativeFixture(t);
    const work = join(folder, 'work'), ready = join(folder, 'ready'), log = join(folder, 'original.log');
    const controller = new AbortController();
    const runner = createNativeRunner({ env, signal: controller.signal });
    const tool = `
      process.once('SIGTERM', () => {
        process.stderr.write(Buffer.from([0xff]), () => process.exit(0));
      });
      require('node:fs').writeFileSync(${JSON.stringify(ready)}, process.pid + '\\n');
      setInterval(() => {}, 1000);
    `;
    const original = new Error('original caller cancellation');
    await runner.withReservation(work, nativeContract, async () => {
      const operation = runner.run([process.execPath, '-e', tool], { log, capture: 'none', timeoutSeconds: 12 });
      const refused = assert.rejects(operation, error => {
        assert.equal(error.message, 'native operation interrupted');
        assert.equal(error.cause, original);
        assert.equal(error.secondary.length, 1);
        assert.match(error.secondary[0].message, /encoded data/);
        return true;
      });
      let pid;
      try {
        for (let attempts = 0; attempts < 200 && !existsSync(ready); attempts++) await delay(15);
        assert.ok(existsSync(ready), 'tool is ready to report secondary failure while draining');
        pid = Number(readFileSync(ready, 'utf8'));
        assert.ok(groupAlive(pid));
      } finally {
        controller.abort(original);
        await refused;
      }
      assert.equal(groupAlive(pid), false);
      assert.deepEqual(readFileSync(log), Buffer.from([0xff]));
      assert.deepEqual(readFileSync(log + '.stderr.raw'), Buffer.from([0xff]));
    });
    const second = createNativeRunner({ env });
    await second.withReservation(work, nativeContract, () => {});
  });

test('mobile component receipts preserve legacy canonical bytes and refuse unbound layouts', t => {
  const root = mkdtempSync(join(tmpdir(), 'mobile-component-receipt-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const value = { schema: 'small-control', utf8: '中文', number: 1.25, nested: [null, true, { b: 2, a: 1 }] };
  const frozen = '{"nested":[null,true,{"a":1,"b":2}],"number":1.25,"schema":"small-control","utf8":"中文"}';
  assert.equal(canonical(value).toString(), frozen);
  assert.equal(receiptDigest(value), createHash('sha256').update(frozen).digest('hex'));
  assert.deepEqual(receiptFieldBytes(value), { schema: 15, utf8: 8, number: 4, nested: 25 });
  const receipt = join(root, 'receipt.json');
  writeReceipt(receipt, value);
  assert.equal(readFileSync(receipt, 'utf8').includes('\\u4e2d\\u6587'), true);
  assert.deepEqual(readFileSync(receipt), Buffer.concat([...receiptChunks(value, { pretty: true })]));
  assert.equal(canonical(readReceipt(receipt)).toString(), frozen);
  const original = readFileSync(receipt);
  for (const bad of [{ raw: 'x'.repeat(1024 ** 2 + 1) }, { raw: Infinity }, { raw: 1n << 257n }]) {
    assert.throws(() => writeReceipt(receipt, bad), /receipt JSON/);
    assert.deepEqual(readFileSync(receipt), original);
    assert.equal(existsSync(receipt + '.tmp'), false);
  }
  for (const raw of ['[]', '{"a":1,"a":2}', '{"a":NaN}', '['.repeat(65) + '0' + ']'.repeat(65), '']) {
    writeFileSync(receipt, raw);
    assert.throws(() => readReceipt(receipt));
  }
});

test('mobile native provenance still binds original files and bounded relative framework links', { skip: process.platform === 'win32' }, async t => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'mobile-component-native-')));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const cache = join(root, 'cache'), scratch = join(root, 'scratch'), work = join(scratch, 'work');
  mkdirSync(cache);
  mkdirSync(work, { recursive: true });
  const object = join(work, 'module.o'), log = join(scratch, 'original-bind.log');
  writeFileSync(object, 'original object');
  writeFileSync(log, 'WORK=' + work + '\n');
  const facts = await collectNativeInputs({ scratch, log, platform: 'android', cache });
  await verifyNativeInputs({ facts, scratch, log });
  writeFileSync(object, 'modified object');
  await assert.rejects(verifyNativeInputs({ facts, scratch, log }), /actual native input bytes changed/);
  const framework = join(root, 'Libbox.framework');
  mkdirSync(join(framework, 'Versions/A'), { recursive: true });
  writeFileSync(join(framework, 'Versions/A/Libbox'), 'static original');
  writeFileSync(join(framework, 'Versions/A/empty'), '');
  symlinkSync('A', join(framework, 'Versions/Current'));
  symlinkSync('Versions/Current/Libbox', join(framework, 'Libbox'));
  const inventory = treeInventory(framework);
  assert.equal(inventory.find(row => row.path === 'Libbox').target, 'Versions/Current/Libbox');
  assert.equal(inventory.find(row => row.path === 'Versions/A/empty').bytes, 0);
  symlinkSync(object, join(framework, 'escape'));
  assert.throws(() => treeInventory(framework), /inside the same component/);
});

test('mobile producer reports the original nonzero tool exit while cleaning its remaining group',
  { skip: !unixNative }, async t => {
    const { folder, env } = nativeFixture(t);
    const work = join(folder, 'work'), ready = join(folder, 'group'), terminated = join(folder, 'terminated');
    const log = join(folder, 'native.log');
    const original = 'original tool cache verification failed';
    const descendant = `
      const fs = require('node:fs');
      process.on('SIGTERM', () => {
        fs.writeFileSync(${JSON.stringify(terminated)}, 'done');
        process.exit(0);
      });
      fs.writeFileSync(${JSON.stringify(ready)}, String(process.ppid));
      setInterval(() => {}, 1000);
    `;
    const primary = `
      const { spawn } = require('node:child_process');
      const { existsSync } = require('node:fs');
      spawn(process.execPath, ['-e', ${JSON.stringify(descendant)}], { stdio: 'ignore' }).unref();
      const ready = setInterval(() => {
        if (!existsSync(${JSON.stringify(ready)})) return;
        clearInterval(ready);
        process.stderr.write(${JSON.stringify(original + '\n')}, () => process.exit(7));
      }, 20);
    `;
    const runner = createNativeRunner({ env });
    await runner.withReservation(work, nativeContract, async () => {
      await assert.rejects(runner.run([process.execPath, '-e', primary], {
        log, capture: 'none', timeoutSeconds: 5,
      }), error => {
        assert.match(error.message, /actual tool failed/);
        assert.ok(error.message.includes(original));
        return true;
      });
      const group = Number(readFileSync(ready, 'utf8'));
      assert.equal(groupAlive(group), false);
      assert.equal(readFileSync(terminated, 'utf8'), 'done');
      assert.equal(readFileSync(log, 'utf8'), original + '\n');
      const budget = env.POLARIS_BUILD_BUDGET_ROOT;
      const journal = readdirSync(budget).find(path => path.endsWith('.reservation'));
      assert.deepEqual(JSON.parse(readFileSync(join(budget, journal), 'utf8')).groups, []);
    });
  });

test('mobile producer joins a managed wrapper before reporting nested cleanup complete',
  { skip: !unixNative }, async t => {
    const { folder, env } = nativeFixture(t);
    const work = join(folder, 'work'), ready = join(folder, 'ready');
    const finished = join(folder, 'finished'), termMarker = join(folder, 'term');
    const leaf = `
      const fs = require('node:fs');
      process.on('SIGTERM', () => fs.writeFileSync(${JSON.stringify(termMarker)}, 'received'));
      fs.writeFileSync(${JSON.stringify(ready)}, String(process.pid));
      setInterval(() => {}, 1000);
    `;
    const wrapper = `
      import { createNativeRunner, groupAlive } from ${JSON.stringify(nativeRunnerURL)};
      import { readFileSync, writeFileSync } from 'node:fs';
      const runner = createNativeRunner();
      await runner.withReservation(${JSON.stringify(work)}, ${JSON.stringify(nativeContract)}, async () => {
        const result = await runner.runBounded([process.execPath, '-e', ${JSON.stringify(leaf)}],
          { stdoutLimit: 32, stderrLimit: 32, cleanupSeconds: 0.6 });
        const leaf = Number(readFileSync(${JSON.stringify(ready)}, 'utf8'));
        writeFileSync(${JSON.stringify(finished)}, JSON.stringify({ ...result, leafGone: !groupAlive(leaf) }));
      });
      process.exitCode = 7;
    `;
    const controller = new AbortController(), runner = createNativeRunner({ env, signal: controller.signal });
    await runner.withReservation(work, nativeContract, async () => {
      const pending = runner.runBounded([process.execPath, '--input-type=module', '-e', wrapper], {
        stdoutLimit: 32, stderrLimit: 1024, cleanupSeconds: 0.6, downstreamCleanupSeconds: 0.65,
      });
      let group;
      try {
        for (let attempt = 0; attempt < 300 && !existsSync(ready); attempt++) await delay(20);
        assert.ok(existsSync(ready), 'TERM-resistant nested native leaf started');
        group = Number(readFileSync(ready, 'utf8'));
        assert.ok(groupAlive(group));
        controller.abort(new Error('original caller cancellation'));
        const result = await pending;
        assert.equal(result.reason, 'interrupted');
        assert.equal(result.cleanupComplete, true);
        assert.equal(groupAlive(group), false, 'outer cleanup waits for the original detached leaf');
        assert.equal(readFileSync(termMarker, 'utf8'), 'received');
        assert.deepEqual(JSON.parse(readFileSync(finished, 'utf8')), {
          complete: false, reason: 'interrupted', cleanupComplete: true, stdoutBytesObserved: 0,
          stderrBytesObserved: 0, leafGone: true,
        });
      } finally {
        controller.abort();
        await pending;
        if (group && groupAlive(group)) process.kill(-group, 'SIGKILL');
      }
    });
  });

test('mobile producer retains uncertain cleanup after forcing a managed wrapper to exit',
  { skip: !unixNative }, async t => {
    const { folder, env } = nativeFixture(t);
    const ready = join(folder, 'wrapper'), work = join(folder, 'work');
    const wrapper = `
      process.on('SIGTERM', () => {});
      require('node:fs').writeFileSync(${JSON.stringify(ready)}, String(process.pid));
      setInterval(() => {}, 1000);
    `;
    const controller = new AbortController(), runner = createNativeRunner({ env, signal: controller.signal });
    await runner.withReservation(work, nativeContract, async () => {
      const pending = runner.runBounded([process.execPath, '-e', wrapper], {
        stdoutLimit: 32, stderrLimit: 32, cleanupSeconds: 0.6, downstreamCleanupSeconds: 0.6,
      });
      try {
        for (let attempt = 0; attempt < 300 && !existsSync(ready); attempt++) await delay(20);
        assert.ok(existsSync(ready), 'managed wrapper ready before cancellation');
        const group = Number(readFileSync(ready, 'utf8'));
        controller.abort();
        const { reason, cleanupComplete } = await pending;
        assert.equal(reason, 'cleanup-incomplete');
        assert.equal(cleanupComplete, false);
        assert.equal(groupAlive(group), false, 'only this direct group is proven closed');
        const budget = env.POLARIS_BUILD_BUDGET_ROOT;
        const journal = readdirSync(budget).find(path => path.endsWith('.reservation'));
        assert.deepEqual(JSON.parse(readFileSync(join(budget, journal), 'utf8')).groups, [group]);
      } finally {
        controller.abort();
        await pending;
      }
    });
  });

test('mobile module list admits exact Go rows and rejects ambiguous or incomplete output', t => {
  const folder = mkdtempSync(join(tmpdir(), 'mobile-module-list-'));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const report = join(folder, 'go list.json');
  const verifier = fileURLToPath(new URL('./mobile-core/source-admission.mjs', import.meta.url));
  const read = raw => {
    writeFileSync(report, raw);
    return spawnSync(process.execPath, [verifier, '--module-list', report], { encoding: 'utf8', timeout: 30_000 });
  };
  const firstRow = '{"Path":"example.org/a","Replace":{"Dir":"a } directory"},"futureNumber":9007199254740993}';
  const secondRow = '{"Path":"example.org/b","Indirect":true}';
  const good = read('\n' + firstRow + secondRow + '\r\n');
  assert.equal(good.status, 0, good.stderr);
  assert.equal(good.stdout, '[' + firstRow + ',' + secondRow + ']\n');
  for (const bad of ['', firstRow + firstRow, '[]', '{"Version":"v1"}', firstRow + '{"Path":',
    firstRow + 'incomplete', '{"Path":"a","\\u0050ath":"b"}',
    '\uFEFF' + firstRow, Buffer.from(firstRow, 'utf16le')]) {
    const rejected = read(bad);
    assert.equal(rejected.status, 1, rejected.stderr);
    assert.equal(rejected.stdout, '');
  }
});

test('reviewed source observes every vendor object and enforces the independent Meta binding', { skip: process.platform === 'win32' }, async t => {
  const folder = realpathSync(mkdtempSync(join(tmpdir(), 'reviewed-mobile-source-')));
  try {
    const root = join(folder, 'source');
    mkdirSync(root);
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')));
    Object.assign(env, { GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: devNull, GIT_NO_REPLACE_OBJECTS: '1', GIT_TERMINAL_PROMPT: '0' });
    const git = (...args) => execFileSync('git', args, { cwd: root, env, encoding: 'utf8' }).trim();
    const write = (path, bytes) => {
      const target = join(root, path);
      mkdirSync(dirname(target), { recursive: true });
      writeFileSync(target, bytes);
    };
    const sha = bytes => createHash('sha256').update(bytes).digest('hex');
    const source = JSON.parse(readFileSync(new URL('mobile-core/source-contract.json', import.meta.url)));
    write('.gitignore', '/build/\n*.overlay\n');
    write(source.declaredTagsSource.path, 'package main\n');
    source.declaredTagsSource.sha256 = sha('package main\n');
    const policy = source.sourcePolicy, { metacubex: meta } = policy;
    const vendors = Object.entries(policy.vendors);
    const changedFiles = ['conn.go', 'reality.go'];
    const metaFiles = [...changedFiles, 'nested.txt',
      ...Array.from({ length: meta.replacementFileCount - changedFiles.length - 1 }, (_, n) => 'nested/' + n)];
    for (const [name, pin] of vendors) {
      const files = name === meta.module ? metaFiles : ['package.txt'];
      for (const file of files) write(join(pin.replacementPath, file), 'original\n');
      pin.replacementFileCount = files.length;
    }
    symlinkSync('.gitignore', join(root, 'third_party/tailscale/.stignore'));
    write('third_party/tailscale/.gitignore', '');
    policy.vendors['github.com/sagernet/tailscale'].replacementFileCount += 2;
    write('go.mod', [`module ${source.goModule}`, `go ${policy.goDirective}`, `toolchain ${policy.toolchain}`, 'require (',
      '\tgithub.com/sagernet/gomobile ' + source.gomobileVersion, ...vendors.map(([name, pin]) => `\t${name} ${pin.version}`),
      ')', 'replace (', ...vendors.map(([name, pin]) => `\t${name} => ${pin.replacementPath}`), ')', ''].join('\n'));
    write('go.sum', 'reviewed sum\n');
    for (const [file, key] of [['go.mod', 'goModSha256'], ['go.sum', 'goSumSha256']]) {
      policy[key] = source[key] = sha(readFileSync(join(root, file)));
    }
    const patch = 'reviewed patch\n';
    write(meta.patchPath, patch);
    meta.patchSha256 = sha(patch);
    const binding = { schema: 'polaris-repository-module-replacement-v1', module: meta.module,
      upstreamRepository: 'https://github.com/MetaCubeX/utls', upstreamCommit: meta.upstreamCommit,
      upstreamVersion: meta.version, upstreamH1: meta.upstreamH1, upstreamModuleZipSHA256: meta.upstreamZipSha256,
      replacementPath: meta.replacementPath, patch: meta.patchPath, patchSHA256: meta.patchSha256, changedFiles,
      files: Object.fromEntries(metaFiles.map(name => [name, { bytes: 9,
        beforeSHA256: sha(changedFiles.includes(name) ? 'upstream\n' : 'original\n'), afterSHA256: sha('original\n') }])) };
    function writeBinding() {
      const bytes = JSON.stringify(binding);
      write(meta.bindingPath, bytes);
      meta.bindingSha256 = sha(bytes);
    }
    writeBinding();
    git('init', '-q', '--object-format=sha1');
    git('add', '-f', '.');
    git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'reviewed source fixture');
    const tag = (...args) => git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'tag', '-a', source.sourceTag, ...args);
    const ref = 'refs/tags/' + source.sourceTag;
    tag('-m', 'immutable source object');
    source.sourceTagObject = git('rev-parse', ref);
    policy.sourceCommit = source.sourceCommit = git('rev-parse', 'HEAD');
    policy.sourceTree = source.sourceTree = git('rev-parse', 'HEAD^{tree}');
    for (const [, pin] of vendors) pin.replacementTree = git('rev-parse', 'HEAD:' + pin.replacementPath.slice(2));
    meta.replacementTree = policy.vendors[meta.module].replacementTree;

    const observe = () => reviewedSource(root, validateMobileSource(source));
    const observation = observe();
    assert.equal(observation.schema, 'polaris-reviewed-source-observation-v2');
    assert.equal(observation.replacementFileCount, metaFiles.length);
    assert.deepEqual(observation.vendors, Object.fromEntries(vendors.map(([name, pin]) =>
      [name, { path: pin.replacementPath, tree: pin.replacementTree, files: pin.replacementFileCount }])));
    await t.test('both hosted platform slots admit the same annotated checkout and canonical receipt', () => {
      // The origin retains the pinned object but advertises a different tag.
      // Remap only this fixture's fetch to local Git while recording exact argv.
      tag('--force', '-m', 'different advertised tag');
      assert.notEqual(git('rev-parse', ref), source.sourceTagObject);
      git('config', 'uploadpack.allowAnySHA1InWant', 'true');
      const wrapperDir = join(folder, 'git-bin');
      mkdirSync(wrapperDir);
      const executable = join(wrapperDir, 'git');
      const fetchLog = join(folder, 'fetches.jsonl');
      const actualGit = execFileSync('which', ['git'], { encoding: 'utf8' }).trim();
      writeFileSync(executable, '#!' + process.execPath + '\n' + `
const fs = require('node:fs');
const { spawnSync } = require('node:child_process');
const args = process.argv.slice(2), fetch = args.indexOf('fetch');
if (args[1] === 'init' && (fs.statSync(args[3]).mode & 0o777) !== 0o700) process.exit(95);
if (fetch >= 0) {
  if (args[fetch + 3] !== ${JSON.stringify(source.sourceURL)}) process.exit(93);
  fs.appendFileSync(${JSON.stringify(fetchLog)}, JSON.stringify(args.slice(fetch)) + '\\n');
  args[fetch + 3] = ${JSON.stringify(pathToFileURL(root).href)};
}
const result = spawnSync(${JSON.stringify(actualGit)}, args, { stdio: 'inherit' });
process.exit(result.status ?? 94);
`, { mode: 0o700 });
      const forkInput = new URL('mobile-core/fork-input.mjs', import.meta.url).href;
      const envWithTrap = { ...env, PATH: wrapperDir + delimiter + env.PATH,
        GIT_DIR: join(folder, 'wrong.git'), GIT_WORK_TREE: join(folder, 'wrong-worktree') };
      function adapter(slot, value = source) {
        return spawnSync(process.execPath, ['--input-type=module', '-e', `
          import { readFileSync } from 'node:fs';
          import { canonical, prepareSource, verifySource } from ${JSON.stringify(forkInput)};
          const value = JSON.parse(readFileSync(0, 'utf8'));
          const slot = process.argv[1];
          console.log(JSON.stringify([await prepareSource(slot, value), await verifySource(slot, value), canonical(value).toString()]));
        `, slot], { cwd: folder, env: envWithTrap, input: JSON.stringify(value), encoding: 'utf8', timeout: 30_000 });
      }
      const requested = ['fetch', '--depth=1', '--no-tags', source.sourceURL, source.sourceTagObject + ':' + ref];
      const android = join(folder, 'android-source'), apple = join(folder, 'apple-source');
      let canonical;
      for (const slot of [android, apple]) {
        const prepared = adapter(slot);
        assert.equal(prepared.status, 0, prepared.stderr);
        const [receipt, verified, bytes] = JSON.parse(prepared.stdout);
        canonical = bytes;
        assert.deepEqual(receipt, {
          schema: 'polaris-mobile-source-observation-v1', sourceCommit: source.sourceCommit,
          sourceTree: source.sourceTree, sourceTag: source.sourceTag, sourceTagObject: source.sourceTagObject,
          sourceOverlay: 0, inputContractSha256: sha(bytes), artifactAcceptance: false, reviewedSource: observation,
        });
        assert.deepEqual(verified, receipt);
        assert.equal(execFileSync(actualGit, ['-C', slot, 'rev-parse', ref], { env, encoding: 'utf8' }).trim(), source.sourceTagObject);
        assert.equal(execFileSync(actualGit, ['-C', slot, 'branch', '--show-current'], { env, encoding: 'utf8' }).trim(), '');
      }
      const fetches = () => readFileSync(fetchLog, 'utf8').trim().split('\n').map(line => JSON.parse(line));
      assert.deepEqual(fetches(), [requested, requested]);
      assert.equal(adapter(android).status, 0); // Warm source never refetches the moved tag.
      assert.deepEqual(fetches(), [requested, requested]);

      const script = fileURLToPath(new URL('mobile-core/source-admission.mjs', import.meta.url));
      const verify = (slot, ...args) => spawnSync(process.execPath, [script, '--verify-checkout', slot, ...args],
        { env: envWithTrap, input: canonical, encoding: 'utf8' });
      const refuse = (result, reason) => {
        assert.equal(result.status, 1, result.stderr);
        assert.equal(result.stdout, '');
        assert.match(result.stderr, reason);
      };
      refuse(verify(join(android, 'third_party')), /worktree differs/);
      writeFileSync(join(android, 'go.sum'), 'dirty tracked bytes');
      refuse(verify(android, '--generator-outputs'), /exact and clean/);
      writeFileSync(join(android, 'go.sum'), 'reviewed sum\n');
      mkdirSync(join(android, 'build'));
      writeFileSync(join(android, 'build', 'artifact'), 'generator output');
      refuse(verify(android), /zero-overlay/);
      assert.equal(verify(android, '--generator-outputs').status, 0);
      const quotedNames = ['back\\slash', 'double"quote', 'café'];
      for (const name of quotedNames) {
        const path = join(android, 'build', name);
        writeFileSync(path, 'quoted generator name');
        refuse(verify(android, '--generator-outputs'), /zero-overlay/);
        unlinkSync(path);
      }
      execFileSync(actualGit, ['-C', android, 'config', 'core.quotePath', 'false'], { env });
      const unicodePath = join(android, 'build', quotedNames[2]);
      writeFileSync(unicodePath, 'unquoted non-ASCII generator name');
      assert.equal(verify(android, '--generator-outputs').status, 0);
      unlinkSync(unicodePath);
      writeFileSync(join(android, 'ignored.overlay'), 'foreign build input');
      refuse(verify(android, '--generator-outputs'), /zero-overlay/);

      const invalid = { ...source, declaredTagsSource: { ...source.declaredTagsSource, sha256: 'invalid' } };
      const untouched = join(folder, 'invalid-source');
      refuse(adapter(untouched, invalid), /tags declaration differs/);
      assert.equal(existsSync(untouched), false);
      refuse(adapter(untouched, { ...source, extra: 'x'.repeat(65536) }), /mobile input contract is too large/);
      assert.equal(existsSync(untouched), false);
      const redirectedSlot = join(folder, 'redirected-source');
      symlinkSync(join(folder, 'outside-source-slot'), redirectedSlot, 'dir');
      refuse(adapter(redirectedSlot), /source slot is redirected/);
      assert.equal(existsSync(join(folder, 'outside-source-slot')), false);
      const absent = { ...source, sourceTagObject: 'b'.repeat(40) };
      const rejected = join(folder, 'missing-object-source');
      refuse(adapter(rejected, absent), /immutable tag fetch failed/);
      assert.deepEqual(fetches(), [requested, requested, [...requested.slice(0, -1), absent.sourceTagObject + ':' + ref]]);
      refuse(adapter(rejected, absent), /Git verification failed/);
      assert.equal(fetches().length, 3); // An occupied rejected slot stays rejected; no branch fallback.
      assert(!readdirSync(folder).some(name => name.startsWith('.mobile-source-declaration-')));
      assert.notEqual(canonical, JSON.stringify(source));
    });
    const refuse = reason => assert.throws(observe, reason);
    meta.replacementFileCount++;
    policy.vendors[meta.module].replacementFileCount++;
    refuse(/complete reviewed Meta inventory/);
    meta.replacementFileCount--;
    policy.vendors[meta.module].replacementFileCount--;
    const target = 'third_party/sing/package.txt';
    write(target, 'different');
    refuse(/vendor bytes differ/);
    write(target, 'original\n');
    chmodSync(join(root, target), 0o755);
    refuse(/vendor mode differs/);
    chmodSync(join(root, target), 0o644);
    const redirected = dirname(join(root, target)), outside = join(folder, 'redirected');
    renameSync(redirected, outside);
    symlinkSync(outside, redirected, 'dir');
    refuse(/source directory redirected/);
    rmSync(redirected);
    renameSync(outside, redirected);
    binding.files['conn.go'].afterSHA256 = sha('different');
    writeBinding();
    refuse(/actual Meta bytes differ: conn\.go/);
    binding.files['conn.go'].afterSHA256 = sha('original\n');
    writeBinding();
    write('go.sum', 'another sum\n');
    refuse(/actual go\.sum differs/);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

function mobileBuildFixture(folder) {
  const root = realpathSync(folder);
  const source = JSON.parse(readFileSync(new URL('mobile-core/source-contract.json', import.meta.url)));
  const vendors = Object.entries(source.sourcePolicy.vendors);
  const graph = [
    { Path: 'example.org/module', Version: 'v1.2.3', Sum: 'h1:fixed' },
    { Path: source.goModule, Main: true, Dir: root },
  ];
  const modules = {
    gobind: { kind: 'mod', version: '(devel)' },
    'example.org/module': { kind: 'dep', version: 'v1.2.3', sum: 'h1:fixed' },
    [source.goModule]: { kind: 'dep', version: 'v0.0.0-00010101000000-000000000000', replacement: root },
  };
  for (const [name, pin] of vendors) {
    const directory = join(root, pin.replacementPath);
    mkdirSync(directory, { recursive: true });
    graph.push({ Path: name, Version: pin.version, Replace: { Path: pin.replacementPath, Dir: directory } });
    modules[name] = { kind: 'dep', version: pin.version, replacement: pin.replacementPath, replacementVersion: '(devel)' };
  }
  const input = (osName = 'android', arch = 'arm64', simulator = false) => {
    const android = osName === 'android', mode = android ? 'c-shared' : 'c-archive';
    const tags = [...source[android ? 'android' : 'apple'].tags, ...(android ? [] : ['ios']), ...(simulator ? ['iossimulator'] : [])];
    const facts = { goVersion: source.goVersion, path: 'gobind', modules: structuredClone(modules), settings: {
      GOOS: osName, GOARCH: arch, CGO_ENABLED: '1', '-buildmode': mode, '-trimpath': 'true', '-tags': tags.join(','),
    } };
    return { source, graph: structuredClone(graph), target: { osName, arch, mode, simulator },
      expectedId: nativeId, actualId: nativeId, facts };
  };
  return { input, vendors: vendors.map(([name]) => name) };
}

function buildInfoText(facts, name = 'libbox.so') {
  const lines = [name + ': go' + facts.goVersion, '\tpath\t' + facts.path];
  for (const [name, row] of Object.entries(facts.modules)) {
    lines.push(['', row.kind, name, row.version, row.sum ?? ''].join('\t'));
    if (Object.hasOwn(row, 'replacement')) {
      lines.push(['', '=>', row.replacement, row.replacementVersion ?? '', row.replacementSum ?? ''].join('\t'));
    }
  }
  for (const [key, value] of Object.entries(facts.settings)) lines.push('\tbuild\t' + key + '=' + JSON.stringify(value));
  return lines.join('\n') + '\n';
}

function verifyMobileBuildFixture({ facts, ...input }) {
  return checkMobileBuildInfo({ ...input, raw: buildInfoText(facts) });
}

test('native mobile BuildInfo admits each exact platform and preserves original module projection', { skip: process.platform === 'win32' }, async () => {
  const folder = mkdtempSync(join(tmpdir(), 'mobile-buildinfo-cli-'));
  try {
    const { input, vendors } = mobileBuildFixture(folder);
    const script = fileURLToPath(new URL('mobile-core/source-admission.mjs', import.meta.url));
    const report = join(folder, 'report.json');
    const appleTextFingerprint = createHash('sha256').update(
      '{"goVersion":"' + input('ios').facts.goVersion + '","modules":{},"path":null,"settings":{"text":"\\u6a39"}}',
    ).digest('hex');
    const verify = (target, tamper, edit) => {
      const { facts, graph, source, ...binding } = target;
      const evidence = target.target.osName === 'android'
        ? { graph, source, ...binding, raw: buildInfoText(facts) }
        : { graph, source, appleObservations: [
          { raw: 'observed-section: go' + facts.goVersion + '\n\tbuild\ttext="樹"' },
          { ...binding, raw: buildInfoText(facts, 'observed-section') },
        ] };
      edit?.(evidence);
      const bytes = Buffer.from(JSON.stringify(evidence));
      writeFileSync(report, bytes);
      const digest = createHash('sha256').update(bytes).digest('hex');
      tamper?.(bytes);
      return spawnSync(process.execPath, [script, '--native-buildinfo', report, bytes.length, digest], { encoding: 'utf8' });
    };
    for (const target of [
      ...['arm64', 'arm', '386', 'amd64'].map(arch => input('android', arch)),
      input('ios'), input('ios', 'arm64', true),
    ]) {
      const frozen = structuredClone(target);
      const result = verify(target);
      assert.equal(result.status, 0, result.stderr);
      assert.deepEqual(target, frozen);
      const android = target.target.osName === 'android';
      const expected = android ? frozen.facts : [
        { goVersion: frozen.facts.goVersion, modules: {}, settings: { text: '樹' }, path: null }, frozen.facts,
      ];
      assert.deepEqual(JSON.parse(result.stdout), expected);
      if (android) {
        const index = target.source.android.targets.indexOf('android/' + target.target.arch);
        const basename = 'jni_' + target.source.android.abis[index] + '_libbox.so';
        const relocated = verify(target, undefined, evidence => {
          evidence.raw = buildInfoText(frozen.facts, '/consumer/樹/' + basename) + '\n';
          evidence.originalAarGoBuildInfo = buildInfoText(frozen.facts, '/producer/' + basename + '/.') + '\n';
        });
        assert.equal(relocated.status, 0, relocated.stderr);
        assert.deepEqual(JSON.parse(relocated.stdout), expected);
      }
      if (target.target.arch === 'arm64') {
        const evidence = JSON.parse(readFileSync(report));
        let observed;
        if (evidence.raw) {
          observed = verifyNativeBuildInfo(evidence);
        } else {
          const batch = new AppleBuildInfoBatch(), infos = [];
          for (const row of evidence.appleObservations) {
            const info = { parserInput: row.raw };
            batch.observe(info);
            infos.push(info);
            if (row.target) batch.bind(info, { arch: row.target.arch, simulator: row.target.simulator,
              expectedId: row.expectedId, actualId: row.actualId });
          }
          await batch.verify({ source: evidence.source, graph: evidence.graph });
          assert.equal(infos[0].buildInfoFingerprint, appleTextFingerprint);
          observed = infos.map(info => info.parsedBuildInfo);
        }
        assert.deepEqual(observed, expected);
        assert.equal(readdirSync(folder).some(name => name.startsWith('native-buildinfo-')), false);
      }
      for (const name of vendors) {
        const changed = structuredClone(target);
        delete changed.facts.modules[name];
        if (requiredNative.includes(name)) assert.throws(() => verifyMobileBuildFixture(changed), /required local source module/);
        else verifyMobileBuildFixture(changed);
      }
      for (const name of vendors.filter(name => !requiredNative.includes(name))) delete target.facts.modules[name];
      verifyMobileBuildFixture(target);
    }
    const android = input();
    const basename = 'jni_arm64-v8a_libbox.so';
    const producerRaw = buildInfoText(android.facts, '/producer/' + basename);
    for (const [original, error] of [
      [null, /observation differs/],
      [producerRaw.replace('/producer/', 'relative/'), /filename differs/],
      [producerRaw.replace('/producer/', '/\0producer/'), /filename differs/],
      [producerRaw.replace(basename, 'other.so'), /filename differs/],
      [producerRaw.replace(android.facts.goVersion, '1.27.3'), /header\/body differs/],
      [producerRaw.replace('\n\t', '\r\n\t'), /header\/body differs/],
      [producerRaw + '\n', /body differs/],
      [producerRaw.replace('gobind', '樹'), /body differs/],
    ]) {
      const refusal = verify(android, undefined, evidence => {
        evidence.raw = buildInfoText(android.facts, '/consumer/' + basename);
        evidence.originalAarGoBuildInfo = original;
      });
      assert.equal(refusal.status, 1);
      assert.equal(refusal.stdout, '');
      assert.match(refusal.stderr, error);
    }
    const mixed = verify(input('ios'), undefined, evidence => {
      evidence.appleObservations[0].raw += '\n\tbuild\ttext=duplicate';
    });
    assert.equal(mixed.status, 1);
    assert.equal(mixed.stdout, '');
    assert.match(mixed.stderr, /Malformed\/duplicate build setting/);
    const misbound = verify(input('ios'), undefined, evidence => {
      evidence.appleObservations[1].actualId = 'other-carrier';
    });
    assert.equal(misbound.status, 1);
    assert.equal(misbound.stdout, '');
    assert.match(misbound.stderr, /BuildID input differs/);
    const mutated = verify(input(), bytes => writeFileSync(report, Buffer.from(bytes.toString().replace('gobind', 'gobinx'))));
    assert.equal(mutated.status, 1);
    assert.match(mutated.stderr, /native BuildInfo evidence pin differs/);
    const linked = verify(input(), () => {
      const original = join(folder, 'original.json');
      copyFileSync(report, original);
      rmSync(report);
      symlinkSync(original, report);
    });
    assert.equal(linked.status, 1);
    assert.match(linked.stderr, /bounded regular original/);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

test('mobile BuildInfo rejects wrong settings, platform tags, BuildID, and exact linker flags', { skip: process.platform === 'win32' }, () => {
  const folder = mkdtempSync(join(tmpdir(), 'mobile-buildinfo-settings-'));
  try {
    const { input } = mobileBuildFixture(folder);
    for (const [field, bad] of Object.entries({ GOOS: 'linux', GOARCH: 'amd64', CGO_ENABLED: '0',
      '-buildmode': 'exe', '-trimpath': 'false', '-tags': 'android' })) {
      const changed = input();
      changed.facts.settings[field] = bad;
      assert.throws(() => verifyMobileBuildFixture(changed), /setting differs|feature tags differ/);
    }
    const wrongVersion = input();
    wrongVersion.facts.goVersion = '1.27.5';
    assert.throws(() => verifyMobileBuildFixture(wrongVersion), /Go version differs/);
    for (const changed of [input(), input('ios'), input('ios', 'arm64', true)]) {
      changed.facts.settings['-tags'] = changed.target.simulator
        ? changed.facts.settings['-tags'].replace(',iossimulator', '')
        : changed.facts.settings['-tags'] + ',iossimulator';
      assert.throws(() => verifyMobileBuildFixture(changed), /feature tags differ/);
    }
    for (const actualId of ['', 'CLI-BuildID', 'polaris-mobile-' + 'b'.repeat(64)]) {
      assert.throws(() => verifyMobileBuildFixture({ ...input(), actualId }), /BuildID input differs/);
    }
    const observed = input();
    const retirementFlag = ' -X github.com/sagernet/sing-box/constant.DirectoryRetirementSourceIdentity=' + observed.source.sourceCommit;
    const flags = '-X github.com/sagernet/sing-box/constant.Version=' + observed.source.version + retirementFlag
      + ' -X runtime.godebugDefault=multipathtcp=0,tlssha1=1 -checklinkname=0 -s -w -buildid=' + nativeId;
    verifyMobileBuildFixture(observed);
    observed.facts.settings['-ldflags'] = flags;
    verifyMobileBuildFixture(observed);
    for (const bad of [flags.replace(retirementFlag, ''), flags.replace(observed.source.sourceCommit, '0'.repeat(40))]) {
      observed.facts.settings['-ldflags'] = bad;
      assert.throws(() => verifyMobileBuildFixture(observed), /ldflags differ/);
    }
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

test('native local modules and the complete pruned source graph retain exact ownership', { skip: process.platform === 'win32' }, () => {
  const folder = mkdtempSync(join(tmpdir(), 'mobile-buildinfo-graph-'));
  try {
    const { input, vendors } = mobileBuildFixture(folder);
    for (const name of vendors) {
      for (const [field, value] of Object.entries({ version: 'v9.9.9', replacement: './third_party/stock',
        replacementVersion: 'v1.0.0', replacementSum: 'h1:invented', sum: 'h1:invented', kind: 'mod' })) {
        const changed = input();
        changed.facts.modules[name][field] = value;
        assert.throws(() => verifyMobileBuildFixture(changed), undefined, name + ' ' + field);
      }
    }
    const local = input();
    const name = 'github.com/sagernet/sing-tun';
    const declared = local.graph.find(row => row.Path === name).Replace;
    for (const alias of [declared.Path, declared.Dir]) {
      for (const version of ['', '(devel)']) {
        Object.assign(local.facts.modules[name], { replacement: alias, replacementVersion: version });
        verifyMobileBuildFixture(local);
      }
    }
    for (const alias of ['third_party/sing-tun', '../third_party/sing-tun', './third_party/sing-tun/',
      './third_party/../third_party/sing-tun', join(folder, 'outside/sing-tun')]) {
      local.facts.modules[name].replacement = alias;
      assert.throws(() => verifyMobileBuildFixture(local), /observed=.*declaredPath=.*declaredDir=/);
    }
    local.facts.modules[name].replacement = declared.Path;
    local.facts.modules[name].replacementVersion = 'devel';
    assert.throws(() => verifyMobileBuildFixture(local), /replacement version differs/);

    const pruned = 'github.com/sagernet/fswatch';
    const graphMutations = [
      (rows, index) => rows.splice(index, 1), (rows, index) => rows.push(structuredClone(rows[index])),
      (rows, index) => { rows[index].Version = 'v9.9.9'; }, (rows, index) => { rows[index].Sum = 'h1:invented'; },
      ...['../outside', './../outside', './third_party/../fswatch', '/absolute', './third_party//fswatch']
        .map(path => (rows, index) => { rows[index].Replace.Path = path; }),
      (rows, index) => { rows[index].Replace.Dir = join(folder, 'third_party/sing'); },
      (rows, index) => { rows[index].Replace.Sum = 'h1:invented'; }, (rows, index) => { delete rows[index].Replace; },
      (rows, index) => { rows[index].Main = true; },
      rows => rows.push({ Path: 'example.invalid/extra', Replace: { Path: './extra', Dir: join(folder, 'extra') } }),
    ];
    for (const mutate of graphMutations) {
      const changed = input();
      delete changed.facts.modules[pruned];
      mutate(changed.graph, changed.graph.findIndex(row => row.Path === pruned));
      assert.throws(() => verifyMobileBuildFixture(changed));
    }
    for (const escaped of [name, pruned]) {
      const changed = input();
      delete changed.facts.modules[pruned];
      const directory = changed.graph.find(row => row.Path === escaped).Replace.Dir;
      rmSync(directory, { recursive: true });
      symlinkSync(dirname(folder), directory, 'dir');
      assert.throws(() => verifyMobileBuildFixture(changed), /local graph path differs/);
      rmSync(directory);
      mkdirSync(directory);
    }
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

test('native BuildInfo keeps ordinary and remote replacement identity and exact generated source alias', { skip: process.platform === 'win32' }, () => {
  const folder = mkdtempSync(join(tmpdir(), 'mobile-buildinfo-modules-'));
  try {
    const { input } = mobileBuildFixture(folder);
    const name = 'example.org/module';
    for (const [field, value] of Object.entries({ version: 'v9.9.9', sum: 'h1:other', replacement: '/unowned/source' })) {
      const changed = input();
      changed.facts.modules[name][field] = value;
      assert.throws(() => verifyMobileBuildFixture(changed));
    }
    const unreviewed = input();
    unreviewed.facts.modules['example.invalid/unreviewed'] = { kind: 'dep', version: 'v1.0.0' };
    assert.throws(() => verifyMobileBuildFixture(unreviewed), /not in actual source graph/);
    const wrongCore = input();
    wrongCore.facts.modules[wrongCore.source.goModule].replacement += '/elsewhere';
    assert.throws(() => verifyMobileBuildFixture(wrongCore), /exact verified source module/);
    const replacement = input('ios');
    replacement.graph[0].Replace = { Path: 'example.org/replaced', Version: 'v1.4.5', Sum: 'h1:replaced' };
    const original = { replacement: 'example.org/replaced', replacementVersion: 'v1.4.5', replacementSum: 'h1:replaced' };
    Object.assign(replacement.facts.modules[name], original);
    verifyMobileBuildFixture(replacement);
    for (const [field, value] of [['replacement', './example.org/replaced'], ['replacementVersion', 'v9.0.0'],
      ['replacementSum', 'h1:other'], ['replacementVersion', '(devel)'], ['version', 'v9.0.0']]) {
      const changed = structuredClone(replacement);
      changed.facts.modules[name][field] = value;
      assert.throws(() => verifyMobileBuildFixture(changed));
    }
    delete replacement.graph[0].Replace.Path;
    delete replacement.facts.modules[name].replacement;
    assert.throws(() => verifyMobileBuildFixture(replacement), /native replacement differs/);
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
});

test('Android textual Go BuildInfo preserves original rows including settings and rejects malformed records', () => {
  const header = 'lib path/libbox.so: go1.27.4';
  const rows = ['\tpath\tgobind', '\tmod\tgobind\t(devel)\t',
    '\tdep\tmodule\tv1.2.3\th1:original', '\t=>\t./third_party/module\t(devel)\t', '\t',
    '\tbuild\tGOOS=android', '\tbuild\t-ldflags="flag \\"value\\"=path"', '\tbuild\tkey=left=right'];
  assert.deepEqual(parseMobileBuildInfo([header, ...rows].join('\r\n') + '\u0085 '), {
    goVersion: '1.27.4', path: 'gobind',
    modules: { gobind: { kind: 'mod', version: '(devel)' },
      module: { kind: 'dep', version: 'v1.2.3', sum: 'h1:original', replacement: './third_party/module', replacementVersion: '(devel)' } },
    settings: { GOOS: 'android', '-ldflags': 'flag "value"=path', key: 'left=right' },
  });
  for (const wrong of ['', 'libbox.so: devel', header + '\ufeff',
    ...['\tunknown\tvalue', '\t=>\t./unbound', '\tdep\tmissing-version', '\tbuild\t-x',
      '\tbuild\t=x', '\tbuild\tkey="missing close', '\tbuild\tkey=duplicate', '\tpath\tsecond',
      '\tdep\tmodule\tv1.2.3', 'first\tdep\tmodule\tv1.2.3'].map(row => [header, ...rows, row].join('\n'))]) {
    assert.throws(() => parseMobileBuildInfo(wrong));
  }
});

test('same-run Apple aggregate preserves original receipt bytes for both declared scopes', { skip: process.platform !== 'linux' }, () => {
  const repo = fileURLToPath(new URL('../', import.meta.url));
  const handoff = 'scripts/mobile-core/apple-aggregate.mjs';
  const policy = JSON.parse(readFileSync(join(repo, 'scripts/mobile-core/receipt-policy.json')));
  const folder = mkdtempSync(join(tmpdir(), 'polaris-apple-aggregate-')), checkout = join(folder, 'checkout');
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('GIT_')));
  const options = { env, cwd: checkout, stdio: ['ignore', 'pipe', 'pipe'] };
  try {
    const imports = execFileSync('git', ['ls-files', '-z', '--', 'scripts/desktop-core', 'scripts/lib', 'scripts/mobile-core'],
      { ...options, cwd: repo, encoding: 'utf8' });
    for (const name of new Set([handoff, ...Object.values(policy.sourceFiles).flat(), ...imports.split('\0').filter(Boolean)])) {
      const path = join(checkout, name);
      mkdirSync(dirname(path), { recursive: true });
      copyFileSync(join(repo, name), path);
    }
    const git = (...args) => execFileSync('git', args, { ...options, encoding: 'utf8' }).trim();
    git('init', '-q'); git('add', '-A');
    git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false', 'commit', '-qm', 'same-run fixture');
    Object.assign(env, { GITHUB_ACTIONS: 'true', GITHUB_RUN_ID: '731', GITHUB_RUN_ATTEMPT: '2',
      GITHUB_REPOSITORY: 'fixture/Polaris', POLARIS_APP_CANDIDATE: git('rev-parse', 'HEAD') });
    for (const scope of Object.keys(policy.appleScopes)) {
      env.POLARIS_APPLE_SCOPE = scope;
      const summaries = join(folder, scope), expected = join(folder, scope + '.expected'), output = join(folder, scope + '.actual');
      execFileSync(process.execPath, ['--input-type=module', '-e', `
import { copyFileSync, mkdirSync, readFileSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { carrierSummary, context, scopeFields } from './scripts/mobile-core/apple-handoff.mjs';
import { filePin, receiptDigest } from './scripts/mobile-core/component-admission.mjs';
import { load } from './scripts/mobile-core/fork-input.mjs';
import { appIdentity } from './scripts/mobile-core/mobile-consumption.mjs';
import { createNativeRunner, producerCode, writeJson } from './scripts/mobile-core/producer.mjs';
import { ReceiptFloat } from './scripts/mobile-core/source-admission.mjs';

const [folder, output] = process.argv.slice(1), root = folder + '.original', runner = createNativeRunner();
function signed(path, facts) {
  const value = { ...facts, fingerprint: receiptDigest(facts) };
  writeJson(path, value);
  return value;
}
const scope = scopeFields(), run = await context(runner), app = await appIdentity({runner});
const producer = await producerCode(runner.run);
const flags = {devicePassed:false, signatureTrustValidated:false, publicationEligible:false};
const component = join(folder, 'component');
mkdirSync(component, {recursive:true});
mkdirSync(root);
const manifest = join(component, 'component-handoff.json');
signed(manifest, {schema:'polaris-apple-component-handoff-v2', ...scope, context:run, App:producer,
  sourceContract:load(), producerJob:'component', componentFingerprint:'component'});
const transportPath = join(component, 'component-transport.json');
const transport = signed(transportPath, {schema:'polaris-apple-handoff-transport-v1', context:run, manifest:filePin(manifest)});
copyFileSync(transportPath, join(root, 'component-transport.json'));
const carriers = {}, required = scope.requiredSlots;
for (const slot of required) {
  const sim = slot === 'sim-arm64', stage = join(root, slot);
  mkdirSync(stage);
  const rustPath = join(stage, 'original-rust.json'), receiptPath = join(stage, 'app-carrier.json');
  signed(rustPath, {schema:'polaris-formal-apple-rust-v1', App:app, target:'aarch64-apple-ios' + (sim ? '-sim' : ''),
    linkInputSha256:'link', devicePassed:false, tools:{pythonEqual:sim ? new ReceiptFloat(120) : 120}, rustc:'actual rustc'});
  const receipt = signed(receiptPath, {schema:'polaris-mobile-apple-carrier-v1', App:app, producerCandidate:run.candidate,
    componentFingerprint:'component', selectedTarget:'ios-arm64' + (sim ? '-simulator' : ''), AppCarrierValidated:true,
    AppAccepted:false, devicePassed:false, signatureTrustValidated:false,
    rustInput:{receipt:rustPath,...filePin(rustPath)}, linkInputSha256:'link',
    wire:{'𐀀':[2n**255n,-(2n**255n),new ReceiptFloat(1e-7),new ReceiptFloat(-0),new ReceiptFloat(5e-324)], '\\ue000':'许可证\\x7f\\u2028'}});
  const row = {schema:'polaris-apple-carrier-handoff-v2', ...scope, context:run, slot, componentTransport:transport,
    receiptPin:filePin(receiptPath), receipt, ...flags};
  carriers[slot] = {...row, fingerprint:receiptDigest(row)};
  await carrierSummary(root, slot, runner);
  renameSync(join(root, 'summaries', slot), join(folder, slot));
}
signed(output, {schema:'polaris-apple-unsigned-chain-v3', context:run, App:producer, componentTransport:transport, carriers,
  completeSlots:required, ...flags, ...scope, validatedSlots:required,
  notRequestedSlots:['device-arm64','sim-arm64'].filter(slot=>!required.includes(slot))});
if (required.length === 2) {
  const characters = [...readFileSync(transportPath, 'utf8')], raw = Buffer.alloc(4 * (characters.length + 1));
  raw.writeUInt32LE(0xfeff, 0);
  for (let i = 0; i < characters.length; i++) raw.writeUInt32LE(characters[i].codePointAt(0), (i + 1) * 4);
  writeFileSync(transportPath, raw);
}
`, summaries, expected], options);
      const args = [handoff, '--scope', scope, '--summaries', summaries, '--output', output];
      execFileSync(process.execPath, args, options);
      assert.deepEqual(readFileSync(output), readFileSync(expected), scope);
      appendFileSync(join(summaries, 'device-arm64', 'summary-rust-receipt.json'), ' ');
      rmSync(output);
      const damaged = spawnSync(process.execPath, args, { ...options, encoding: 'utf8' });
      assert.equal(damaged.status, 1);
      assert.match(damaged.stderr, /aggregate original Rust receipt bytes differ/);
      assert.equal(existsSync(output), false);
      assert.equal(existsSync(output + '.tmp'), false);
    }
  } finally { rmSync(folder, { recursive: true, force: true }); }
});

test('D01 authentic bytes required; login HTML and same-size mutation rejected', () => {
  const bytes = Buffer.from('pinned bytes');
  const pin = {bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex')};
  verifyDashboardArchive(bytes, pin);
  assert.throws(() => verifyDashboardArchive(Buffer.from('<html>login</html>'), pin));
  const wrong = Buffer.from(bytes); wrong[0] ^= 1;
  assert.throws(() => verifyDashboardArchive(wrong, pin));
});
test('D01 cache checks nested bytes, additions, removals and links, not index existence', () => {
  const root = mkdtempSync(join(tmpdir(), 'dashboard-regression-'));
  try {
    writeFileSync(join(root, 'index.html'), 'html'); mkdirSync(join(root, 'assets'));
    writeFileSync(join(root, 'assets/app.js'), 'original');
    const before = dashboardInventory(root); assert.equal(dashboardFresh(root), false);
    writeFileSync(join(root, 'assets/app.js'), 'changed'); assert.notEqual(dashboardInventory(root), before);
    writeFileSync(join(root, 'assets/app.js'), 'original'); assert.equal(dashboardInventory(root), before);
    writeFileSync(join(root, 'extra'), 'x'); assert.notEqual(dashboardInventory(root), before);
    rmSync(join(root, 'extra')); rmSync(join(root, 'assets/app.js')); assert.notEqual(dashboardInventory(root), before);
    if (process.platform !== 'win32') {
      symlinkSync('missing', join(root, 'assets/app.js')); assert.throws(() => dashboardInventory(root));
    }
  } finally { rmSync(root, {recursive:true, force:true}); }
});
test('D02 bounded attempts, retry window and child; caller cannot expand hard timeout', () => {
  boundedDownload('https://example.invalid', {timeout:999999}, (cmd, args, options) => {
    assert.equal(cmd,'curl'); assert.equal(args[0],'--disable');
    for (const flag of ['--connect-timeout','--max-time','--speed-limit','--speed-time','--retry-max-time']) assert.ok(Number(args[args.indexOf(flag)+1])>0);
    assert.equal(options.timeout, DOWNLOAD_TIMEOUT_MS); assert.equal(options.killSignal,'SIGKILL');
  });
  assert.throws(() => boundedDownload('http://example.invalid'));
  assert.throws(() => boundedDownload('https://example.invalid',{},()=>{throw Error('timeout');}), /timeout/);
});

test('formal mobile declaration admits the fixed source and rejects platform, policy and acceptance drift', () => {
  const module = new URL('./mobile-core/', import.meta.url);
  const raw = readFileSync(new URL('source-contract.json', module), 'utf8');
  const value = JSON.parse(raw);
  assert.equal(validateMobileSource(value), value);
  const meta = 'github.com/metacubex/utls';
  for (const [version, replacementFileCount] of [['v1.8.8', 355], ['v1.9.0-alpha.1', 374]]) {
    const candidate = structuredClone(value);
    const pin = { version, replacementFileCount };
    Object.assign(candidate.sourcePolicy.metacubex, pin);
    Object.assign(candidate.sourcePolicy.vendors[meta], pin);
    assert.equal(validateMobileSource(candidate), candidate);
  }
  for (const channel of ['alpha', 'beta', 'rc']) {
    const candidate = structuredClone(value), version = `1.15.0-polaris-${channel}.1.1`;
    for (const platform of [candidate.android, candidate.apple]) {
      platform.outputName = platform.outputName.replace(value.version, version);
    }
    Object.assign(candidate, { version, sourceTag: `v${version}` });
    assert.equal(validateMobileSource(candidate), candidate);
  }
  const mutations = [
    [(row) => { row.sourceTag += '.1'; }, /source tag\/version differs/],
    [(row) => { row.android.abis.pop(); }, /four-ABI/],
    [(row) => { row.apple.tags = [...row.android.tags]; }, /Apple target-only tags/],
    [(row) => { row.android.outputName += '/escaped.aar'; }, /basename cannot escape/],
    [(row) => { row.android.outputName += '\\escaped.aar'; }, /basename cannot escape/],
    [(row) => { row.sourceOverlay = false; }, /zero-overlay/],
    [(row) => { row.AppAccepted = true; }, /cannot issue artifact acceptance/],
    [(row) => { row.sourcePolicy.sourceTree = '0'.repeat(40); }, /reviewed source policy: sourceTree differs/],
    [(row) => { delete row.sourcePolicy.vendors[meta]; }, /exact reviewed vendor names/],
    [(row) => {
      row.sourcePolicy.metacubex.version = row.sourcePolicy.vendors[meta].version = 'v9.9.9';
    }, /exact Meta source declaration/],
    [(row) => { row.sourcePolicy.vendors[meta].replacementFileCount++; }, /Meta and reviewed-vendor declarations disagree/],
  ];
  for (const [mutate, expected] of mutations) {
    const changed = structuredClone(value);
    mutate(changed);
    assert.throws(() => validateMobileSource(changed), expected);
  }

  const root = mkdtempSync(join(tmpdir(), 'polaris-mobile-source-'));
  try {
    const directory = join(root, 'mobile-core');
    mkdirSync(directory);
    mkdirSync(join(root, 'lib'));
    for (const name of ['source-admission.mjs', 'receipt-policy.json']) {
      copyFileSync(new URL(name, module), join(directory, name));
    }
    copyFileSync(new URL('./lib/polaris-version.json', import.meta.url), join(root, 'lib', 'polaris-version.json'));
    const contract = join(directory, 'source-contract.json');
    const versions = (contents) => {
      writeFileSync(contract, contents);
      return spawnSync(process.execPath, [join(directory, 'source-admission.mjs'), '--versions'], { cwd: root, encoding: 'utf8' });
    };
    const limit = raw + ' '.repeat(65536 - Buffer.byteLength(raw));
    const valid = versions(limit);
    assert.equal(valid.status, 0, valid.stderr);
    assert.equal(valid.stdout, `${value.goVersion} ${value.version}\n`);
    const metaCount = `"replacementFileCount": ${value.sourcePolicy.metacubex.replacementFileCount}`;
    const invalid = [
      [raw.replace('{', String.raw`{"\u0067oVersion":"overridden",`), /duplicate mobile contract key/],
      [raw.replace('"sourcePolicy": {', '"sourcePolicy": {"goDirective":"overridden",'), /duplicate mobile contract key/],
      [limit + ' ', /bounded regular original/],
      [raw.replace('{', '{"extra":1e309,'), /nonfinite/],
      [raw.replace('{', String.raw`{"extra":"\ud800",`), /invalid Unicode/],
      [raw.replace('"sourceOverlay": 0', '"sourceOverlay": 0.0'), /zero-overlay/],
      [raw.replace(metaCount, metaCount + '.0'), /Meta and reviewed-vendor declarations disagree/],
      [raw.replace(`"goVersion": "${value.goVersion}"`, '"goVersion": "1.0.0"'), /formal generator/],
      [raw.replace('"sourceTag": "v', '"sourceTag": "unmatched-v'), /source tag\/version differs/],
    ];
    for (const [contents, reason] of invalid) {
      const result = versions(contents);
      assert.equal(result.status, 1, result.stderr);
      assert.equal(result.stdout, '');
      assert.match(result.stderr, reason);
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test('the normal mobile declaration worker supplies exact Android and Apple bind plans', () => {
  const module = new URL('./mobile-core/', import.meta.url);
  const raw = readFileSync(new URL('source-contract.json', module));
  const source = JSON.parse(raw);
  const admitted = input => spawnSync(process.execPath, [fileURLToPath(new URL('source-admission.mjs', module))],
    { input, encoding: 'utf8' });
  const run = admitted(raw);
  assert.equal(run.status, 0, run.stderr);
  const { linkerFlagsPrefix, platforms } = JSON.parse(run.stdout);
  const contract = raw.toString('utf8');
  const fractional = contract.replace(/("minimumAPI"\s*:\s*)24\b/, (_, prefix) => prefix + '24.0');
  assert.notEqual(fractional, contract);
  const fractionalAPI = admitted(fractional);
  assert.equal(fractionalAPI.status, 0, fractionalAPI.stderr);
  assert.deepEqual(JSON.parse(fractionalAPI.stdout), { linkerFlagsPrefix, platforms });
  const ldflags = linkerFlagsPrefix + '4'.repeat(64);
  assert.equal(ldflags, '-X github.com/sagernet/sing-box/constant.Version=' + source.version +
    ' -X github.com/sagernet/sing-box/constant.DirectoryRetirementSourceIdentity=' + source.sourceCommit +
    ' -X runtime.godebugDefault=multipathtcp=0,tlssha1=1 -checklinkname=0 -s -w -buildid=polaris-mobile-' + '4'.repeat(64));
  assert.deepEqual(Object.keys(platforms), ['android', 'apple']);
  const paths = { gomobile: '/fixture/工具 bin/gomobile', output: '/fixture/output name',
    minimumAPI: '24', bootclasspath: '/fixture/android sdk/android.jar', ldflags };
  for (const [platform, { argv, facts, summary }] of Object.entries(platforms)) {
    const profile = source[platform];
    assert.deepEqual(argv.map(part => typeof part === 'string' ? part : paths[part.input]), [
      paths.gomobile, 'bind', '-o', paths.output, '-target', profile.targets.join(','), '-libname=box',
      '-trimpath', '-buildvcs=false', '-work', '-x', '-ldflags', ldflags, '-tags', profile.tags.join(','),
      ...(platform === 'android' ? ['-androidapi', '24', '-bootclasspath', paths.bootclasspath, '-javapkg=io.nekohasekai'] :
        ['-iosversion', '17.0']), './experimental/libbox',
    ]);
    assert.deepEqual(facts, { schema: 'polaris-mobile-bind-input-v1', platform, targets: profile.targets, tags: profile.tags,
      gomobileVersion: source.gomobileVersion, gobindVersion: source.gobindVersion, artifactAcceptance: false });
    assert.equal(summary.producerReceipt, null);
    assert.equal(summary.AppAccepted, false);
    assert.equal(summary.devicePassed, false);
    assert.equal(summary.publicationEligible, false);
  }
});

test('Apple architecture admission rechecks the explicit extension and retains sanitized observations', () => {
  const app = 'polaris_iOS';
  const extension = 'polaris_PacketTunnel';
  const minimum = '17.0';
  for (const [slot, sdk] of [['device-arm64', 'iphoneos'], ['sim-arm64', 'iphonesimulator']]) {
    const row = (target, settings = {}) => ({ target, buildSettings: {
      ARCHS: 'arm64', VALID_ARCHS: 'arm64', EXCLUDED_ARCHS: target === app && sdk === 'iphoneos' ? 'x86_64' : '',
      PLATFORM_NAME: sdk, SDKROOT: sdk, CONFIGURATION: 'release', IPHONEOS_DEPLOYMENT_TARGET: minimum, ...settings,
    } });
    const inspect = (rows, query, scheme) =>
      inspectAppleArchitecture(Buffer.from(JSON.stringify(rows)), { slot, query, minimum, scheme });
    const appRow = row(app);
    const extensionRow = row(extension);
    delete extensionRow.buildSettings.EXCLUDED_ARCHS;
    const scheme = inspect([appRow], 'scheme');
    const result = inspect([extensionRow], 'extension', scheme.admission);
    assert.deepEqual(Object.keys(result.admission), [app, extension]);
    assert.deepEqual(result.admission[extension].effectiveArchitectures, ['arm64']);
    assert.deepEqual(result.observation.rows[0].architectureSettings.EXCLUDED_ARCHS,
      { present: false, type: 'NoneType' });
    const combined = inspect([extensionRow, appRow], 'scheme').admission;
    assert.deepEqual(inspect([extensionRow], 'extension', combined).admission, result.admission);
    assert.equal(inspect([row(extension, { EXCLUDED_ARCHS: 'arm64e' })], 'extension', combined).error,
      'scheme and explicit extension settings differ');
    const raw = Buffer.from(JSON.stringify([row(app, { ARCHS: '/withheld', SECRET: 'redacted' })]));
    const rejected = inspectAppleArchitecture(raw, { slot, query: 'scheme', minimum });
    assert.deepEqual(rejected.observation.normalizedResponseText,
      { bytes: raw.length, sha256: createHash('sha256').update(raw).digest('hex') });
    assert.equal(rejected.observation.rows[0].architectureSettings.ARCHS.valueWithheld, true);
    assert.doesNotMatch(JSON.stringify(rejected), /\/withheld|redacted/);
    assert.match(inspect([row(extension, { ARCHS: 'arm64 arm64' })], 'extension', rejected.admission).error,
      /duplicate-token/);
    assert.match(inspect([extensionRow], 'extension', rejected.admission).error, /unknown-token/);
  }
});


test('Apple settings entry pins inputs, probes both targets and preserves bounded observation receipts', {
  skip: process.platform === 'win32',
}, async t => {
  const directory = realpathSync(mkdtempSync(join(tmpdir(), 'polaris-apple-settings-')));
  try {
    const repo = join(directory, 'checkout'), output = join(directory, 'output'), bin = join(directory, 'bin');
    const project = join(repo, 'src-tauri/gen/apple/polaris.xcodeproj');
    const projectFile = join(project, 'project.pbxproj');
    const schemeFile = join(project, 'xcshareddata/xcschemes/polaris_iOS.xcscheme');
    const config = join(repo, 'src-tauri/tauri.ios.conf.json');
    const trace = join(directory, 'xcode-calls.jsonl');
    const script = join(repo, 'scripts/mobile-core/apple-admission.mjs');
    const developer = '/fixture/selected Xcode/Contents/Developer';
    for (const name of [bin, output, dirname(schemeFile), dirname(script), join(repo, 'scripts/lib')]) {
      mkdirSync(name, { recursive: true });
    }
    for (const name of ['apple-admission.mjs', 'source-admission.mjs', 'receipt-policy.json', '../lib/polaris-version.json']) {
      copyFileSync(new URL('./mobile-core/' + name, import.meta.url), join(dirname(script), name));
    }
    writeFileSync(projectFile, 'fixed project bytes\n');
    writeFileSync(schemeFile, 'fixed scheme bytes\n');
    writeFileSync(config, JSON.stringify({ bundle: { iOS: { minimumSystemVersion: '17.0' } } }));
    const inputs = [projectFile, schemeFile, config];
    const pin = bytes => ({ bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') });
    const expectedPins = inputs.map(path => pin(readFileSync(path)));

    writeFileSync(join(bin, 'xcodebuild'), '#!' + process.execPath + '\n' + String.raw`
const fs = require('node:fs');
const args = process.argv.slice(2), sdk = args[args.indexOf('-sdk') + 1];
const extension = args[0] === '-target';
const { FIXTURE_MODE, FIXTURE_TRACE, DEVELOPER_DIR } = process.env;
const settings = {
  ARCHS: FIXTURE_MODE === 'wrong-arch' && !extension ? 'withheld/path' : 'arm64',
  VALID_ARCHS: 'arm64', EXCLUDED_ARCHS: !extension && sdk === 'iphoneos' ? 'x86_64' : '',
  PLATFORM_NAME: sdk, SDKROOT: sdk, CONFIGURATION: 'release', IPHONEOS_DEPLOYMENT_TARGET: '17.0',
  PRIVATE_VALUE: '/never/retain/full/settings',
};
const normalized = JSON.stringify([{ target: args[1], buildSettings: settings }], null, 2) + '\n';
fs.appendFileSync(FIXTURE_TRACE, JSON.stringify({ args, cwd: process.cwd(), DEVELOPER_DIR, normalized }) + '\n');
if (FIXTURE_MODE === 'interrupt') {
  process.on('SIGTERM', () => {});
  const child = require('node:child_process').spawn(process.execPath, ['-e', [
    "const fs = require('node:fs')",
    "process.on('SIGTERM', () => setTimeout(() => { fs.writeFileSync(process.env.FIXTURE_SIGNAL_DONE, 'terminated'); process.exit(0); }, 200))",
    "fs.writeFileSync(process.env.FIXTURE_SIGNAL_READY, String(process.env.FIXTURE_XCODE_PID))",
    "setInterval(() => {}, 1000)",
  ].join(';')], { stdio: 'ignore', env: { ...process.env, FIXTURE_XCODE_PID: String(process.pid) } });
  child.once('exit', () => process.exit(0));
  setInterval(() => {}, 1000);
  return;
}
if (FIXTURE_MODE === 'drift' && extension) fs.appendFileSync(args[args.indexOf('-project') + 1] + '/project.pbxproj', 'drift');
if (FIXTURE_MODE === 'oversize') process.stdout.write('x'.repeat(2 * 1024 ** 2 + 1));
else process.stdout.write(normalized.replace(/\n/g, '\r\n'));
`, { mode: 0o700 });
    const invokeEnv = (scope, mode) => ({
      ...process.env, POLARIS_APPLE_SCOPE: scope, DEVELOPER_DIR: developer, FIXTURE_MODE: mode, FIXTURE_TRACE: trace,
      PATH: bin + delimiter + process.env.PATH,
    });
    const invoke = (scope, mode, location) => spawnSync(process.execPath, [script, '--build-settings', location], {
      cwd: directory, encoding: 'utf8', env: invokeEnv(scope, mode),
    });
    const recorded = () => readFileSync(trace, 'utf8').trim().split('\n').map(line => JSON.parse(line));
    const receipt = (location, name) => JSON.parse(readFileSync(join(location, name), 'utf8'));
    const runs = [
      ['device-and-simulator', [['device-arm64', 'iphoneos', 'iOS'], ['sim-arm64', 'iphonesimulator', 'iOS Simulator']]],
      ['device-only', [['device-arm64', 'iphoneos', 'iOS']]],
    ];
    for (const [scope, targets] of runs) {
      const location = join(output, scope);
      mkdirSync(location);
      const previousCalls = existsSync(trace) ? recorded().length : 0;
      const result = invoke(scope, 'valid', location);
      assert.equal(result.status, 0, result.stderr);
      const calls = recorded().slice(previousCalls);
      assert.equal(calls.length, 2 * targets.length);
      const progress = result.stdout.trim().split('\n').map(line => {
        assert.match(line, /^APPLE_TOOL_PROGRESS=/);
        return JSON.parse(line.slice('APPLE_TOOL_PROGRESS='.length));
      });
      assert.equal(progress.filter(row => row.event === 'end').length, calls.length);
      assert.ok(progress.every(row => row.phase === 'build-settings-admission' && row.peakRSSBytes === null));
      assert.match(result.stderr, /"phase":"serialize-before-install"/);

      const checked = receipt(location, 'build-settings-admission.json');
      const slots = targets.map(([slot]) => slot);
      assert.equal(checked.schema, 'polaris-apple-build-settings-admission-v2');
      assert.deepEqual(checked.requiredSlots, slots);
      assert.deepEqual(checked.observedSlots, slots);
      assert.deepEqual(checked.inputPins, expectedPins);
      for (const [index, [slot, sdk, destination]] of targets.entries()) {
        const common = ['-project', project, '-configuration', 'release', '-sdk', sdk, '-showBuildSettings', '-json',
          'ARCHS=arm64', 'ONLY_ACTIVE_ARCH=YES', 'CODE_SIGNING_ALLOWED=NO', 'CODE_SIGNING_REQUIRED=NO'];
        const [scheme, extension] = calls.slice(2 * index, 2 * index + 2);
        assert.deepEqual(scheme.args, ['-scheme', 'polaris_iOS', '-destination', 'generic/platform=' + destination, ...common]);
        assert.deepEqual(extension.args, ['-target', 'polaris_PacketTunnel', ...common]);
        assert.deepEqual(Object.keys(checked.slots[slot]), ['polaris_PacketTunnel', 'polaris_iOS']);
        for (const [query, call] of [['scheme', scheme], ['extension', extension]]) {
          assert.equal(call.cwd, repo);
          assert.equal(call.DEVELOPER_DIR, developer);
          const observed = receipt(location, 'build-settings-' + slot + '-' + query + '.json');
          assert.deepEqual(observed.normalizedResponseText, pin(Buffer.from(call.normalized)));
          assert.equal(observed.componentAccepted, false);
          assert.equal(observed.devicePassed, false);
          assert.doesNotMatch(JSON.stringify(observed), /never\/retain/);
        }
      }
    }

    for (const [mode, error, queryCount] of [
      ['wrong-arch', /unresolved Apple architecture setting/, 2],
      ['oversize', /response exceeds observation bound/, 1],
      ['drift', /inputs changed during inspection/, 2],
    ]) {
      const location = join(output, mode);
      mkdirSync(location);
      const previousCalls = recorded().length;
      const result = invoke('device-only', mode, location);
      assert.equal(result.status, 1, result.stderr);
      assert.match(result.stderr, error);
      assert.equal(recorded().length - previousCalls, queryCount);
      assert.equal(existsSync(join(location, 'build-settings-admission.json')), false);
      if (mode !== 'oversize') {
        assert.equal(receipt(location, 'build-settings-device-arm64-extension.json').devicePassed, false);
      }
      if (mode === 'wrong-arch') assert.doesNotMatch(result.stderr, /withheld\/path/);
    }

    await t.test('caller-only SIGTERM waits for the detached Xcode group', async () => {
      const location = join(output, 'interrupt');
      const signalReady = join(directory, 'xcode-child-ready'), signalDone = join(directory, 'xcode-child-done');
      mkdirSync(location);
      const caller = spawn(process.execPath, [script, '--build-settings', location], {
        cwd: directory, stdio: ['ignore', 'pipe', 'pipe'], env: {
          ...invokeEnv('device-only', 'interrupt'), FIXTURE_SIGNAL_READY: signalReady, FIXTURE_SIGNAL_DONE: signalDone,
        },
      });
      caller.stdout.resume();
      const diagnostics = [];
      caller.stderr.on('data', bytes => diagnostics.push(bytes));
      const deadline = AbortSignal.timeout(15000);
      const terminal = once(caller, 'close', { signal: deadline });
      terminal.catch(() => {});
      let group;
      try {
        while (!existsSync(signalReady) || !readFileSync(signalReady).length) await delay(10, undefined, { signal: deadline });
        group = Number(readFileSync(signalReady, 'utf8'));
        process.kill(caller.pid, 'SIGTERM');
        assert.deepEqual(await terminal, [1, null], Buffer.concat(diagnostics).toString('utf8'));
        assert.match(Buffer.concat(diagnostics).toString('utf8'), /Apple build-settings observation interrupted/);
        assert.equal(readFileSync(signalDone, 'utf8'), 'terminated');
        assert.equal(groupAlive(group), false);
        assert.equal(existsSync(join(location, 'build-settings-admission.json')), false);
      } finally {
        if (caller.exitCode === null && caller.signalCode === null) caller.kill('SIGKILL');
        if (group && groupAlive(group)) process.kill(-group, 'SIGKILL');
      }
    });
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
