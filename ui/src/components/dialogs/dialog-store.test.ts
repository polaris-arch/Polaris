import { beforeEach, describe, expect, it } from 'vitest';
import { requestDiscard, useDialogStore } from './dialog-store';

describe('dialog instance identity', () => {
  beforeEach(() => useDialogStore.getState().closeAll());

  it('closing an old async owner never pops a newer dialog', () => {
    const store = useDialogStore.getState();
    const oldId = store.open({ kind: 'node' });
    store.closeInstance(oldId);
    const newerId = store.open({ kind: 'import' });

    store.closeInstance(oldId);

    expect(useDialogStore.getState().stack).toHaveLength(1);
    expect(useDialogStore.getState().stack[0]?.instanceId).toBe(newerId);
  });

  it('discard closes its own confirmation and form, even under a newer dialog', async () => {
    const store = useDialogStore.getState();
    const form = store.open({ kind: 'node' });
    const text = { title: 'Discard?', message: 'Unsaved changes' };
    requestDiscard(true, () => store.closeInstance(form), text);
    const confirm = useDialogStore.getState().stack[1];
    if (confirm?.kind !== 'confirm') throw new Error('expected confirmation');
    expect(confirm.payload.danger).toBe(true);
    const newer = store.open({ kind: 'import' });
    await confirm.payload.onConfirm();
    expect(useDialogStore.getState().stack.map(d => d.instanceId)).toEqual([newer]);
    requestDiscard(false, () => store.closeInstance(newer), text);
    expect(useDialogStore.getState().stack).toEqual([]);
  });

  it('open returns unique stable identities for otherwise identical dialogs', () => {
    const store = useDialogStore.getState();
    const first = store.open({ kind: 'node' });
    const second = store.open({ kind: 'node' });

    expect(first).not.toBe(second);
    expect(store.hasInstance(first)).toBe(true);
    expect(store.hasInstance(second)).toBe(true);
  });
});
