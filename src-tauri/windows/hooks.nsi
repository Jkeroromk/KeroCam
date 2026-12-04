; KillCam was renamed KeroCam in 2.2. Copies installed before that live under
; the old product name: their own folder, Start menu entry, uninstall entry and
; startup entry. Remove that copy when KeroCam goes in, so updating doesn't
; leave two apps behind.
;
; 2.3.1: the 2.2 version of this hook left a KillCam 1.3 in place on a PC
; where it had been installed to a custom folder on D: and was running (started
; from its startup entry). Folder, exe, startup entry and desktop shortcut all
; survived, so the old app kept opening as "KillCam". Now the old app is closed
; first, whatever the old uninstaller leaves is deleted file by file, and the
; old shortcuts, registry key and uninstall entry go too.
;
; Settings and the library index are not touched: they live under the app
; identifier (%APPDATA%\com.jkeroro.killcam), which stays the same, and the
; recordings folder is wherever the user picked. The old uninstaller only
; deletes app data when its checkbox is ticked, and /S never shows it.
; Only the old app's own files are deleted by name, never the whole folder,
; so a custom install folder that holds anything else keeps it.

Var KeroOldDir

!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $KeroOldDir HKCU "Software\Jkeroro\KillCam" ""
  ${If} $KeroOldDir == ""
    StrCpy $KeroOldDir "$LOCALAPPDATA\KillCam"
  ${EndIf}
  ${If} $KeroOldDir != $INSTDIR
    ; a running old app holds its exe open, and its uninstaller gives up
    nsExec::Exec 'taskkill /F /IM killcam.exe'
    Pop $0
    Sleep 800
    ${If} ${FileExists} "$KeroOldDir\uninstall.exe"
      DetailPrint "Removing the old KillCam install from $KeroOldDir"
      ExecWait '"$KeroOldDir\uninstall.exe" /S _?=$KeroOldDir'
    ${EndIf}
    ; whatever the old uninstaller left behind
    Delete "$KeroOldDir\killcam.exe"
    Delete "$KeroOldDir\ffmpeg.exe"
    Delete "$KeroOldDir\uninstall.exe"
    RMDir "$KeroOldDir"
  ${EndIf}
  ${IfNot} ${FileExists} "$KeroOldDir\killcam.exe"
    DeleteRegKey HKCU "Software\Jkeroro\KillCam"
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\KillCam"
  ${EndIf}
  Delete "$DESKTOP\KillCam.lnk"
  Delete "$SMPROGRAMS\KillCam.lnk"
  Delete "$SMPROGRAMS\KillCam\KillCam.lnk"
  RMDir "$SMPROGRAMS\KillCam"
  ; KeroCam writes its own startup entry on first launch if the setting is on
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "KillCam"
!macroend
