; Sidelight's Windows installer: `makensis -DAPPVERSION=<version> installer.nsi` beside Sidelight.exe,
; sidelight-tailnet.exe, THIRD_PARTY_LICENSES.txt and icon.ico (the Makefile's `windows NSIS=1`). The folder,
; the shortcuts and the uninstall entry keep their names from version to version, so a new installer updates the copy
; there.
; Sidelight's own update runs it as `/S /UPDATE /D=<folder>`: it waits for Sidelight to quit, swaps the files
; (putting the old ones back if anything fails) and opens Sidelight again. Any other install while Sidelight runs
; (by hand, /S, winget) asks it to quit, which it does once nothing it's sending to a device is under way, swaps the
; files the same way and opens it again in the tray. A file that can't be written fails the install.
; The uninstaller asks a running Sidelight to quit too, and removes nothing until its program has gone.

!ifndef APPVERSION
    !error "Give the version: makensis -DAPPVERSION=<version>"
!endif

!define NAME "Sidelight"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${NAME}"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define START_MENU "$SMPROGRAMS\${NAME}"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

Var Updating
Var WasRunning
Var Failed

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

; Windows' firewall: a phone added with a code connects in (phone_code.rs has the port), and devices answer a search.
; From the home network only. The names are the installer's own, so a rule made by Windows' question, or by hand, is never
; touched; and a rule that can't be made stops nothing.
!macro ClearFirewall
    nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="${NAME}: add an iPhone or iPad"'
    Pop $1
    nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="${NAME}: find devices"'
    Pop $1
!macroend
!macro AllowIn what ports
    nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="${NAME}: ${what}" dir=in action=allow program="$INSTDIR\${NAME}.exe" ${ports} remoteip=localsubnet profile=any'
    Pop $1
    ${If} $1 != 0
        DetailPrint "Windows' firewall wasn't told about Sidelight ($1). It may ask."
    ${EndIf}
!macroend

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

; Whether Sidelight holds its one-at-a-time lock (1 or 0).
!macro Running result
    System::Call 'kernel32::OpenMutexW(i 0x00100000, i 0, w "${NAME}") i .s'
    Pop ${result}
    ${If} ${result} <> 0
        System::Call 'kernel32::CloseHandle(i ${result})'
        StrCpy ${result} 1
    ${EndIf}
!macroend

; A plain install while Sidelight runs: the new copy asks the one running to quit, and this waits for it to go.
; Copies before 1.2.0 can't be asked, and are never ended by force: the person quits it, or the install stops with
; nothing changed (exit code 2). The uninstaller (`un` is "un.") does the same, asking with the copy installed.
!macro CloseRunning un what
Function ${un}CloseRunning
    !insertmacro Running $WasRunning
    ${If} $WasRunning <> 1
        Return
    ${EndIf}
  ask:
    DetailPrint "Closing Sidelight..."
    StrCpy $0 2
    ClearErrors
    !if "${un}" == ""
        SetOutPath "$PLUGINSDIR"
        File "${NAME}.exe"
        ExecWait '"$PLUGINSDIR\${NAME}.exe" --quit-running' $0
    !else
        ExecWait '"$INSTDIR\${NAME}.exe" --quit-running' $0
    !endif
    ${If} ${Errors}
        StrCpy $0 2
    ${EndIf}
    !if "${un}" == ""
        Delete "$PLUGINSDIR\${NAME}.exe"
    !endif
    ${If} $0 <> 0
        !insertmacro Running $1
        ${If} $1 = 0
            Return
        ${EndIf}
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Sidelight is running. Quit it from its icon in the taskbar's corner, then choose Retry." /SD IDCANCEL IDRETRY ask
        Abort "Sidelight is running, so nothing was changed. Quit it from its icon in the taskbar's corner, then run this again."
    ${EndIf}
    ; It may be finishing an install on a device: wait for that (up to two hours), then for it to go.
    StrCpy $2 0
    ${Do}
        !insertmacro Running $1
        ${If} $1 = 0
            Return
        ${EndIf}
        ${If} $2 = 25
            DetailPrint "Sidelight is finishing what it's sending to a device. The ${what} carries on once it's done."
        ${EndIf}
        Sleep 200
        IntOp $2 $2 + 1
    ${LoopUntil} $2 >= 36000
    Abort "Sidelight didn't quit, so nothing was changed. Quit it from its icon in the taskbar's corner, then run this again."
FunctionEnd
!macroend
!insertmacro CloseRunning "" "install"
!insertmacro CloseRunning "un." "uninstall"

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
    InitPluginsDir
    StrCpy $WasRunning 0
    StrCpy $Failed 0
    ${If} $Updating != 1
        Call CloseRunning
    ${EndIf}
    SetOutPath "$INSTDIR"
    SetOverwrite try
    ${If} $Updating == 1
    ${OrIf} $WasRunning == 1
        ; The old files are moved aside first (Windows lets a program still closing be renamed), so the new ones
        ; can always be written. Leftovers from an earlier update go first; if they can't, nothing is changed.
        Delete "$INSTDIR\${NAME}.exe.old"
        Delete "$INSTDIR\sidelight-tailnet.exe.old"
        ${If} ${FileExists} "$INSTDIR\${NAME}.exe.old"
        ${OrIf} ${FileExists} "$INSTDIR\sidelight-tailnet.exe.old"
            StrCpy $Failed 1
            Goto reopen
        ${EndIf}
        Rename "$INSTDIR\${NAME}.exe" "$INSTDIR\${NAME}.exe.old"
        Rename "$INSTDIR\sidelight-tailnet.exe" "$INSTDIR\sidelight-tailnet.exe.old"
    ${EndIf}
    ClearErrors
    File "${NAME}.exe" "sidelight-tailnet.exe"
    ${If} ${Errors}
    ${AndIf} $Updating != 1
    ${AndIf} $WasRunning != 1
        Abort "Sidelight's files couldn't be written: is a copy of it running for someone else on this computer?"
    ${EndIf}
    ${If} $Updating == 1
    ${OrIf} $WasRunning == 1
        ${If} ${Errors}
        ${OrIfNot} ${FileExists} "$INSTDIR\${NAME}.exe"
        ${OrIfNot} ${FileExists} "$INSTDIR\sidelight-tailnet.exe"
            Call PutBack
            StrCpy $Failed 1
            Goto reopen
        ${EndIf}
        ; Still held, they go at Sidelight's next start.
        Delete "$INSTDIR\${NAME}.exe.old"
        Delete "$INSTDIR\sidelight-tailnet.exe.old"
    ${EndIf}
    ; The licences of everything built in (a text file, so it's never one the update has to move aside).
    File "THIRD_PARTY_LICENSES.txt"
    WriteUninstaller "$INSTDIR\Uninstall.exe"

    !insertmacro ClearFirewall
    !insertmacro AllowIn "add an iPhone or iPad" "protocol=TCP localport=27627"
    !insertmacro AllowIn "find devices" "protocol=UDP localport=5353"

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
    ${ElseIf} $WasRunning == 1
        ; Back in the tray, through a shortcut, as Explorer passes no arguments. The shortcut sits beside the program,
        ; where the person can read it ($PLUGINSDIR is for administrators only when the installer is), and goes once
        ; Sidelight has started (at most 20 s), as Explorer reads it after Exec returns.
        CreateShortcut "$INSTDIR\${NAME} reopening.lnk" "$INSTDIR\${NAME}.exe" "--tray"
        Exec '"$WINDIR\explorer.exe" "$INSTDIR\${NAME} reopening.lnk"'
        StrCpy $2 0
        ${Do}
            Sleep 200
            !insertmacro Running $1
            IntOp $2 $2 + 1
            ${If} $2 >= 100
                ${Break}
            ${EndIf}
        ${LoopUntil} $1 = 1
        Delete "$INSTDIR\${NAME} reopening.lnk"
    ${EndIf}
    ${If} $Failed == 1
    ${AndIf} $Updating != 1
        Abort "Sidelight couldn't be replaced, so the copy there is unchanged. Restart the computer, then run this again."
    ${EndIf}
SectionEnd

; A program removed, given 10 s to close. One still held (someone else on this computer runs it) stops the uninstall,
; which stays in Apps to be run again.
!macro RemoveProgram file
    StrCpy $2 0
    ${Do}
        Delete "$INSTDIR\${file}"
        ${IfNot} ${FileExists} "$INSTDIR\${file}"
            ${Break}
        ${EndIf}
        Sleep 200
        IntOp $2 $2 + 1
    ${LoopUntil} $2 >= 50
    ${If} ${FileExists} "$INSTDIR\${file}"
        Abort "Sidelight couldn't be removed: is a copy of it running for someone else on this computer?"
    ${EndIf}
!macroend

Section "Uninstall"
    Call un.CloseRunning
    !insertmacro RemoveProgram "${NAME}.exe"
    !insertmacro RemoveProgram "sidelight-tailnet.exe"
    Delete "$INSTDIR\${NAME}.exe.old"
    Delete "$INSTDIR\sidelight-tailnet.exe.old"
    !insertmacro ClearFirewall
    ; Its start at login, unless that starts another copy (the portable one).
    ReadRegStr $0 HKCU "${RUN_KEY}" "${NAME}"
    StrLen $1 '"$INSTDIR\${NAME}.exe"'
    StrCpy $0 $0 $1
    ${If} $0 == '"$INSTDIR\${NAME}.exe"'
        DeleteRegValue HKCU "${RUN_KEY}" "${NAME}"
        ; The apps it kept working stay on their lists: the next copy started puts it back (startup.rs).
        FileOpen $1 "$APPDATA\${NAME}\startup-taken-away" w
        FileClose $1
    ${EndIf}
    Delete "$DESKTOP\${NAME}.lnk"
    Delete "${START_MENU}\${NAME}.lnk"
    RMDir "${START_MENU}"
    Delete "$INSTDIR\Uninstall.exe"
    Delete "$INSTDIR\THIRD_PARTY_LICENSES.txt"
    Delete "$INSTDIR\${NAME} reopening.lnk"
    RMDir "$INSTDIR"
    DeleteRegKey HKLM "${UNINSTALL_KEY}"
SectionEnd
