Target x86-unicode
RequestExecutionLevel user
SetCompressor /SOLID lzma
ManifestDPIAware true

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "nsDialogs.nsh"
!include "x64.nsh"
!define MANUKEY "Software\${MANUFACTURER}"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
!define WINDOWSUNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall"
!define UNINSTKEY "${WINDOWSUNINSTKEY}\${PRODUCTNAME}"
!define DEFAULT_INSTALL "$LOCALAPPDATA\${PRODUCTNAME}"
!define NO_DIRECTORY_OVERRIDE "__polaris_default_install_directory__"

Name "${PRODUCTNAME}"
OutFile "${INSTALLERPATH}"
InstallDir "${NO_DIRECTORY_OVERRIDE}"
VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "${PRODUCTNAME}"
VIAddVersionKey "CompanyName" "${MANUFACTURER}"
VIAddVersionKey "LegalCopyright" "${COPYRIGHT}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

Var PassiveMode
Var UpdateMode
Var NoShortcutMode
Var DeleteAppDataCheckboxState
Var PreviousInstallDir
Var PreviousBinary
Var WixUninstallKey
Var UninstallExitCode
Var VersionOrder
Var ReinstallUninstall
Var AppStartMenuFolder
Var PreviousStartMenuFolder
Var DeleteDataCheckbox

!include "${POLARIS_SHELL}"
!include "${POLARIS_VERSION_ORDER}"
!include "${POLARIS_HOOKS}"

!define MUI_ICON "${INSTALLERICON}"
!define MUI_UNICON "${INSTALLERICON}"
!define MUI_LANGDLL_REGISTRY_ROOT HKCU
!define MUI_LANGDLL_REGISTRY_KEY "${MANUPRODUCTKEY}"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Installer Language"
!define MUI_STARTMENUPAGE_REGISTRY_ROOT HKCU
!define MUI_STARTMENUPAGE_REGISTRY_KEY "${MANUPRODUCTKEY}"
!define MUI_STARTMENUPAGE_REGISTRY_VALUENAME "Start Menu Folder"
!define MUI_STARTMENUPAGE_DEFAULTFOLDER "${STARTMENUFOLDER}"

!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipPassive
!insertmacro MUI_PAGE_WELCOME
Page custom MaintenancePage LeaveMaintenance
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipPassive
!insertmacro MUI_PAGE_DIRECTORY
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipPassive
!insertmacro MUI_PAGE_STARTMENU Application $AppStartMenuFolder
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_NOAUTOCLOSE
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "$(createDesktop)"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION DesktopShortcut
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION StartPolaris
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipPassive
!insertmacro MUI_PAGE_FINISH
!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipPassive
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ConfirmRemoval
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.ConfirmData
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "TradChinese"
!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "Farsi"
!insertmacro MUI_RESERVEFILE_LANGDLL
!include "${POLARIS_MESSAGES}"
!include "${POLARIS_FARSI}"

!macro ReadFlag flag out
  ${GetOptions} $CMDLINE "${flag}" ${out}
  ${IfNot} ${Errors}
    StrCpy ${out} 1
  ${EndIf}
!macroend

