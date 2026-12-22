import assert from 'node:assert/strict';
import { test } from 'vitest';
import { subscribeThenDrainTrayScreen } from './tray-screen-delivery';

function barrier() {
  let open!: () => void;
  const ready = new Promise<void>((resolve) => { open = resolve; });
  return { ready, open };
}

test('a settings click before listener readiness survives the boot pending read', async () => {
  const listener = barrier();
  const applied: unknown[] = [];
  const reads: boolean[] = [];
  let pending: string | null = null;
  const boot = subscribeThenDrainTrayScreen(
    () => listener.ready,
    (screen) => { applied.push(screen); return true; },
    async (apply) => {
      reads.push(apply);
      if (apply && pending !== null) applied.push(pending);
      pending = null;
    },
    () => true,
  );
  assert.deepEqual(reads, []);
  pending = 'settings'; // no listener yet, but the same Rust slot has it
  listener.open();
  await boot;
  assert.deepEqual(reads, [true]);
  assert.deepEqual(applied, ['settings']);
});

test('a live event before the listen acknowledgment owns its clear-only read', async () => {
  const listener = barrier();
  const applied: string[] = [];
  const reads: boolean[] = [];
  let deliver!: (screen: unknown) => void;
  const boot = subscribeThenDrainTrayScreen(
    (onScreen) => { deliver = onScreen; return listener.ready; },
    (screen) => {
      if (screen !== 'nodes') return false;
      applied.push(screen);
      return true;
    },
    async (apply) => { reads.push(apply); },
    () => true,
  );
  deliver('invalid');
  assert.deepEqual(reads, []);
  deliver('nodes');
  listener.open();
  await boot;
  assert.deepEqual(reads, [false]);
  assert.deepEqual(applied, ['nodes']);
  // Equal screen names cannot be assumed to mean the same user action.
  deliver('nodes');
  assert.deepEqual(applied, ['nodes', 'nodes']);
});

test('registration failure still uses the existing pending getter once', async () => {
  const reads: boolean[] = [];
  await subscribeThenDrainTrayScreen(
    async () => { throw new Error('listener unavailable'); },
    () => false,
    async (apply) => { reads.push(apply); },
    () => true,
  );
  assert.deepEqual(reads, [true]);
});

test('a seed or newer local navigation keeps the boot read clear-only', async () => {
  for (const seeded of [true, false]) {
    const listener = barrier();
    let visit = 1;
    const bootVisit = visit;
    const reads: boolean[] = [];
    const boot = subscribeThenDrainTrayScreen(
      () => listener.ready,
      () => false,
      async (apply) => { reads.push(apply); },
      () => !seeded && visit === bootVisit,
    );
    if (!seeded) visit += 1;
    listener.open();
    await boot;
    assert.deepEqual(reads, [false]);
  }
});
