// Tauri CLI 2.13.0 has hooks for Install and Uninstall sections, but none at
// the call to the previous NSIS uninstaller. Patch the generated include in
// makensis's working directory so already installed uninstallers see /UPDATE.
import { readFileSync, writeFileSync } from 'node:fs';

const path = 'pages/reinstall.nsh';
const source = readFileSync(path, 'utf8');
const newline = source.includes('\r\n') ? '\r\n' : '\n';
let result = source;
for (const [beforeLines, afterLines] of [
  // Both choices continue to installation. Name the second one accordingly.
  [['    StrCpy $ReinstallSecondOptionText "$(uninstallApp)"'],
    ['    StrCpy $ReinstallSecondOptionText "$(uninstallBeforeInstalling)"']],
  // Passive setup never creates the maintenance radios. Reinstall in place
  // when staying in the registered directory, without running a child.
  [['  ${If} $VersionCompareResult = 0  ; Same version, proceed',
    '    ${If} $ReinstallSelection = 1  ; User chose to add/reinstall',
    '      Goto reinst_done'],
  ['  ${If} $VersionCompareResult = 0  ; Same version, proceed',
    '    ${If} $PassiveMode = 1',
    '    ${AndIf} $CmdLineInstallDir == ""',
    '      Goto reinst_done',
    '    ${EndIf}',
    '    ${If} $ReinstallSelection = 1  ; User chose to add/reinstall',
    '      Goto reinst_done']],
  [['      ${IfThen} $UpdateMode = 1 ${|} StrCpy $UninstallCommand "$UninstallCommand /UPDATE" ${|} ; append /UPDATE'],
    ['      StrCpy $UninstallCommand "$UninstallCommand /UPDATE"']],
]) {
  const before = ['', ...beforeLines, ''].join(newline);
  const after = ['', ...afterLines, ''].join(newline);
  const originalCount = result.split(before).length - 1;
  const patchedCount = result.split(after).length - 1;
  if (originalCount === 0 && patchedCount === 1) continue;
  if (originalCount !== 1 || patchedCount !== 0) {
    throw Error(`Unexpected Tauri NSIS maintenance page in ${path}: ${before.trim()}`);
  }
  result = result.replace(before, () => after);
}
if (source !== result) writeFileSync(path, result);
