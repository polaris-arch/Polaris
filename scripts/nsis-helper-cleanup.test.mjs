import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { nsisHelperCleanupViolations, HELPER_CLEANUP_LINES } from './lib/nsis-helper-cleanup.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const hook = readFileSync(`${root}src-tauri/nsis-hooks.nsh`, 'utf8');
const worker = readFileSync(`${root}crates/windows-cleaner/src/windows.rs`, 'utf8');
const compact = worker.replace(/\s+/g, '');
const policy = readFileSync(`${root}crates/windows-cleaner/src/lib.rs`, 'utf8');
const failures = (s) => nsisHelperCleanupViolations(s);
const mutateHook = (from, to, input = hook) => {
  const at = input.indexOf('InitPluginsDir', input.indexOf('!macro NSIS_HOOK_POSTUNINSTALL'));
  return input.slice(0, at) + input.slice(at).replace(from, to);
};
test('real embedded-native NSIS cleanup has no contract violations', () => assert.deepEqual(failures(hook), []));
for (const line of HELPER_CLEANUP_LINES) {
  test(`native handoff rejects missing instruction: ${line}`, () => {
    assert.ok(hook.includes(line));
    assert.ok(failures(mutateHook(line, '; removed')).length);
  });
}
for (const needle of ['${If} $UpdateMode <> 1', '${If} $R7 != 0', '${If} $R7 == 20', '${If} $R7 == 2', '${If} $R7 == 3', 'DetailPrint "$R8 ($R7)"']) {
  test(`native cleanup outcome/guard cannot disappear: ${needle}`, () => {
    const at = hook.indexOf('!macro NSIS_HOOK_POSTUNINSTALL');
    const before = hook.slice(0, at), body = hook.slice(at);
    assert.ok(body.includes(needle));
    assert.ok(failures(before + body.replace(needle, '; removed')).length);
  });
}
test('missing hook fails rather than vacuously passing', () => assert.ok(failures(hook.replace('!macro NSIS_HOOK_POSTUNINSTALL', '!macro OTHER')).length));
test('embedded executable stays independent of the removed app directory', () => {
  const body = hook.slice(hook.indexOf('!macro NSIS_HOOK_POSTUNINSTALL'));
  assert.ok(body.includes('File /oname=polaris-helper-setup.exe'));
  assert.ok(!body.includes('$INSTDIR'));
});
test('payload filename/role substitution is rejected', () => {
  for (const [from,to] of [['--launch','--worker'],['/oname=polaris-helper-setup.exe','/oname=other.exe']]) {
    assert.ok(failures(mutateHook(from,to)).length);
  }
});
test('old privileged script/recursive deletion regressions are rejected', () => {
  for (const operation of ['powershell -EncodedCommand ABC', 'RMDir /r "$APPDATA"', 'ExecShell runas "$INSTDIR\\script.ps1"', 'Abort']) {
    assert.ok(failures(hook.replace('!macro NSIS_HOOK_POSTUNINSTALL', `!macro NSIS_HOOK_POSTUNINSTALL\n${operation}`)).length);
  }
});
test('comment-only handoff is not executable evidence', () => {
  for (const line of HELPER_CLEANUP_LINES) assert.ok(failures(mutateHook(line, `; ${line}`)).length);
});
test('native target matches the installed fixed root despite redirected ProgramData', () => {
  assert.ok(policy.includes('SUPPORT_PARENT: &str = r"C:\\ProgramData"'));
  const proto = readFileSync(`${root}crates/helper-proto/src/lib.rs`, 'utf8');
  assert.ok(proto.includes('DEFAULT_SUPPORT_DIR: &str = r"C:\\ProgramData\\Polaris"'));
  assert.ok(compact.includes('PathBuf::from(crate::SUPPORT_PARENT)'));
  assert.ok(!worker.includes('SHGetKnownFolderPath'));
  assert.ok(!worker.includes('std::env::var'));
  assert.ok(policy.includes('SERVICE: &str = "PolarisHelper"'));
  assert.ok(policy.includes('SUPPORT_LEAF: &str = "Polaris"'));
});
test('native cleanup uses relative opens, retained tree handles and same-handle deletion', () => {
  for (const needle of ['RootDirectory: handle(parent)', 'FILE_OPEN_REPARSE_POINT', 'GetFileInformationByHandleEx', 'GetSecurityInfo(handle(file)', 'NtSetInformationFile(handle(file)', 'identity(&object.file)? != object.identity']) assert.ok(compact.includes(needle.replace(/\s+/g,'')), needle);
  assert.ok(!/remove_dir_all|Remove-Item|DeleteFileW|RemoveDirectoryW|cmd\.exe|sc\.exe/.test(worker));
});
test('image custody encloses native elevation and waits for worker completion', () => {
  for (const needle of ['K32GetMappedFileNameW', 'VOLUME_NAME_NT', 'SEE_MASK_NOCLOSEPROCESS', 'ShellExecuteExW', 'WaitForSingleObject', 'GetExitCodeProcess', 'drop(process); drop(image)']) assert.ok(compact.includes(needle.replace(/\s+/g,'')), needle);
});
test('SYSTEM helper explicitly requires bundled UAC and never creates a private worker', () => {
  const proc = readFileSync(`${root}crates/helper/src/platform/windows/winproc/win.rs`,'utf8');
  const helper = readFileSync(`${root}crates/helper/src/platform/windows/helper.rs`,'utf8');
  assert.ok(proc.includes('native-cleaner-uac-required'));
  assert.ok(helper.includes('native-cleaner-uac-required'));
  assert.ok(!worker.includes('launch_system_worker'));
  assert.ok(!worker.includes('PolarisCleaner-'));
  assert.ok(!worker.includes('CreateProcessW'));
  assert.ok(!helper.includes('self.proc.spawn_self_uninstall()'));
  assert.ok(!proc.includes('self_uninstall_cmd_line'));
});
test('manager fallback elevates only bundled cleaner and has no Windows uninstall script', () => {
  const manager = readFileSync(`${root}crates/helper-client/src/manager.rs`,'utf8');
  assert.ok(manager.includes('polaris_windows_cleaner::launch_bundle()'));
  assert.ok(!manager.includes('fn build_win_uninstall_script'));
  assert.ok(!manager.includes('polaris-helper-uninstall.ps1'));
});

