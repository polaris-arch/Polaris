import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const source = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');

describe('unlock IPC consumers retain event/disposal admission', () => {
  it('desktop hydration guards both get and nested run, including rejection cleanup', () => {
    const app = source('App.tsx');
    expect(app).toContain('!cancelled && useAppStore.getState().unlock === requestedState');
    expect(app).toContain('if (!isCurrent()) return; // A reset to empty is also a newer state.');
    expect(app).toContain('if (isCurrent()) useAppStore.getState().applyUnlockSnapshot(s)');
    expect(app).toContain('if (isCurrent()) useAppStore.getState().resetUnlock()');
    expect(app).toMatch(/onStopped\(\(\) => \{\s*useAppStore.getState\(\).resetUnlock\(\)/);
  });

  it('desktop manual return and errors retain the display and mount identity', () => {
    const home = source('components/screens/home/HomeScreen.tsx');
    expect(home).toContain('unlockRequestLifetime.current === lifetime');
    expect(home).toContain('useAppStore.getState().unlock === requestedState');
    expect(home).toContain('if (isCurrent()) applyUnlockSnapshot(snapshot)');
    expect(home).toMatch(/catch \(err\) \{\s*if \(!isCurrent\(\)\) return;/);
  });
});