Function .onInit
  SetShellVarContext current
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
  !insertmacro ReadFlag "/P" $PassiveMode
  !insertmacro ReadFlag "/NS" $NoShortcutMode
  !insertmacro ReadFlag "/UPDATE" $UpdateMode
  ${IfNot} ${Silent}
  ${AndIf} $PassiveMode <> 1
    !insertmacro MUI_LANGDLL_DISPLAY
  ${Else}
    ReadRegStr $0 HKCU "${MANUPRODUCTKEY}" "Installer Language"
    ${If} $0 != ""
      StrCpy $LANGUAGE $0
    ${EndIf}
  ${EndIf}

  ReadRegStr $PreviousInstallDir HKCU "${MANUPRODUCTKEY}" ""
  ReadRegStr $PreviousBinary HKCU "${UNINSTKEY}" "MainBinaryName"
  ${If} $PreviousBinary == ""
    StrCpy $PreviousBinary "${MAINBINARYNAME}.exe"
  ${EndIf}
  !insertmacro MUI_STARTMENU_GETFOLDER Application $PreviousStartMenuFolder
  StrCpy $AppStartMenuFolder $PreviousStartMenuFolder
  ${If} $INSTDIR == "${NO_DIRECTORY_OVERRIDE}"
    StrCpy $INSTDIR "${DEFAULT_INSTALL}"
    ${If} $PreviousInstallDir != ""
      StrCpy $INSTDIR $PreviousInstallDir
    ${EndIf}
  ${EndIf}

  Call FindLegacyMsi
  ${If} $WixUninstallKey != ""
    ReadRegStr $0 HKLM "$WixUninstallKey" "DisplayVersion"
  ${Else}
    ReadRegStr $0 HKCU "${UNINSTKEY}" "DisplayVersion"
  ${EndIf}
  Call PolarisCompareInstalledVersion
  ${If} ${Silent}
  ${OrIf} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    ${If} $VersionOrder = -1
      SetErrorLevel 1
      Abort "$(silentDowngrades)"
    ${EndIf}
    ${If} $WixUninstallKey != ""
      Call RemovePreviousInstallation
    ${ElseIf} $PreviousInstallDir != ""
    ${AndIf} $INSTDIR != $PreviousInstallDir
    ${AndIf} ${FileExists} "$PreviousInstallDir\uninstall.exe"
      Call RemovePreviousInstallation
    ${EndIf}
  ${EndIf}
FunctionEnd

Function FindLegacyMsi
  StrCpy $0 0
  ${Do}
    EnumRegKey $1 HKLM "${WINDOWSUNINSTKEY}" $0
    ${If} $1 == ""
      Return
    ${EndIf}
    IntOp $0 $0 + 1
    ReadRegDWORD $2 HKLM "${WINDOWSUNINSTKEY}\$1" "WindowsInstaller"
    ${If} $2 = 1
      ReadRegStr $2 HKLM "${WINDOWSUNINSTKEY}\$1" "DisplayName"
      ReadRegStr $3 HKLM "${WINDOWSUNINSTKEY}\$1" "Publisher"
      ${If} $2 == "${PRODUCTNAME}"
      ${AndIf} $3 == "${MANUFACTURER}"
        StrCpy $WixUninstallKey "${WINDOWSUNINSTKEY}\$1"
        Return
      ${EndIf}
    ${EndIf}
  ${Loop}
FunctionEnd

Function SkipPassive
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}
FunctionEnd

Function MaintenancePage
  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    Abort
  ${EndIf}
  ReadRegStr $0 HKCU "${UNINSTKEY}" "UninstallString"
  ${If} $0 == ""
  ${AndIf} $WixUninstallKey == ""
    Abort
  ${EndIf}
  !insertmacro MUI_HEADER_TEXT "$(alreadyInstalled)" "$(chooseMaintenanceOption)"
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    SetErrorLevel 1
    Quit
  ${EndIf}
  nsDialogs::SetRTL $(^RTL)
  ${If} $VersionOrder = -1
  ${OrIf} $WixUninstallKey != ""
    ${NSD_CreateLabel} 0 0 100% 36u "$(removePreviousFirst)"
    Pop $0
    ${NSD_CreateRadioButton} 10u 45u 90% 10u "$(uninstallBeforeInstalling)"
    Pop $ReinstallUninstall
    ${NSD_Check} $ReinstallUninstall
  ${ElseIf} $VersionOrder = 1
    ${NSD_CreateRadioButton} 10u 20u 90% 10u "$(uninstallBeforeInstalling)"
    Pop $ReinstallUninstall
    ${NSD_Check} $ReinstallUninstall
    ${NSD_CreateRadioButton} 10u 42u 90% 10u "$(addOrReinstall)"
    Pop $0
  ${Else}
    ${NSD_CreateRadioButton} 10u 20u 90% 10u "$(addOrReinstall)"
    Pop $0
    ${NSD_Check} $0
    ${NSD_CreateRadioButton} 10u 42u 90% 10u "$(uninstallBeforeInstalling)"
    Pop $ReinstallUninstall
  ${EndIf}
  nsDialogs::Show
