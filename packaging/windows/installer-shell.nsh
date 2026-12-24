!include "Integration.nsh"
!include "Win/RestartManager.nsh"
!include "Win/COM.nsh"
!include "Win/Propkey.nsh"

; Register only the installed image. The stock ShutdownFile helper has no
; opportunity to ask for confirmation between discovering a lock and closing it.
!macro CheckIfAppIsRunning executablePath
  ${If} ${FileExists} "${executablePath}"
    !insertmacro RestartManager_StartSession $1
    StrCpy $0 "error"
    ${If} $1 != ""
      !insertmacro RestartManager_RegisterFile $1 "${executablePath}"
      ${If} $0 == "0"
        System::Call 'rstrtmgr::RmGetList(i r1, *i 0, *i 0, p 0, *i 0 .r3) i.r0'
        ${If} $0 == "234" ; ERROR_MORE_DATA: the zero-capacity probe found a holder.
          IntOp $3 $3 & ${RmRebootReasonPermissionDenied}
          ${If} $3 != 0
            StrCpy $0 "denied"
          ${Else}
            ${IfNot} ${Silent}
            ${AndIf} $PassiveMode <> 1
              MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "$(closeRunningApp)" IDOK +2
              StrCpy $0 "cancelled"
            ${EndIf}
            ${If} $0 == "234"
              ; Capture the Win32 status: the stock Shutdown
              ; macro discards it, but installation must stop on failure.
              System::Call 'rstrtmgr::RmShutdown(i r1, i ${RmForceShutdown}, p 0) i.r0'
            ${EndIf}
          ${EndIf}
        ${EndIf}
      ${EndIf}
      !insertmacro RestartManager_EndSession $1
    ${EndIf}
    ${If} $0 != "0"
      SetErrorLevel 1
      Abort "$(closeAppFirst)"
    ${EndIf}
  ${EndIf}
!macroend

; Given the .lnk in $0 and its expected executable in $1, return the loaded
; IShellLink and IPersistFile in $2/$3, or zeroes if the link is not ours.
!macro PolarisDefineOpenOwnedShortcut prefix
Function ${prefix}PolarisOpenOwnedShortcut
  StrCpy $2 0
  StrCpy $3 0
  ${IfNot} ${FileExists} "$0"
    Return
  ${EndIf}
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r2 ""
  ${If} $2 P<> 0
    ${IUnknown::QueryInterface} $2 '("${IID_IPersistFile}", .r3)'
    ${If} $3 P<> 0
      ${IPersistFile::Load} $3 '(w r0, i ${STGM_READ}) i.r4'
      ${If} $4 >= 0
        ${IShellLink::GetPath} $2 '(t .r5, i ${NSIS_MAX_STRLEN}, p 0, i 4) i.r4' ; SLGP_RAWPATH
        ${If} $4 == "0"
          System::Call 'kernel32::CompareStringOrdinal(w r5, i -1, w r1, i -1, i 1) i.r4'
          ${IfThen} $4 = 2 ${|} Return ${|} ; CSTR_EQUAL
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${EndIf}
  !insertmacro ComHlpr_SafeReleaseAndNull $3
  !insertmacro ComHlpr_SafeReleaseAndNull $2
FunctionEnd
!macroend

!insertmacro PolarisDefineOpenOwnedShortcut ""
!insertmacro PolarisDefineOpenOwnedShortcut "un."

; Update an owned shortcut in place, retaining arguments, icon and AUMID.
; $2 reports an owned shortcut so the caller never replaces it on save failure.
Function PolarisRetargetShortcut
  StrCpy $1 "$PreviousInstallDir\$PreviousBinary"
  Call PolarisOpenOwnedShortcut
  ${IfThen} $2 P= 0 ${|} Return ${|}
  ${IShellLink::SetPath} $2 '(w "$INSTDIR\${MAINBINARYNAME}.exe") i.r4'
  ${If} $4 >= 0
    ${IPersistFile::Save} $3 '(w r0, i 1)'
  ${EndIf}
  ${IUnknown::Release} $3 ""
  ${IUnknown::Release} $2 ""
  StrCpy $2 1
FunctionEnd

