!include "MUI2.nsh"
!include "WinMessages.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "0.3.24"
!endif

!ifndef APP_TITLE
  !define APP_TITLE "Astmora"
!endif

!ifndef OUT_FILE
  !define OUT_FILE "..\..\..\..\dist\Astmora-${APP_VERSION}-x64-setup.exe"
!endif

Name "${APP_TITLE} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Astmora"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ICON "..\..\src-tauri\icons\icon.ico"
!define MUI_UNICON "..\..\src-tauri\icons\icon.ico"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\astmora-desktop.exe"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

Section "Astmora Desktop + Local Server + CLI" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"

  nsExec::ExecToLog 'schtasks /End /TN AstmoraServer-System'
  nsExec::ExecToLog 'taskkill /F /T /IM astmora-desktop.exe'
  nsExec::ExecToLog 'taskkill /F /T /IM astmora-server.exe'
  nsExec::ExecToLog 'taskkill /F /T /IM astmora.exe'
  Sleep 800

  File /oname=astmora-desktop.exe "..\..\src-tauri\target\x86_64-pc-windows-msvc\release\astmora-desktop-tauri.exe"
  File /oname=astmora-server.exe "..\..\..\..\server\target\x86_64-pc-windows-msvc\release\astmora-server.exe"
  File /oname=astmora.exe "..\..\..\..\dist\astmora.exe"
  File "wintun.dll"
  File "..\..\src-tauri\icons\icon.ico"

  CreateDirectory "$SMPROGRAMS\Astmora"
  CreateShortcut "$SMPROGRAMS\Astmora\Astmora.lnk" "$INSTDIR\astmora-desktop.exe" "" "$INSTDIR\icon.ico"
  CreateShortcut "$SMPROGRAMS\Astmora\Uninstall Astmora.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\Astmora.lnk" "$INSTDIR\astmora-desktop.exe" "" "$INSTDIR\icon.ico"

  WriteUninstaller "$INSTDIR\Uninstall.exe"

  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Astmora" "DisplayName" "${APP_TITLE}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Astmora" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Astmora" "Publisher" "Astmora"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Astmora" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Astmora" "DisplayIcon" "$INSTDIR\icon.ico"

  ; Register $INSTDIR in HKCU\Environment\Path (preserving REG_EXPAND_SZ and >1024-char PATH)
  ; so external AI tools (Codex, Claude Code, Grok, AGY, Cursor, PowerShell) can invoke `astmora` directly.
  System::Call 'Kernel32::SetEnvironmentVariable(t "ASTMORA_INSTDIR", t "$INSTDIR")'
  nsExec::ExecToLog "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command $\"$$d=($$env:ASTMORA_INSTDIR).Trim().TrimEnd([char]92); if($$d){ $$k=[Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment',$$true); if($$k){ $$raw=[string]$$k.GetValue('Path','',[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); $$parts=@($$raw -split ';' | Where-Object { $$_.Trim() -ne '' }); if(-not ($$parts | Where-Object { $$_.Trim().TrimEnd([char]92) -ieq $$d })){ $$k.SetValue('Path',(($$parts + $$d) -join ';'),[Microsoft.Win32.RegistryValueKind]::ExpandString) }; $$k.Close() } }$\""
  SendMessage ${HWND_BROADCAST} ${WM_WININICHANGE} 0 "STR:Environment" /TIMEOUT=5000

  ; If the SYSTEM Session-0 service task is installed, restart it before Desktop launches
  ; so astmora.exe keeps SYSTEM integrity across Lock Screen / UAC.
  nsExec::ExecToLog 'cmd /C schtasks /Query /TN AstmoraServer-System >nul 2>&1 && schtasks /Run /TN AstmoraServer-System'
SectionEnd

Section "Uninstall"
  nsExec::ExecToLog 'schtasks /End /TN AstmoraServer-System'
  nsExec::ExecToLog 'taskkill /F /T /IM astmora-desktop.exe'
  nsExec::ExecToLog 'taskkill /F /T /IM astmora-server.exe'
  nsExec::ExecToLog 'taskkill /F /T /IM astmora.exe'
  Sleep 800
  Delete "$DESKTOP\Astmora.lnk"
  Delete "$SMPROGRAMS\Astmora\Astmora.lnk"
  Delete "$SMPROGRAMS\Astmora\Uninstall Astmora.lnk"
  RMDir "$SMPROGRAMS\Astmora"
  Delete "$INSTDIR\astmora-desktop.exe"
  Delete "$INSTDIR\astmora-server.exe"
  Delete "$INSTDIR\astmora.exe"
  Delete "$INSTDIR\wintun.dll"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Astmora"

  ; Remove $INSTDIR from HKCU\Environment\Path cleanly on uninstall.
  System::Call 'Kernel32::SetEnvironmentVariable(t "ASTMORA_INSTDIR", t "$INSTDIR")'
  nsExec::ExecToLog "powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command $\"$$d=($$env:ASTMORA_INSTDIR).Trim().TrimEnd([char]92); if($$d){ $$k=[Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment',$$true); if($$k){ $$raw=[string]$$k.GetValue('Path','',[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); $$parts=@($$raw -split ';' | Where-Object { $$_.Trim() -ne '' -and $$_.Trim().TrimEnd([char]92) -ine $$d }); $$k.SetValue('Path',($$parts -join ';'),[Microsoft.Win32.RegistryValueKind]::ExpandString); $$k.Close() } }$\""
  SendMessage ${HWND_BROADCAST} ${WM_WININICHANGE} 0 "STR:Environment" /TIMEOUT=5000
SectionEnd
