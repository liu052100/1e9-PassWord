; Tauri NSIS hooks for 1e9-PassWord. No PowerShell: each PowerShell run cost 2-4 seconds.
; Before files are written, NSIS itself moves pw.exe aside; after, the new pw.exe finishes the install
; (`pw installer finish`): it checks its version, replaces the old agent, registers autostart, the browser
; native host and PATH, then starts the agent. Before uninstall, `pw installer remove` undoes that.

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
  ; Close the desktop app (or let the user cancel) before pw.exe is moved,
  ; so cancelling here changes nothing. Tauri's own check after this finds nothing.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ; Copies left by earlier updates; ones still in use (e.g. by pw mcp) stay until next time.
  Delete "$INSTDIR\pw.exe.old-*"
  ; Move pw.exe aside instead of stopping the agent first: pw mcp, the browser native host and the
  ; CLI restart a missing agent from pw.exe within a second and would lock it again before it is
  ; replaced. A running exe can be renamed; once moved, restarts fail until the new pw.exe exists.
  ${If} ${FileExists} "$INSTDIR\pw.exe"
    Push $0
    System::Call 'kernel32::GetTickCount() i .r0'
    ClearErrors
    Rename "$INSTDIR\pw.exe" "$INSTDIR\pw.exe.old-$0"
    Pop $0
    ${If} ${Errors}
      MessageBox MB_ICONSTOP|MB_OK "pw.exe cannot be replaced. Close programs using pw (AI tools with the pw MCP server, terminals running pw), then run the installer again." /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro PwInstaller "finish --expect-version ${VERSION}"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} ${FileExists} "$INSTDIR\pw.exe"
    !insertmacro PwInstaller remove
  ${EndIf}
!macroend
