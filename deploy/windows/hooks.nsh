!define PW_INTEGRATION "${__FILEDIR__}\integration.ps1"

!macro PwIntegration Mode Extra
  InitPluginsDir
  File /oname=$PLUGINSDIR\pw-integration.ps1 "${PW_INTEGRATION}"
  nsExec::ExecToStack '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -WindowStyle Hidden -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\pw-integration.ps1" -Mode ${Mode} -Directory "$INSTDIR" ${Extra}'
  Pop $0
  Pop $1
  ${If} $1 != ""
    DetailPrint "$1"
  ${EndIf}
  ${If} $0 != 0
    MessageBox MB_ICONSTOP|MB_OK "1e9-PassWord ${Mode} failed ($0) $1" /SD IDOK
    Abort
  ${EndIf}
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Close the desktop app (or let the user cancel) before Prepare moves pw.exe aside,
  ; so cancelling here never leaves the install without pw.exe. Tauri's own check after this finds nothing.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  !insertmacro PwIntegration Prepare ""
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Verify the installed pw.exe is this version instead of leaving a half-updated install.
  !insertmacro PwIntegration Install "-Version ${VERSION}"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro PwIntegration Remove ""
!macroend
