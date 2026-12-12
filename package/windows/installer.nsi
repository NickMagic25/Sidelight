; Sidelight's Windows installer: `makensis -DAPPVERSION=<version> installer.nsi` beside Sidelight.exe,
; sidelight-tailnet.exe and icon.ico (the Makefile's `windows NSIS=1`). The folder, the shortcuts and the
; uninstall entry keep their names from version to version, so a new installer updates the copy there.
; Sidelight's own update runs it as `/S /UPDATE /D=<folder>`: it waits for Sidelight to quit, swaps the files
; (putting the old ones back if anything fails) and opens Sidelight again.

!ifndef APPVERSION
    !error "Give the version: makensis -DAPPVERSION=<version>"
!endif

!define NAME "Sidelight"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${NAME}"
!define START_MENU "$SMPROGRAMS\${NAME}"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

Var Updating

Name "${NAME}"
BrandingText "${NAME} Setup"
OutFile "installer.exe"
RequestExecutionLevel admin
InstallDir "$PROGRAMFILES64\${NAME}"
InstallDirRegKey HKLM "${UNINSTALL_KEY}" "InstallLocation"

!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_WELCOME
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH
!insertmacro MUI_LANGUAGE "English"

; The file's details: code signing needs the product name and version on the installer too.
VIProductVersion "${APPVERSION}.0"
VIFileVersion "${APPVERSION}.0"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "${NAME}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${APPVERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${APPVERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "${NAME} installer"

Function .onInit
    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "/UPDATE" $1
    ${IfNot} ${Errors}
        StrCpy $Updating 1
        ; Sidelight quits once this has started: wait (at most 30 s) until its one-at-a-time lock has gone.
        StrCpy $2 0
        ${Do}
            System::Call 'kernel32::OpenMutexW(i 0x00100000, i 0, w "${NAME}") i .r1'
            ${If} $1 = 0
                ${Break}
            ${EndIf}
            System::Call 'kernel32::CloseHandle(i r1)'
            Sleep 200
            IntOp $2 $2 + 1
        ${LoopUntil} $2 >= 150
    ${EndIf}
FunctionEnd

; An update that failed: the old files back where they were.
Function PutBack
    ${If} ${FileExists} "$INSTDIR\${NAME}.exe.old"
        Delete "$INSTDIR\${NAME}.exe"
        Rename "$INSTDIR\${NAME}.exe.old" "$INSTDIR\${NAME}.exe"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\sidelight-tailnet.exe.old"
        Delete "$INSTDIR\sidelight-tailnet.exe"
        Rename "$INSTDIR\sidelight-tailnet.exe.old" "$INSTDIR\sidelight-tailnet.exe"
    ${EndIf}
FunctionEnd

Section "${NAME}"
    SetOutPath "$INSTDIR"
    ${If} $Updating == 1
        ; The old files are moved aside first (Windows lets a program still closing be renamed), so the new ones
        ; can always be written. Leftovers from an earlier update go first; if they can't, nothing is changed.
        Delete "$INSTDIR\${NAME}.exe.old"
        Delete "$INSTDIR\sidelight-tailnet.exe.old"
        ${If} ${FileExists} "$INSTDIR\${NAME}.exe.old"
        ${OrIf} ${FileExists} "$INSTDIR\sidelight-tailnet.exe.old"
            Goto reopen
        ${EndIf}
        Rename "$INSTDIR\${NAME}.exe" "$INSTDIR\${NAME}.exe.old"
        Rename "$INSTDIR\sidelight-tailnet.exe" "$INSTDIR\sidelight-tailnet.exe.old"
        SetOverwrite try
    ${EndIf}
    ClearErrors
    File "${NAME}.exe" "sidelight-tailnet.exe"
    ${If} $Updating == 1
        ${If} ${Errors}
        ${OrIfNot} ${FileExists} "$INSTDIR\${NAME}.exe"
        ${OrIfNot} ${FileExists} "$INSTDIR\sidelight-tailnet.exe"
            Call PutBack
            Goto reopen
        ${EndIf}
        ; Still held, they go at Sidelight's next start.
        Delete "$INSTDIR\${NAME}.exe.old"
        Delete "$INSTDIR\sidelight-tailnet.exe.old"
    ${EndIf}
    WriteUninstaller "$INSTDIR\Uninstall.exe"

    CreateDirectory "${START_MENU}"
    CreateShortcut "${START_MENU}\${NAME}.lnk" "$INSTDIR\${NAME}.exe"
    CreateShortcut "$DESKTOP\${NAME}.lnk" "$INSTDIR\${NAME}.exe"

    ; Apps & features (the registry view NSIS uses by default, as every version has).
    WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayName" "${NAME}"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayVersion" "${APPVERSION}"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "Publisher" "Second Light"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKLM "${UNINSTALL_KEY}" "UninstallString" "$INSTDIR\Uninstall.exe"
    WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoRepair" 1

  reopen:
    ; As the person signed in, not as administrator: Explorer starts it.
    ${If} $Updating == 1
        Exec '"$WINDIR\explorer.exe" "$INSTDIR\${NAME}.exe"'
    ${EndIf}
SectionEnd

Section "Uninstall"
    Delete "$DESKTOP\${NAME}.lnk"
    Delete "${START_MENU}\${NAME}.lnk"
    RMDir "${START_MENU}"
    Delete "$INSTDIR\${NAME}.exe"
    Delete "$INSTDIR\sidelight-tailnet.exe"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
    DeleteRegKey HKLM "${UNINSTALL_KEY}"
SectionEnd
