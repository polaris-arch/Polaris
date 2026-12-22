import { describe, expect, it } from 'vitest';
import {
  backupErrorText,
  configSaveErrorText,
  helperActionErrorText,
  runtimeApplyRejectionReasonKey,
  serverSwitchErrorText,
} from './action-error-text';

const t = (key: string) => `translated:${key}`;

describe('structured action error text', () => {
  it('stable helper code wins over any diagnostic', () => {
    expect(helperActionErrorText('bundleMismatch', t)).toBe('translated:helper.actionError.bundleMismatch');
    expect(helperActionErrorText('missingAsset', t)).toBe('translated:helper.actionError.missingAsset');
    expect(helperActionErrorText('authorizationIncomplete', t)).toBe(
      'translated:helper.actionError.authorizationIncomplete'
    );
    expect(helperActionErrorText('proxyRunning', t)).toBe(
      'translated:helper.actionError.proxyRunning'
    );
  });

  it('partial cleanup stays separate from success or cancellation', () => {
    expect(helperActionErrorText('partialCleanup', t)).toBe('translated:helper.actionError.partialCleanup');
  });

  it('unknown or future backup codes use a safe localized fallback', () => {
    expect(backupErrorText(undefined, t)).toBe('translated:backupImport.error.unknown');
    expect(backupErrorText('futureCode' as never, t)).toBe('translated:backupImport.error.unknown');
  });

  it('maps an unavailable outbound interface without exposing backend diagnostics', () => {
    expect(serverSwitchErrorText('OUTBOUND_INTERFACE_UNAVAILABLE', t)).toBe(
      'translated:home.outboundInterfaceUnavailable'
    );
    expect(serverSwitchErrorText('futureCode', t)).toBe('translated:home.switchError');
  });
});

it('distinguishes backup validation, reference conflicts and writing to disk', () => {
  expect(backupErrorText('sharedDependencyConflict', t)).toBe('translated:backupImport.error.sharedDependencyConflict');
  expect(backupErrorText('configValidationFailed', t)).toBe('translated:backupImport.error.configValidationFailed');
  expect(backupErrorText('invalidNetworkProfiles', t)).toBe('translated:rules.networkProfile.title · translated:backupImport.error.configValidationFailed');
  expect(backupErrorText('serverIdentityAmbiguous', t)).toBe('translated:backupImport.error.serverIdentityAmbiguous');
  expect(backupErrorText('DNS_DEPENDENCY_INVALID', t)).toBe('translated:errors.dnsDependencyInvalid');
  expect(backupErrorText('saveFailed', t)).toBe('translated:backupImport.error.saveFailed');
});

it('asks for a fresh preview when the backup changed after preview', () => {
  expect(backupErrorText('changedSincePreview', t)).toBe('translated:backupImport.error.changedSincePreview');
});

it.each(["invalidInstallation", "tokenWriteFailed", "scriptWriteFailed", "authorizationLaunchFailed", "installerFailed", "registrationFailed", "upgradeDeferred"])('preserves Helper installation stage %s', code => {
  expect(helperActionErrorText(code as Parameters<typeof helperActionErrorText>[0], t)).toBe(`translated:helper.actionError.${code}`);
});


describe('safe DNS dependency error feedback', () => {
  it('uses only the stable code and never displays credential-bearing diagnostics', () => {
    expect(configSaveErrorText({ code: 'DNS_DEPENDENCY_INVALID', message: 'https://user:secret@example.invalid' }, t))
      .toBe('translated:errors.dnsDependencyInvalid');
    expect(configSaveErrorText({ message: 'DNS_DEPENDENCY_INVALID https://user:secret@example.invalid' }, t))
      .toBe('translated:common.saveFailed');
  });
});

it('explains duplicate identity recovery without exposing backend diagnostics', () => {
  expect(serverSwitchErrorText('serverIdentityAmbiguous', key => key)).toBe('identityRepair.ambiguous');
});

it('uses the Android Tailscale explanation only for a confirmed admission failure', () => {
  const code = 'androidTailscaleAdmissionQuarantined';
  expect(runtimeApplyRejectionReasonKey([{ code, path: 'endpoints.tailscale' }]))
    .toBe('home.pendingAndroidTailscaleReconnect');
  expect(runtimeApplyRejectionReasonKey([{ code, path: 'route' }])).toBeUndefined();
  expect(runtimeApplyRejectionReasonKey([{ code: 'RESTART_REQUIRED', path: 'endpoints.tailscale' }]))
    .toBeUndefined();
});
