import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { clearHelperInstallFeedback } from './helper-install-session';
import { isValidElement, type ReactElement } from 'react';

// Exercise JSX handlers with controlled hooks and already-unwrapped API payloads.
// Real SettingsPage + raw transport envelopes are covered by the browser fixture.
// This is the existing node harness pattern; it does not emulate a real UAC window.
const h = vi.hoisted(() => ({
  state: [] as unknown[], refs: [] as Array<{ current: unknown }>,
  stateIndex: 0, refIndex: 0, effect: null as null | (() => (() => void)),
  refresh: null as null | (() => void), coreRegistered: null as null | (() => void), cleanup: null as null | (() => void),
}));
vi.mock('react', async (original) => ({
  ...await original<typeof import('react')>(),
  useState: (initial: unknown) => {
    const i = h.stateIndex++;
    if (!(i in h.state)) h.state[i] = initial;
    return [h.state[i], (value: unknown) => { h.state[i] = typeof value === 'function' ? value(h.state[i]) : value; }];
  },
  useRef: (initial: unknown) => {
    const i = h.refIndex++;
    return h.refs[i] ?? (h.refs[i] = { current: initial });
  },
  useEffect: (effect: () => (() => void)) => { h.effect ??= effect; },
}));
vi.mock('react-i18next', async (importOriginal) => ({
  ...await importOriginal<typeof import('react-i18next')>(), useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock('@/ipc/api-client', () => ({ helperApi: {
  getStatus: vi.fn(), install: vi.fn(), uninstall: vi.fn(),
  onUpgradeable: (f: () => void) => { h.refresh = f; return () => {}; },
  onCoreRegistered: (f: () => void) => { h.coreRegistered = f; return () => {}; },
} }));
vi.mock('@/lib/error-handler', () => ({ toast: { error: vi.fn(), success: vi.fn() } }));
vi.mock('@/lib/confirm-twice', () => ({ useConfirmTwice: () => ({
  armed: null, confirmTwice: (_key: string, action: () => void) => action(),
}) }));
// Initialization must settle (or fail this suite), never leak an unhandled rejection.
await (await import('@/i18n')).i18nReady;

const { helperApi } = await import('@/ipc/api-client');
const { toast } = await import('@/lib/error-handler');
const { default: Screen } = await import('./SettingsHelper');
const absent = { supported: true, installed: false, ready: false, upgradeable: false, needsRepair: false };
const installed = { ...absent, installed: true, ready: true };
function render() { h.stateIndex = h.refIndex = 0; return Screen(); }
function nodes(node: unknown): ReactElement<Record<string, unknown>>[] {
  if (Array.isArray(node)) return node.flatMap(nodes);
  if (!isValidElement<Record<string, unknown>>(node)) return [];
  return [node, ...nodes(node.props.children), ...nodes(node.props.actions)];
}
function text(node: unknown): string {
  if (Array.isArray(node)) return node.map(text).join('');
  if (isValidElement<Record<string, unknown>>(node)) return text(node.props.children);
  return typeof node === 'string' ? node : '';
}
function checkValue(checks: ReactElement<Record<string, unknown>>, key: string) {
  return nodes(checks).find(n => n.props.label === key)?.props.children;
}
function click(label: string) {
  const button = nodes(render()).find((n) => typeof n.props.onClick === 'function' && text(n.props.children) === label);
  expect(button, label).toBeDefined();
  expect(button!.props.disabled ?? false).toBe(false);
  (button!.props.onClick as () => void)();
}
async function mounted(status = installed) {
  vi.mocked(helperApi.getStatus).mockResolvedValue(status as never);
  render(); h.cleanup = h.effect!();
  await vi.waitFor(() => expect(h.state[1]).toBe(status.installed ? 'installed' : 'none'));
}
beforeEach(() => { h.state = []; h.refs = []; h.effect = h.refresh = h.coreRegistered = null; clearHelperInstallFeedback(); vi.clearAllMocks(); });
it('partial plus installed:false preserves helper-only cleanup retry through status refresh and success', async () => {
  await mounted();
  vi.mocked(helperApi.uninstall).mockResolvedValueOnce({ success: false, errorCode: 'partialCleanup', status: absent } as never);
  click('helper.uninstall');
  await vi.waitFor(() => expect(h.state[1]).toBe('cleanup-pending'));
  expect(toast.error).toHaveBeenCalledWith('helper.uninstallFail', 'helper.actionError.partialCleanup');
  vi.mocked(helperApi.getStatus).mockResolvedValue(absent as never);
  click('helper.recheck');
  await vi.waitFor(() => expect(h.state[2]).toBe(false));
  expect(h.state[1]).toBe('cleanup-pending');
  h.refresh!(); await Promise.resolve();
  expect(h.state[1]).toBe('cleanup-pending');
  vi.mocked(helperApi.uninstall).mockResolvedValueOnce({ success: true, status: absent } as never);
  click('helper.uninstall');
  await vi.waitFor(() => expect(h.state[1]).toBe('none'));
  expect(helperApi.uninstall).toHaveBeenCalledTimes(2);
  expect(helperApi.install).not.toHaveBeenCalled();
});
it('cancelled cleanup retry does not erase the pending recovery action', async () => {
  await mounted();
  vi.mocked(helperApi.uninstall).mockResolvedValueOnce({ success: false, errorCode: 'partialCleanup', status: absent } as never);
  click('helper.uninstall'); await vi.waitFor(() => expect(h.state[1]).toBe('cleanup-pending'));
  vi.mocked(helperApi.uninstall).mockResolvedValueOnce({ success: false, errorCode: 'cancelled', status: absent } as never);
  click('helper.uninstall'); await vi.waitFor(() => expect(h.state[2]).toBe(false));
  expect(h.state[1]).toBe('cleanup-pending');
});
it('reopened helper page retains a cleanup action when service status says absent', async () => {
  await mounted(absent);
  vi.mocked(helperApi.uninstall).mockResolvedValue({ success: true, status: absent } as never);
  click('helper.uninstall'); await vi.waitFor(() => expect(helperApi.uninstall).toHaveBeenCalledTimes(1));
  expect(helperApi.install).not.toHaveBeenCalled();
});

it.each([
  ['none', absent],
  ['needs-repair', { ...absent, needsRepair: true }],
  ['needs-upgrade', { ...absent, upgradeable: true }],
  ['installed', installed],
  ['needs-btm', { ...installed, backgroundDisabled: true }],
] as const)('failed install in %s exposes exactly one status-only recovery action', async (expectedState, resultStatus) => {
  await mounted(absent);
  // The terminal subscriber now performs an authoritative, read-only refresh.
  vi.mocked(helperApi.getStatus).mockResolvedValue(resultStatus as never);
  vi.mocked(helperApi.install).mockResolvedValueOnce({ success: false, errorCode: 'installerFailed', status: resultStatus } as never);
  click('helper.installAction');
  await vi.waitFor(() => expect(h.state[3]).toBe('installerFailed'));
  expect(h.state[1]).toBe(expectedState);
  const rechecks = nodes(render()).filter(n => typeof n.props.onClick === 'function' && text(n.props.children) === 'helper.recheck');
  expect(rechecks).toHaveLength(1);
  vi.mocked(helperApi.getStatus).mockResolvedValue(resultStatus as never);
  click('helper.recheck');
  await vi.waitFor(() => expect(h.state[2]).toBe(false));
  expect(helperApi.getStatus).toHaveBeenLastCalledWith(true);
  expect(helperApi.install).toHaveBeenCalledTimes(1);
  expect(helperApi.uninstall).not.toHaveBeenCalled();
  expect(h.state[3]).toBe('installerFailed');
});
it.each(['lin', 'mac', 'win'])('%s shows the installed helper while awaiting automatic core registration', async (platform) => {
  vi.stubGlobal('document', { documentElement: { getAttribute: () => platform } });
  await mounted();
  const unavailable = { ...installed, ready: false, needsRepair: true, selectedCore: { state: 'unavailable' } };
  const actions = () => nodes(render()).filter(n => typeof n.props.onClick === 'function').map(n => text(n.props.children));
  vi.mocked(helperApi.getStatus).mockResolvedValue({ ...unavailable, version: platform === 'lin' ? 11 : 8 } as never);
  h.refresh!();
  await vi.waitFor(() => expect(h.state[1]).toBe('admission-unavailable'));
  expect(actions()).not.toContain('helper.repairAction');

  vi.mocked(helperApi.getStatus).mockResolvedValue({ ...unavailable, version: null } as never);
  click('helper.recheck');
  await vi.waitFor(() => expect(h.state[2]).toBe(false));
  expect(h.state[1]).toBe('admission-unavailable');
  expect(actions()).not.toContain('helper.upgradeHelperAction');
  expect(helperApi.install).not.toHaveBeenCalled();
  if (platform === 'lin') {
    expect(actions()).not.toContain('helper.repairAction');
    vi.mocked(helperApi.getStatus).mockResolvedValue({
      ...unavailable, version: 11, selectedCore: { state: 'invalid' },
    } as never);
    h.refresh!();
    await vi.waitFor(() => expect(h.state[1]).toBe('needs-repair'));
  }
  expect(actions()).toContain('helper.repairAction');
  vi.mocked(helperApi.getStatus).mockResolvedValue(installed as never);
  vi.mocked(helperApi.install).mockResolvedValueOnce({ success: true, status: installed } as never);
  click('helper.repairAction');
  await vi.waitFor(() => expect(h.state[1]).toBe('installed'));
  expect(vi.mocked(helperApi.install).mock.calls).toEqual(platform === 'mac' ? [['repair']] : [[]]);
  vi.mocked(helperApi.install).mockClear();
  const missingCore = { ...installed, ready: false, selectedCore: { state: 'absent' } };
  vi.mocked(helperApi.getStatus).mockResolvedValue(missingCore as never);
  h.refresh!();
  await vi.waitFor(() => expect(h.state[0]).toEqual(missingCore));
  expect(h.state[1]).toBe('installed');
  expect(text(render())).toContain('helper.checkInstallation');
  expect(text(render())).not.toContain('helper.statusInstalled');
  expect(text(render())).not.toContain('helper.statusUpgradeable');
  expect(actions()).not.toContain('helper.upgradeHelperAction');
  expect(actions()).not.toContain('helper.restoreOfflineAction');
  expect(nodes(render()).filter(n => n.props.variant === 'flow')).toHaveLength(0);
  expect(helperApi.install).not.toHaveBeenCalled();
  vi.mocked(helperApi.getStatus).mockResolvedValue(installed as never);
  h.coreRegistered!();
  await vi.waitFor(() => expect(text(render())).toContain('helper.statusInstalled'));
  expect(helperApi.getStatus).toHaveBeenLastCalledWith(true);
});
it('failed status recovery retains the install cause and never retries installation', async () => {
  await mounted(absent);
  vi.mocked(helperApi.install).mockResolvedValueOnce({ success: false, errorCode: 'installerFailed', status: absent } as never);
  click('helper.installAction');
  await vi.waitFor(() => expect(h.state[3]).toBe('installerFailed'));
  vi.mocked(helperApi.getStatus).mockRejectedValueOnce(new Error('synthetic status failure'));
  click('helper.recheck');
  await vi.waitFor(() => expect(h.state[2]).toBe(false));
  expect(h.state[3]).toBe('installerFailed');
  expect(h.state[1]).toBe('none');
  expect(toast.error).toHaveBeenLastCalledWith('helper.statusCheckFail', 'helper.actionError.failed');
  expect(helperApi.install).toHaveBeenCalledTimes(1);
  expect(helperApi.uninstall).not.toHaveBeenCalled();
});

afterEach(() => { h.cleanup?.(); h.cleanup = null; clearHelperInstallFeedback(); vi.unstubAllGlobals(); });


it('service checks describe installation and selected content; identities are folded and version belongs to the core page', async () => {
  const status = { ...installed, loaded: null, selectedCore: {
    id: 'a'.repeat(64), version: '1.15.0-alpha.12', providerFingerprint: 'b'.repeat(64), state: 'present',
  } };
  await mounted(status);
  const tree = render();
  const all = nodes(tree);
  const checks = all.find(n => n.props['data-testid'] === 'helper-checks')!;
  expect(text(checkValue(checks, 'helper.checkInstallation'))).toBe('helper.checkYes');
  expect(text(checkValue(checks, 'helper.checkLoaded'))).toBe('helper.checkUnknown');
  expect(text(checkValue(checks, 'helper.selectedCoreState'))).toBe('helper.coreState.present');
  expect(text(checks)).toContain('helper.checkScope');
  const details = all.find(n => n.props['data-testid'] === 'helper-diagnostics')!;
  expect(details.type).toBe('details');
  expect(details.props.open).toBeUndefined();
  expect(text(details)).toContain(status.selectedCore.id);
  expect(text(details)).toContain(status.selectedCore.providerFingerprint);
  expect(text(tree)).not.toContain(status.selectedCore.version);
  expect(text(tree)).not.toContain('helper.selectedCoreVersion');
  expect(all.filter(n => typeof n.props.onClick === 'function' && text(n.props.children) === 'helper.copyDiagnostics')).toHaveLength(1);
});

it('diagnostic copy uses explicit service and content fields, excludes sensitive properties, and preserves unknown protocol', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  await mounted({ ...installed, version: null, expectedProtocolVersion: 9, loaded: null,
    helperBuildId: 'helper-source-123', expectedBuildId: 'expected-source-456',
    installedSingboxPath: '/Users/private/core', diagnostic: 'raw log private', token: 'credential', subscription: 'https://private.invalid',
    selectedCore: { id: 'a'.repeat(64), version: '1.15.0', providerFingerprint: 'b'.repeat(64), state: 'present', sourceId: 'do-not-mix' },
  } as never);
  click('helper.copyDiagnostics');
  await vi.waitFor(() => expect(h.state[4]).toBe('copied'));
  const copied = JSON.parse(writeText.mock.calls[0][0]);
  expect(copied).toEqual({
    helper: { supported: true, installed: true, ready: true, loaded: null, upgradeable: false, needsRepair: false,
      backgroundDisabled: null, pathMismatch: null, version: null, expectedProtocolVersion: 9,
      helperBuildId: 'helper-source-123', expectedBuildId: 'expected-source-456' },
    selectedCore: { id: 'a'.repeat(64), providerFingerprint: 'b'.repeat(64), state: 'present' },
  });
  expect(writeText.mock.calls[0][0]).not.toMatch(/private|credential|do-not-mix/);
  expect(text(render())).toContain('helper.diagnosticsCopied');
  expect(helperApi.install).not.toHaveBeenCalled();
  expect(helperApi.uninstall).not.toHaveBeenCalled();
});

it('malformed identity fields never copy raw paths or logs and unknown core state never becomes verified', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  await mounted({ ...installed, helperBuildId: '/Users/private/helper', expectedBuildId: 'raw log\nsecret',
    version: -1, expectedProtocolVersion: Number.NaN,
    selectedCore: { id: '/Users/private/core', providerFingerprint: 'raw log\nsecret', state: 'future' },
  } as never);
  const checks = nodes(render()).find(n => n.props['data-testid'] === 'helper-checks')!;
  expect(text(checkValue(checks, 'helper.selectedCoreState'))).toBe('helper.checkUnknown');
  expect(text(render())).not.toMatch(/private|secret/);
  click('helper.copyDiagnostics');
  await vi.waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
  const copy = JSON.parse(writeText.mock.calls[0][0]);
  expect(copy.helper).toMatchObject({ helperBuildId: null, expectedBuildId: null, version: null, expectedProtocolVersion: null });
  expect(copy.selectedCore).toEqual({ id: null, providerFingerprint: null, state: null });
});

it('diagnostic clipboard failure is visible without leaking exception text or changing service state', async () => {
  vi.stubGlobal('navigator', { clipboard: { writeText: vi.fn().mockRejectedValue(new Error('raw private failure')) } });
  await mounted();
  click('helper.copyDiagnostics');
  await vi.waitFor(() => expect(h.state[4]).toBe('failed'));
  expect(text(render())).toContain('helper.diagnosticsCopyFailed');
  expect(text(render())).not.toContain('raw private failure');
  expect(h.state[1]).toBe('installed');
});


it('a responding channel alone does not claim service files are installed', async () => {
  vi.mocked(helperApi.getStatus).mockResolvedValue({ ...absent, ready: true } as never);
  render(); h.cleanup = h.effect!();
  await vi.waitFor(() => expect(h.state[1]).toBe('needs-repair'));
  const checks = nodes(render()).find(n => n.props['data-testid'] === 'helper-checks')!;
  expect(text(checkValue(checks, 'helper.checkInstallation'))).toBe('helper.checkNo');
  expect(text(render())).not.toContain('helper.statusInstalled');
});

it('an outdated Helper rejecting the selected Core still offers the normal explicit upgrade', async () => {
  const outdated = { ...installed, ready: false, upgradeable: true, version: 6, expectedProtocolVersion: 7,
    selectedCore: { state: 'unavailable', admission: 'UnsupportedExactObject' } };
  vi.mocked(helperApi.getStatus).mockResolvedValue(outdated as never);
  render(); h.cleanup = h.effect!();
  await vi.waitFor(() => expect(h.state[1]).toBe('needs-upgrade'));
  expect(helperApi.install).not.toHaveBeenCalled();
  vi.mocked(helperApi.install).mockResolvedValueOnce({ success: false, errorCode: 'cancelled', status: outdated } as never);
  click('helper.upgradeHelperAction');
  await vi.waitFor(() => expect(h.state[3]).toBe('cancelled'));
  expect(helperApi.install).toHaveBeenCalledExactlyOnceWith('upgrade');
  expect(h.state[1]).toBe('needs-upgrade');

  const missingCore = { ...installed, ready: false, selectedCore: { state: 'absent' } };
  vi.mocked(helperApi.getStatus).mockResolvedValue(missingCore as never);
  vi.mocked(helperApi.install).mockResolvedValueOnce({ success: true, status: missingCore } as never);
  click('helper.upgradeHelperAction');
  await vi.waitFor(() => expect(h.state[1]).toBe('installed'));
  expect(text(render())).not.toContain('helper.statusInstalled');
  expect(toast.success).not.toHaveBeenCalled();
  expect(helperApi.install).toHaveBeenLastCalledWith('upgrade');

  // Cleanup debt still takes priority over a required upgrade after status refresh.
  h.refs[0].current = true;
  h.refresh!();
  await vi.waitFor(() => expect(h.state[1]).toBe('cleanup-pending'));
  expect(helperApi.install).toHaveBeenCalledTimes(2);
});

it.each(['UnsupportedExactObject','UnsupportedCapability','LoaderPolicy','Busy','Unknown','Io'] as const)('typed %s unavailability never offers ineffective repair', async admission => {
  const selectedCore={id:'a'.repeat(64),providerFingerprint:'b'.repeat(64),version:'selected-friendly-version',state:'unavailable',admission};
  vi.mocked(helperApi.getStatus).mockResolvedValue({...installed,ready:false,selectedCore} as never);
  render();h.cleanup=h.effect!();
  await vi.waitFor(()=>expect(h.state[1]).toBe('admission-unavailable'));
  const tree=render();
  expect(nodes(tree).some(n=>n.props['data-s']==='needs-repair')).toBe(false);
  expect(nodes(tree).filter(n=>typeof n.props.onClick==='function').map(n=>text(n.props.children))).not.toContain('helper.repairAction');
  expect(helperApi.install).not.toHaveBeenCalled();
  if(['UnsupportedExactObject','UnsupportedCapability','LoaderPolicy'].includes(admission)) {
    click('settings.about.checkUpdate');
    const {useNavStore}=await import('@/store/nav-store');
    expect(useNavStore.getState().settingsScreen).toBe('update');
    expect(helperApi.install).not.toHaveBeenCalled(); // Navigation never grants Helper repair or execution.
  } else {
    expect(nodes(tree).filter(n=>typeof n.props.onClick==='function').map(n=>text(n.props.children))).not.toContain('settings.about.checkUpdate');
  }
});