FunctionEnd

Function LeaveMaintenance
  ${NSD_GetState} $ReinstallUninstall $0
  ${If} $0 = ${BST_CHECKED}
    Call RemovePreviousInstallation
  ${EndIf}
FunctionEnd

Function RemovePreviousInstallation
  ${If} $UninstallExitCode == "0"
    Return
  ${EndIf}
  ClearErrors
  ${If} $WixUninstallKey != ""
    ReadRegStr $0 HKLM "$WixUninstallKey" "UninstallString"
    ExecWait '$0' $UninstallExitCode
  ${Else}
    StrCpy $0 ""
    ${If} ${Silent}
      StrCpy $0 " /S"
    ${ElseIf} $PassiveMode = 1
      StrCpy $0 " /P"
    ${EndIf}
    ExecWait '"$PreviousInstallDir\uninstall.exe" /UPDATE$0 _?=$PreviousInstallDir' $UninstallExitCode
  ${EndIf}
  ${If} ${Errors}
  ${OrIf} $UninstallExitCode <> 0
    StrCpy $UninstallExitCode 2
    SetErrorLevel 1
    Abort "$(unableToUninstall)"
  ${EndIf}
  ${If} $WixUninstallKey == ""
    ${If} ${FileExists} "$PreviousInstallDir\$PreviousBinary"
      StrCpy $UninstallExitCode 2
      SetErrorLevel 1
      Abort "$(unableToUninstall)"
    ${EndIf}
    Delete "$PreviousInstallDir\uninstall.exe"
    RMDir "$PreviousInstallDir"
  ${EndIf}
FunctionEnd

Section Install
  SetOutPath $INSTDIR
  !insertmacro NSIS_HOOK_PREINSTALL
  ClearErrors
  File "${MAINBINARYSRCPATH}"
@RESOURCE_DIRECTORIES@
@INSTALL_RESOURCES@
  ${If} ${Errors}
    SetErrorLevel 1
    Abort
  ${EndIf}
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ${If} ${Errors}
    SetErrorLevel 1
    Abort
  ${EndIf}
  WriteRegStr HKCU "${MANUPRODUCTKEY}" "" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTKEY}" "MainBinaryName" "${MAINBINARYNAME}.exe"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" '$\"$INSTDIR\${MAINBINARYNAME}.exe$\"'
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" '$\"$INSTDIR$\"'
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" '$\"$INSTDIR\uninstall.exe$\"'
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINSTKEY}" "EstimatedSize" $0
  Call StartMenuShortcut
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    Call DesktopShortcut
  ${EndIf}
  !insertmacro NSIS_HOOK_POSTINSTALL
  ${If} $PassiveMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

Function StartMenuShortcut
  StrCpy $0 "$SMPROGRAMS\$PreviousStartMenuFolder\${PRODUCTNAME}.lnk"
  Call PolarisRetargetShortcut
  ${IfThen} $2 = 1 ${|} Return ${|}
  StrCpy $0 "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  Call PolarisRetargetShortcut
  ${IfThen} $2 = 1 ${|} Return ${|}
  ${If} $UpdateMode = 1
  ${OrIf} $NoShortcutMode = 1
    Return
  ${EndIf}
  !insertmacro MUI_STARTMENU_WRITE_BEGIN Application
    CreateDirectory "$SMPROGRAMS\$AppStartMenuFolder"
    StrCpy $0 "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
    Call PolarisCreateShortcut
  !insertmacro MUI_STARTMENU_WRITE_END
FunctionEnd

Function DesktopShortcut
  StrCpy $0 "$DESKTOP\${PRODUCTNAME}.lnk"
  Call PolarisRetargetShortcut
  ${IfThen} $2 = 1 ${|} Return ${|}
  ${If} $UpdateMode <> 1
  ${AndIf} $NoShortcutMode <> 1
    Call PolarisCreateShortcut
  ${EndIf}
