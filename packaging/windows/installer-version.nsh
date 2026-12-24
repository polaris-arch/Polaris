; Consume one ASCII SemVer identifier from $0. Return token, separator and
; numeric prefix length in $1/$2/$3. $4 is the full identifier length.
Function PolarisTakeVersionIdentifier
  System::Call 'shlwapi::StrSpnW(w r0, w "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz-") i.r4'
  StrCpy $1 $0 $4
  StrCpy $2 $0 1 $4
  IntOp $5 $4 + 1
  StrCpy $0 $0 "" $5
  System::Call 'shlwapi::StrSpnW(w r1, w "0123456789") i.r3'
FunctionEnd

; Parse $0 into a fixed-width numeric core, prerelease, and build in $R1/$R2/$R3.
; An empty core denotes an invalid or missing version.
Function PolarisParseVersion
  StrCpy $R1 ""
  StrCpy $R2 ""
  StrCpy $R3 ""
  StrCpy $6 0
  ${Do}
    ; A hyphen delimits the core; within prerelease/build it is an identifier character.
    System::Call 'shlwapi::StrSpnW(w r0, w "0123456789") i.r4'
    StrCpy $1 $0 $4
    StrCpy $2 $0 1 $4
    IntOp $5 $4 + 1
    StrCpy $0 $0 "" $5
    ${If} $4 = 0
    ${OrIf} $4 > 20
      Goto invalid
    ${EndIf}
    StrCpy $5 $1 1
    ${If} $4 > 1
    ${AndIf} $5 == "0"
      Goto invalid
    ${EndIf}
    ${If} $4 = 20
      System::Call 'kernel32::CompareStringOrdinal(w r1, i -1, w "18446744073709551615", i -1, i 0) i.r5'
      ${IfThen} $5 = 3 ${|} Goto invalid ${|}
    ${EndIf}
    IntOp $5 20 - $4
    StrCpy $5 "00000000000000000000" $5
    StrCpy $R1 "$R1$5$1"
    IntOp $6 $6 + 1
    ${IfThen} $6 = 3 ${|} ${ExitDo} ${|}
    ${IfThen} $2 != "." ${|} Goto invalid ${|}
  ${Loop}

  ${If} $2 == "-"
    StrCpy $R2 $0
    ${Do}
      Call PolarisTakeVersionIdentifier
      ${IfThen} $4 = 0 ${|} Goto invalid ${|}
      StrCpy $5 $1 1
      ${If} $3 = $4
      ${AndIf} $4 > 1
      ${AndIf} $5 == "0"
        Goto invalid
      ${EndIf}
    ${LoopWhile} $2 == "."
    ${If} $2 == "+"
      StrLen $4 $R2
      StrLen $5 $0
      IntOp $4 $4 - $5
      IntOp $4 $4 - 1
      StrCpy $R2 $R2 $4
    ${EndIf}
  ${EndIf}
  ${If} $2 == "+"
    StrCpy $R3 $0
    ${Do}
      Call PolarisTakeVersionIdentifier
      ${IfThen} $4 = 0 ${|} Goto invalid ${|}
    ${LoopWhile} $2 == "."
  ${EndIf}
  ${IfThen} $2 == "" ${|} Return ${|}
invalid:
  StrCpy $R1 ""
FunctionEnd

!macro PolarisCompareOrdinal left right
  System::Call 'kernel32::CompareStringOrdinal(w ${left}, i -1, w ${right}, i -1, i 0) i.r5'
  ${If} $5 < 1
    SetErrorLevel 1
    Abort "Could not compare installer versions."
  ${EndIf}
  IntOp $VersionOrder $5 - 2
!macroend

; Compare two valid identifier lists in $7/$8. Keep the historical Rust
; semver total order, including build metadata and its leading-zero tie break.
Function PolarisCompareIdentifiers
  StrCpy $VersionOrder 0
  ${Do}
    ${If} $7 == ""
      ${IfThen} $8 != "" ${|} StrCpy $VersionOrder -1 ${|}
      Return
    ${ElseIf} $8 == ""
      StrCpy $VersionOrder 1
      Return
    ${EndIf}
    StrCpy $0 $7
    Call PolarisTakeVersionIdentifier
    StrCpy $7 $0
    StrCpy $R7 $1
    StrCpy $R8 $3
    StrCpy $9 $4
    StrCpy $0 $8
    Call PolarisTakeVersionIdentifier
    StrCpy $8 $0
    ${If} $R8 = $9
      ${IfThen} $3 != $4 ${|} StrCpy $VersionOrder -1 ${|}
    ${ElseIf} $3 = $4
      StrCpy $VersionOrder 1
    ${EndIf}
    ${IfThen} $VersionOrder != 0 ${|} Return ${|}
    ${If} $3 = $4
      ; Compare numeric identifiers by significant length then ordinal text.
      System::Call 'shlwapi::StrSpnW(w R7, w "0") i.r5'
      System::Call 'shlwapi::StrSpnW(w r1, w "0") i.r6'
      StrCpy $R7 $R7 "" $5
      StrCpy $1 $1 "" $6
      IntOp $0 $9 - $5
      IntOp $2 $4 - $6
      ${If} $0 != $2
        StrCpy $VersionOrder 1
        ${IfThen} $0 < $2 ${|} StrCpy $VersionOrder -1 ${|}
        Return
      ${EndIf}
    ${EndIf}
    ${If} $R7 != ""
      !insertmacro PolarisCompareOrdinal R7 r1
      ${IfThen} $VersionOrder != 0 ${|} Return ${|}
    ${EndIf}
    ${If} $3 = $4
    ${AndIf} $9 != $4
      StrCpy $VersionOrder 1
      ${IfThen} $9 < $4 ${|} StrCpy $VersionOrder -1 ${|}
      Return
    ${EndIf}
  ${Loop}
FunctionEnd

; $0 is the installed version. A valid installer sorts ahead of unknown legacy
; DisplayVersion values, as it did before this installer owned the comparison.
Function PolarisCompareInstalledVersion
  Call PolarisParseVersion
  StrCpy $R4 $R1
  StrCpy $R5 $R2
  StrCpy $R6 $R3
  StrCpy $0 "${VERSION}"
  Call PolarisParseVersion
  ${If} $R1 == ""
    SetErrorLevel 1
    Abort "Invalid installer version: ${VERSION}"
  ${EndIf}
  StrCpy $VersionOrder 1
  ${IfThen} $R4 == "" ${|} Return ${|}
  !insertmacro PolarisCompareOrdinal R1 R4
  ${IfThen} $VersionOrder != 0 ${|} Return ${|}
  ${If} $R2 == ""
    ${IfThen} $R5 != "" ${|} StrCpy $VersionOrder 1 ${|}
  ${ElseIf} $R5 == ""
    StrCpy $VersionOrder -1
  ${Else}
    StrCpy $7 $R2
    StrCpy $8 $R5
    Call PolarisCompareIdentifiers
  ${EndIf}
  ${IfThen} $VersionOrder != 0 ${|} Return ${|}
  StrCpy $7 $R3
  StrCpy $8 $R6
  Call PolarisCompareIdentifiers
FunctionEnd