; Build the shortcut and its AppUserModelID before the first save. This uses
; the same target and working directory as NSIS CreateShortcut.
Function PolarisCreateShortcut
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r2 ""
  ${IfThen} $2 P= 0 ${|} Return ${|}
  ${IUnknown::QueryInterface} $2 '("${IID_IPersistFile}", .r3)'
  ${If} $3 P<> 0
    ${IShellLink::SetPath} $2 '(w "$INSTDIR\${MAINBINARYNAME}.exe") i.r4'
    ${If} $4 >= 0
      ${IShellLink::SetWorkingDirectory} $2 '(w "$OUTDIR")'
      ${IUnknown::QueryInterface} $2 '("${IID_IPropertyStore}", .r4)'
      ${If} $4 P<> 0
        System::Call 'shlwapi::SHStrDupW(w "${BUNDLEID}", *p 0 .r5)'
        ${If} $5 P<> 0
          System::Call '*${SYSSTRUCT_PROPERTYKEY}(${PKEY_AppUserModel_ID})p.r6'
          System::Call '*${SYSSTRUCT_PROPVARIANT}(${VT_LPWSTR},,&i${NSIS_PTR_SIZE} $5)p.r7'
          ${If} $6 P<> 0
          ${AndIf} $7 P<> 0
            ${IPropertyStore::SetValue} $4 '($6,$7) i.r8'
            ${If} $8 >= 0
              ${IPropertyStore::Commit} $4 ""
            ${EndIf}
          ${EndIf}
          System::Free $7
          System::Free $6
          System::Call 'ole32::CoTaskMemFree(p r5)'
        ${EndIf}
        ${IUnknown::Release} $4 ""
      ${EndIf}
      ${IPersistFile::Save} $3 '(w r0, i 1)'
    ${EndIf}
    ${IUnknown::Release} $3 ""
  ${EndIf}
  ${IUnknown::Release} $2 ""
FunctionEnd

Function un.PolarisRemoveOwnedShortcut
  StrCpy $1 "$INSTDIR\${MAINBINARYNAME}.exe"
  Call un.PolarisOpenOwnedShortcut
  ${IfThen} $2 P= 0 ${|} Return ${|}
  ${IUnknown::Release} $3 ""
  ${IUnknown::Release} $2 ""
  ${UnpinShortcut} "$0"
  Delete "$0"
FunctionEnd

; Jump List cleanup retains the two Shell interfaces used in tauri-bundler's
; NSIS template (Apache-2.0 OR MIT). Custom and automatic history are separate.
Function un.PolarisClearJumpList
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_DestinationList} ${IID_ICustomDestinationList} r1 ""
  ${If} $1 P<> 0
    ${ICustomDestinationList::DeleteList} $1 '("${BUNDLEID}")'
    ${IUnknown::Release} $1 ""
  ${EndIf}
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ApplicationDestinations} ${IID_IApplicationDestinations} r1 ""
  ${If} $1 P<> 0
    ${IApplicationDestinations::SetAppID} $1 '("${BUNDLEID}") i.r0'
    ${If} $0 >= 0
      ${IApplicationDestinations::RemoveAllDestinations} $1 ""
    ${EndIf}
    ${IUnknown::Release} $1 ""
  ${EndIf}
FunctionEnd

; Read TokenElevation ($R8 is the process handle). A failed query never permits
; launching the application with the installer's token.
Function PolarisReadElevation
  StrCpy $R9 -1
  System::Call 'advapi32::OpenProcessToken(p R8, i 0x0008, *p 0 .r3) i.r4' ; TOKEN_QUERY
  ${IfThen} $4 = 0 ${|} Return ${|}
  System::Call 'advapi32::GetTokenInformation(p r3, i 20, *i 0 .r5, i 4, *i 0) i.r4'
  System::Call 'kernel32::CloseHandle(p r3)'
  ${IfThen} $4 != 0 ${|} StrCpy $R9 $5 ${|}
FunctionEnd

; The next interface is returned in $2. Keep one reference as the desktop
; automation chain advances. All exits release the final reference.
!macro PolarisNextShellInterface call
  System::Call '${call}'
  !insertmacro ComHlpr_SafeRelease $1
  StrCpy $1 $2
  ${If} $5 != 0
  ${OrIf} $1 P= 0
    Goto release_shell
  ${EndIf}
!macroend