FunctionEnd

Function StartPolaris
  StrCpy $0 ""
  Call PolarisLaunchInstalledApp
FunctionEnd

Function .onInstSuccess
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    ${GetOptions} $CMDLINE "/R" $0
    ${IfNot} ${Errors}
      ${GetOptions} $CMDLINE "/ARGS" $0
      Call PolarisLaunchInstalledApp
    ${EndIf}
  ${EndIf}
FunctionEnd

Function un.onInit
  SetShellVarContext current
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
  !insertmacro MUI_UNGETLANGUAGE
  !insertmacro ReadFlag "/P" $PassiveMode
  !insertmacro ReadFlag "/UPDATE" $UpdateMode
  !insertmacro ReadFlag "/DELETEAPPDATA" $DeleteAppDataCheckboxState
FunctionEnd

Function un.SkipPassive
  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    Abort
  ${EndIf}
FunctionEnd

Function un.ConfirmRemoval
  ; Add the existing opt-in below the stock confirmation details.
  FindWindow $0 "#32770" "" $HWNDPARENT
  System::Call 'user32::GetDpiForWindow(p r0) i.r1'
  ${If} $1 = 0
    StrCpy $1 96
  ${EndIf}
  StrCpy $2 "${__NSD_CheckBox_EXSTYLE}"
  StrCpy $3 0
  ${If} $(^RTL) = 1
    IntOp $2 $2 | 0x00400000
    IntOp $3 $1 * 50
    IntOp $3 $3 / 96
  ${EndIf}
  IntOp $4 $1 * 100
  IntOp $4 $4 / 96
  IntOp $5 $1 * 400
  IntOp $5 $5 / 96
  IntOp $6 $1 * 25
  IntOp $6 $6 / 96
  System::Call 'user32::CreateWindowExW(i r2, w "${__NSD_CheckBox_CLASS}", w "$(deleteAppData)", i ${__NSD_CheckBox_STYLE}, i r3, i r4, i r5, i r6, p r0, p0, p0, p0) p.s'
  Pop $DeleteDataCheckbox
  SendMessage $HWNDPARENT ${WM_GETFONT} 0 0 $0
  SendMessage $DeleteDataCheckbox ${WM_SETFONT} $0 1
  SendMessage $DeleteDataCheckbox ${BM_SETCHECK} $DeleteAppDataCheckboxState 0
FunctionEnd

Function un.ConfirmData
  SendMessage $DeleteDataCheckbox ${BM_GETCHECK} 0 0 $DeleteAppDataCheckboxState
FunctionEnd

Section Uninstall
  !insertmacro NSIS_HOOK_PREUNINSTALL
  Delete "$INSTDIR\${MAINBINARYNAME}.exe"
@UNINSTALL_RESOURCES@
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTKEY}"
  ${If} $UpdateMode <> 1
    !insertmacro MUI_STARTMENU_GETFOLDER Application $AppStartMenuFolder
    StrCpy $0 "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
    Call un.PolarisRemoveOwnedShortcut
    RMDir "$SMPROGRAMS\$AppStartMenuFolder"
    StrCpy $0 "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    Call un.PolarisRemoveOwnedShortcut
    StrCpy $0 "$DESKTOP\${PRODUCTNAME}.lnk"
    Call un.PolarisRemoveOwnedShortcut
    Call un.PolarisClearJumpList
    DeleteRegValue HKCU "${POLARIS_AUTOSTART_KEY}" "${PRODUCTNAME}"
    ${If} $DeleteAppDataCheckboxState = 1
      DeleteRegKey HKCU "${MANUPRODUCTKEY}"
      DeleteRegKey /ifempty HKCU "${MANUKEY}"
      RMDir /r "$APPDATA\${BUNDLEID}"
      RMDir /r "$LOCALAPPDATA\${BUNDLEID}"
    ${EndIf}
  ${EndIf}
  !insertmacro NSIS_HOOK_POSTUNINSTALL
  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd
