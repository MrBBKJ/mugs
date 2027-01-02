; Mugs in PATH, and ssh:// and rdp:// links (crates/app/src/launch.rs). Included before the
; template's own variables and languages: everything stays inside the macros.

; "1": add $INSTDIR to PATH, "0": take it out. Through PowerShell, not NSIS: its strings end at
; 1024 characters, and a longer PATH read and written back would be lost. Any error writes
; nothing. The folder goes in through the environment, so no character of it is code.
!macro MugsPath ADD
  StrCpy $0 "0"
  ${If} $MultiUser.InstallMode == "AllUsers"
    StrCpy $0 "1"
  ${EndIf}
  System::Call 'kernel32::SetEnvironmentVariable(t "MUGS_DIR", t "$INSTDIR")'
  System::Call 'kernel32::SetEnvironmentVariable(t "MUGS_ALL", t "$0")'
  System::Call 'kernel32::SetEnvironmentVariable(t "MUGS_ADD", t "${ADD}")'
  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "$$ErrorActionPreference = 'Stop'; $$k = if ($$env:MUGS_ALL -eq '1') { [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey('SYSTEM\CurrentControlSet\Control\Session Manager\Environment', $$true) } else { [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $$true) }; $$p = [string]$$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames'); $$l = @($$p -split ';' | Where-Object { $$_ -ne '' -and $$_.TrimEnd('\') -ne $$env:MUGS_DIR }); if ($$env:MUGS_ADD -eq '1') { $$l += $$env:MUGS_DIR }; $$n = $$l -join ';'; if ($$n -ne $$p.TrimEnd(';')) { $$k.SetValue('Path', $$n, 'ExpandString') }"`
  Pop $0
  SendMessage ${HWND_BROADCAST} ${WM_WININICHANGE} 0 "STR:Environment" /TIMEOUT=5000
!macroend

; For all users only a folder under Program Files goes on the machine's PATH: anywhere else
; others may be able to write. The full path, so ".." does not pass.
!macro MugsAddPath
  GetFullPathName $1 "$INSTDIR"
  StrLen $0 "$PROGRAMFILES64\"
  StrCpy $2 "$1\" $0
  StrLen $0 "$PROGRAMFILES32\"
  StrCpy $3 "$1\" $0
  ${If} $MultiUser.InstallMode != "AllUsers"
  ${OrIf} $2 == "$PROGRAMFILES64\"
  ${OrIf} $3 == "$PROGRAMFILES32\"
    !insertmacro MugsPath "1"
  ${EndIf}
!macroend

; A scheme another program opens is taken over only after a Yes; silent and passive installs
; keep it. The user's entry wins over the machine's; HKCR has both.
!macro MugsScheme SCHEME
  StrCpy $1 '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
  ReadRegStr $0 HKCU "Software\Classes\${SCHEME}\shell\open\command" ""
  ${If} $0 == ""
    ReadRegStr $0 HKCR "${SCHEME}\shell\open\command" ""
  ${EndIf}
  StrCpy $2 "1"
  ${If} $0 != ""
  ${AndIf} $0 != $1
    StrCpy $2 "0"
    ${IfNot} ${Silent}
    ${AndIf} $PassiveMode != 1
    ${AndIf} $UpdateMode != 1
      StrCpy $3 "Links ${SCHEME}:// are opened by another program:$\n$0$\n$\nOpen them with Mugs instead?"
      ${If} $LANGUAGE == 1045
        StrCpy $3 "Linki ${SCHEME}:// otwiera inny program:$\n$0$\n$\nCzy otwierać je programem Mugs?"
      ${EndIf}
      MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "$3" /SD IDNO IDNO +2
      StrCpy $2 "1"
      ; The user's own entry would still win over a machine-wide one.
      ${If} $2 == "1"
      ${AndIf} $MultiUser.InstallMode == "AllUsers"
        DeleteRegKey HKCU "Software\Classes\${SCHEME}"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} $2 == "1"
    DeleteRegKey SHCTX "Software\Classes\${SCHEME}"
    WriteRegStr SHCTX "Software\Classes\${SCHEME}" "" "URL:${SCHEME}"
    WriteRegStr SHCTX "Software\Classes\${SCHEME}" "URL Protocol" ""
    WriteRegStr SHCTX "Software\Classes\${SCHEME}\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
    WriteRegStr SHCTX "Software\Classes\${SCHEME}\shell\open\command" "" $1
  ${EndIf}
!macroend

; Only an entry that starts this Mugs.
!macro MugsForgetScheme SCHEME
  ReadRegStr $0 SHCTX "Software\Classes\${SCHEME}\shell\open\command" ""
  ${If} $0 == '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
    DeleteRegKey SHCTX "Software\Classes\${SCHEME}"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro MugsAddPath
  !insertmacro MugsScheme "ssh"
  !insertmacro MugsScheme "rdp"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

; Before the files go, and not on an update, which keeps what the user chose.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode != 1
    !insertmacro MugsForgetScheme "ssh"
    !insertmacro MugsForgetScheme "rdp"
    !insertmacro MugsPath "0"
    System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  ${EndIf}
!macroend