test('service absent plus an inaccessible protected tree still reaches native cleanup', () => {
  // The real hook has no ordinary-token SCM/FindFirstFile absence gate.
  // A mutant reinstating either probe must be rejected, regardless of its result.
  const body = hook.slice(hook.indexOf('!macro NSIS_HOOK_POSTUNINSTALL'));
  assert.ok(!body.includes('FileExists'));
  assert.ok(!body.includes('sc.exe'));
  for (const guard of ['${If} $R4 == 0', '${If} ${FileExists} "$R9\\*.*"']) {
    const mutant = mutateHook('SetOutPath $R6', 'SetOutPath $R6\n${EndIf}',
      mutateHook('InitPluginsDir', `${guard}\nInitPluginsDir`));
    assert.ok(failures(mutant).length, guard);
  }
  assert.deepEqual(failures(hook), []);
});

test('maintain Tauri in-place and child-removal setup paths without patching unrelated code', (t) => {
  const directory = mkdtempSync(join(tmpdir(), 'polaris-nsis-reinstall-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  mkdirSync(join(directory, 'pages'));
  const include = join(directory, 'pages/reinstall.nsh');
  const previousCommand = '      ${IfThen} $UpdateMode = 1 ${|} StrCpy $UninstallCommand "$UninstallCommand /UPDATE" ${|} ; append /UPDATE';
  const original = [
    '\uFEFF; Tauri 2.13.0 maintenance branches',
    '    StrCpy $ReinstallSecondOptionText "$(uninstallApp)"',
    '  ${If} $VersionCompareResult = 0  ; Same version, proceed',
    '    ${If} $ReinstallSelection = 1  ; User chose to add/reinstall',
    '      Goto reinst_done',
    '      ExecWait \'$UninstallCommand\' $UninstallExitCode', // WiX branch
    '    ${Else}',
    previousCommand,
    '      ${IfThen} $PassiveMode = 1 ${|} StrCpy $UninstallCommand "$UninstallCommand /P" ${|}',
    '      StrCpy $UninstallCommand "$UninstallCommand _?=$PreviousInstallDir"',
    '',
  ].join('\r\n');
  const patch = () => spawnSync(process.execPath, [`${root}scripts/patch-nsis-reinstall.mjs`], { cwd: directory, encoding: 'utf8' });
  writeFileSync(include, original);
  const first = patch();
  assert.equal(first.status, 0, first.stderr);
  const updated = readFileSync(include, 'utf8');
  assert.match(updated, /StrCpy \$ReinstallSecondOptionText "\$\(uninstallBeforeInstalling\)"/);
  assert.match(updated, /\$PassiveMode = 1\r\n    \$\{AndIf\} \$CmdLineInstallDir == ""\r\n      Goto reinst_done/);
  assert.match(updated, /\$UninstallExitCode\r\n    \$\{Else\}\r\n      StrCpy \$UninstallCommand "\$UninstallCommand \/UPDATE"/);
  assert.ok(updated.includes('StrCpy $UninstallCommand "$UninstallCommand _?=$PreviousInstallDir"'));
  assert.ok(updated.startsWith('\uFEFF'));
  const second = patch();
  assert.equal(second.status, 0, second.stderr);
  assert.equal(readFileSync(include, 'utf8'), updated);

  const unexpected = original.replace(previousCommand, '      ; upstream changed the command');
  writeFileSync(include, unexpected);
  assert.notEqual(patch().status, 0);
  assert.equal(readFileSync(include, 'utf8'), unexpected);
});

test('actual configuration verifier accepts the native hook without an unprivileged absence gate', () => {
  const result = spawnSync(process.execPath, [`${root}scripts/verify-packaging.mjs`, 'confs'], { cwd: root, encoding: 'utf8' });
  assert.ifError(result.error);
  assert.ok(result.status === 0 || result.status === 1, result.stderr);
  // Missing resource fixtures/mac_arch_tag remain real separate failures.
  // No source-only hook matcher can substitute for running this CLI.
  const output = result.stdout + result.stderr;
  assert.ok(!/✗[^\n]*nsis-hooks\.nsh/.test(output), output);
  assert.ok(!/✗[^\n]*十处|✗[^\n]*SetShellVarContext all/.test(output), output);
});
