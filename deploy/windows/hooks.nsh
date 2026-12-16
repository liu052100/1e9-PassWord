; Tauri NSIS hooks for 1e9-PassWord. No PowerShell: each PowerShell run cost 2-4 seconds.
; Before Tauri writes its files, the hook swaps pw.exe itself: the old one is moved aside and the new one
; written in the same step. After install, the new pw.exe finishes (`pw installer finish`): it checks its
; version, replaces the old agent and browser native hosts, registers autostart, the native host and PATH,
; then starts the agent. Before uninstall, `pw installer remove` undoes that.
;
; pw.exe is not a Tauri resource (see release-windows.json); this hook installs it and removes it on uninstall.

!define PW_EXE_SOURCE "${__FILEDIR__}\..\..\target\release\pw.exe"

!macro PwInstaller Step
  nsExec::ExecToStack '"$INSTDIR\pw.exe" installer ${Step}'
  Pop $0
  Pop $1
  ${If} $1 != ""
    DetailPrint "$1"
  ${EndIf}
  ${If} $0 != 0
    MessageBox MB_ICONSTOP|MB_OK "1e9-PassWord setup step failed ($0) $1" /SD IDOK
    Abort
  ${EndIf}
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Close the desktop app (or let the user cancel) before pw.exe is touched,
  ; so cancelling here changes nothing. Tauri's own check after this finds nothing.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ; Copies left by earlier updates; ones still in use (e.g. by pw mcp) stay until next time.
  Delete "$INSTDIR\pw.exe.old-*"
  ; Move pw.exe aside instead of stopping the agent first: pw mcp, the browser native host and the
  ; CLI restart a missing agent from pw.exe within a second and would lock it again before it is
  ; replaced. A running exe can be renamed. The new pw.exe is written right after, so an install
  ; that stops later still leaves a working pw.exe.
  Push $0
  StrCpy $0 ""
  ${If} ${FileExists} "$INSTDIR\pw.exe"
    System::Call 'kernel32::GetTickCount() i .r0'
    ClearErrors
    Rename "$INSTDIR\pw.exe" "$INSTDIR\pw.exe.old-$0"
    ${If} ${Errors}
      Pop $0
      MessageBox MB_ICONSTOP|MB_OK "pw.exe cannot be replaced. Close programs using pw (AI tools with the pw MCP server, terminals running pw), then run the installer again." /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
  SetOverwrite try
  ClearErrors
  File "/oname=$INSTDIR\pw.exe" "${PW_EXE_SOURCE}"
  SetOverwrite on
  ${If} ${Errors}
    ${If} $0 != ""
      Rename "$INSTDIR\pw.exe.old-$0" "$INSTDIR\pw.exe"
    ${EndIf}
    Pop $0
    MessageBox MB_ICONSTOP|MB_OK "pw.exe could not be written to $INSTDIR. Check free disk space, then run the installer again." /SD IDOK
    Abort
  ${EndIf}
  Pop $0
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro PwInstaller "finish --expect-version ${VERSION}"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Same order as install: the desktop app must be closed (or the user cancels) before anything is undone.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ${If} ${FileExists} "$INSTDIR\pw.exe"
    !insertmacro PwInstaller remove
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; pw.exe is installed by the hook above, so Tauri does not delete it.
  Delete /REBOOTOK "$INSTDIR\pw.exe"
  Delete "$INSTDIR\pw.exe.old-*"
  RMDir "$INSTDIR"
!macroend
