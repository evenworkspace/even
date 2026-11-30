; NSIS installer hooks for Even.
;
; Kill any running Even (app.exe) BEFORE install and BEFORE uninstall. Without
; this, upgrading while Even is running leaves the old copy's files locked, so
; the installer's "uninstall previous version" step FAILS. Users who then proceed
; end up with a half-removed old install running alongside the new one — two
; instances that fight over the bridge port and the WebView2 user-data lock,
; which froze modals and broke the finder + terminal on Windows.
;
; /F force, /IM by image name, /T also kills child processes (the WebView2 hosts).
; Errors are ignored (nothing to kill on a clean first install).

!macro NSIS_HOOK_PREINSTALL
  nsExec::Exec 'taskkill /F /IM app.exe /T'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'taskkill /F /IM app.exe /T'
  Pop $0
!macroend