; Delegate to the actual interactive desktop, including when setup was started
; using another user's administrator credentials. Do not launch as that admin.
; https://devblogs.microsoft.com/oldnewthing/20131118-00/?p=2643
Function PolarisLaunchFromDesktop
  StrCpy $R5 -1
  System::Call 'user32::GetShellWindow() p.r1'
  ${IfThen} $1 P= 0 ${|} Return ${|}
  System::Call 'user32::GetWindowThreadProcessId(p r1, *i 0 .R6) i.r2'
  ${IfThen} $2 = 0 ${|} Return ${|}
  System::Call 'kernel32::OpenProcess(i 0x1000, i 0, i R6) p.R8' ; PROCESS_QUERY_LIMITED_INFORMATION
  ${IfThen} $R8 P= 0 ${|} Return ${|}
  Call PolarisReadElevation
  System::Call 'kernel32::CloseHandle(p R8)'
  ${IfThen} $R9 != 0 ${|} Return ${|}

  System::Call 'ole32::CoInitializeEx(p 0, i 2) i.r5' ; COINIT_APARTMENTTHREADED
  ${IfThen} $5 < 0 ${|} Return ${|}
  ; CLSID_ShellWindows / IID_IShellWindows. Use the desktop registered by Explorer.
  System::Call 'ole32::CoCreateInstance(g "{9BA05972-F6A8-11CF-A442-00A0C90A8F39}", p 0, i ${CLSCTX_LOCAL_SERVER}, g "{85CB6900-4D95-11CF-960C-0080C7F4EE85}", *p 0 .r1) i.r5'
  ${If} $5 != 0
  ${OrIf} $1 P= 0
    Goto release_shell
  ${EndIf}
  System::Call '*${SYSSTRUCT_VARIANT}(${VT_I4},, &i8 0) p.r3' ; CSIDL_DESKTOP
  System::Call '$1->15(p r3, p 0, i 8, *i 0 .r4, i 1, *p 0 .r2) i.r5' ; FindWindowSW
  System::Free $3
  !insertmacro ComHlpr_SafeRelease $1
  StrCpy $1 $2
  ${If} $5 != 0
  ${OrIf} $1 P= 0
    Goto release_shell
  ${EndIf}
  System::Call 'user32::GetWindowThreadProcessId(p r4, *i 0 .r3) i.r5'
  ${If} $5 = 0
  ${OrIf} $3 != $R6
    Goto release_shell
  ${EndIf}
  ; IServiceProvider, SID_STopLevelBrowser / IShellBrowser, active IShellView,
  ; the background IDispatch, then IShellFolderViewDual::Application.
  !insertmacro PolarisNextShellInterface '$1->0(g "{6D5140C1-7436-11CE-8034-00AA006009FA}", *p 0 .r2) i.r5'
  !insertmacro PolarisNextShellInterface '$1->3(g "{4C96BE40-915C-11CF-99D3-00AA004AE837}", g "{000214E2-0000-0000-C000-000000000046}", *p 0 .r2) i.r5'
  !insertmacro PolarisNextShellInterface '$1->15(*p 0 .r2) i.r5'
  !insertmacro PolarisNextShellInterface '$1->15(i 0, g "{00020400-0000-0000-C000-000000000046}", *p 0 .r2) i.r5'
  !insertmacro PolarisNextShellInterface '$1->0(g "{E7A1AF80-4D96-11CF-960C-0080C7F4EE85}", *p 0 .r2) i.r5'
  !insertmacro PolarisNextShellInterface '$1->7(*p 0 .r2) i.r5'
  !insertmacro PolarisNextShellInterface '$1->0(g "{A4C6892C-3BA9-11D2-9DEA-00C04FB16162}", *p 0 .r2) i.r5'
  System::Call 'oleaut32::SysAllocString(w "$INSTDIR\${MAINBINARYNAME}.exe") p.r6'
  System::Call 'oleaut32::SysAllocString(w r0) p.r7'
  System::Call 'oleaut32::SysAllocString(w "$INSTDIR") p.r8'
  System::Call 'oleaut32::SysAllocString(w "open") p.r9'
  ${If} $6 P<> 0
  ${AndIf} $7 P<> 0
  ${AndIf} $8 P<> 0
  ${AndIf} $9 P<> 0
    ; IShellDispatch2::ShellExecute. The x86 VARIANT value arguments each take
    ; four words: type/reserved, reserved, value, and padding.
    System::Call '$1->31(p r6, i ${VT_BSTR}, i 0, p r7, i 0, i ${VT_BSTR}, i 0, p r8, i 0, i ${VT_BSTR}, i 0, p r9, i 0, i ${VT_I4}, i 0, i ${SW_SHOWNORMAL}, i 0) i.R5'
  ${EndIf}
  System::Call 'oleaut32::SysFreeString(p r9)'
  System::Call 'oleaut32::SysFreeString(p r8)'
  System::Call 'oleaut32::SysFreeString(p r7)'
  System::Call 'oleaut32::SysFreeString(p r6)'
release_shell:
  !insertmacro ComHlpr_SafeRelease $1
  System::Call 'ole32::CoUninitialize()'
FunctionEnd

; $0 holds the original /ARGS string (empty from the interactive finish page).
Function PolarisLaunchInstalledApp
  System::Call 'kernel32::GetCurrentProcess() p.R8'
  Call PolarisReadElevation
  StrCpy $R5 -1
  ${If} $R9 = 0
    System::Call 'shell32::ShellExecuteW(p $HWNDPARENT, w "open", w "$INSTDIR\${MAINBINARYNAME}.exe", w r0, w "$INSTDIR", i ${SW_SHOWNORMAL}) p.r5'
    ${IfThen} $5 > 32 ${|} StrCpy $R5 0 ${|}
  ${ElseIf} $R9 = 1
    Call PolarisLaunchFromDesktop
  ${EndIf}
  ${IfThen} $R5 != 0 ${|} DetailPrint "$(launchFailed)" ${|}
FunctionEnd
