; Built by scripts/setup-windows.sh.
; The setup runs `magicinput.exe install`, the same installer the app uses, so the result is the
; same as installing from the zip: %LOCALAPPDATA%\Programs\magicinput, a startup task, a firewall
; rule for private networks and a Start menu entry. Silent install: MagicInput-Setup.exe /S

Unicode true
!include "MUI2.nsh"
!include "x64.nsh"
!include "WinVer.nsh"

!ifdef SIGNER
  !uninstfinalize '"${SIGNER}" "%1"' = 0
!endif

!define APP "MagicInput"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\MagicInput"

Name "${APP}"
OutFile "${OUTFILE}"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
InstallDir "$LOCALAPPDATA\Programs\magicinput"
BrandingText "Bullfighter Studio"
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "CompanyName" "Bullfighter Studio"
VIAddVersionKey "FileDescription" "MagicInput Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright 2026 Bullfighter Studio. PolyForm Noncommercial 1.0.0."

!define MUI_ICON "..\..\assets\MagicInput.ico"
!define MUI_UNICON "..\..\assets\MagicInput.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "welcome.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "welcome.bmp"
!define MUI_ABORTWARNING

!define MUI_WELCOMEPAGE_TITLE "Welcome to MagicInput ${VERSION}"
!define MUI_WELCOMEPAGE_TEXT "Use one keyboard and mouse across your PC and Mac.$\r$\n$\r$\nSetup installs MagicInput for you, starts it now and each time you sign in, and allows it through the Windows firewall on private networks.$\r$\n$\r$\nIf MagicInput is already installed, it's updated and your settings are kept."
!define MUI_FINISHPAGE_TITLE "MagicInput is ready"
!define MUI_FINISHPAGE_TEXT "Open MagicInput on your Mac and this PC. Keep both on the same network.$\r$\n$\r$\nClick the link icon on your Mac, then enter its code on this PC. Already paired? Your settings are ready."
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Open MagicInput"
!define MUI_FINISHPAGE_RUN_FUNCTION OpenApp
!define MUI_FINISHPAGE_LINK "bullfighterstudio.com/magicinput"
!define MUI_FINISHPAGE_LINK_LOCATION "https://bullfighterstudio.com/magicinput"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  SetShellVarContext current
  ; Windows 10 on Arm can run this 32-bit wizard but cannot run the x64 payload.
  ${If} ${IsNativeAMD64}
  ${AndIf} ${AtLeastWin10}
    Return
  ${ElseIf} ${IsNativeARM64}
  ${AndIf} ${AtLeastWin11}
    Return
  ${EndIf}
  MessageBox MB_ICONSTOP "MagicInput needs Windows 10 or later on x64, or Windows 11 or later on Arm64." /SD IDOK
  Abort
FunctionEnd

Function un.onInit
  SetShellVarContext current
FunctionEnd

Section "MagicInput"
  InitPluginsDir
  SetOutPath "$PLUGINSDIR\app"
  File "${DIST}\magicinput.exe"
  File "${DIST}\magicinputw.exe"
  File "${DIST}\magicinput-app.exe"
  File "${DIST}\WebView2Loader.dll"

  DetailPrint "Installing MagicInput..."
  nsExec::ExecToLog '"$PLUGINSDIR\app\magicinput.exe" install'
  Pop $0
  StrCmp $0 "0" installed
    SetOutPath "$TEMP"
    SetDetailsView show
    MessageBox MB_ICONSTOP "MagicInput could not be installed (error $0). Close any open copies, then run Setup again. See Details for more information." /SD IDOK
    Abort
  installed:
  SetOutPath "$INSTDIR"

  WriteUninstaller "$INSTDIR\Uninstall MagicInput.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Bullfighter Studio"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\magicinput-app.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://bullfighterstudio.com/magicinput"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall MagicInput.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall MagicInput.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" 12000
  ; "Send with AirDrop" in Explorer's menu, for files and folders
  WriteRegStr HKCU "Software\Classes\*\shell\MagicInputAirDrop" "" "Send with AirDrop"
  WriteRegStr HKCU "Software\Classes\*\shell\MagicInputAirDrop" "Icon" "$INSTDIR\magicinput-app.exe"
  WriteRegStr HKCU "Software\Classes\*\shell\MagicInputAirDrop\command" "" '"$INSTDIR\magicinputw.exe" airdrop "%1"'
  WriteRegStr HKCU "Software\Classes\Directory\shell\MagicInputAirDrop" "" "Send with AirDrop"
  WriteRegStr HKCU "Software\Classes\Directory\shell\MagicInputAirDrop" "Icon" "$INSTDIR\magicinput-app.exe"
  WriteRegStr HKCU "Software\Classes\Directory\shell\MagicInputAirDrop\command" "" '"$INSTDIR\magicinputw.exe" airdrop "%1"'
SectionEnd

; Open the app as the signed-in user, not as administrator.
Function OpenApp
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\magicinput-app.exe"'
FunctionEnd

Section "Uninstall"
  nsExec::ExecToLog '"$INSTDIR\magicinput.exe" uninstall'
  nsExec::ExecToLog 'taskkill /f /im magicinput-app.exe'
  Sleep 500
  Delete "$INSTDIR\magicinput.exe"
  Delete "$INSTDIR\magicinputw.exe"
  Delete "$INSTDIR\magicinput-app.exe"
  Delete "$INSTDIR\WebView2Loader.dll"
  Delete "$INSTDIR\Uninstall MagicInput.exe"
  RMDir /r "$INSTDIR\magicinput-app.exe.WebView2"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\MagicInput.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "Software\Classes\*\shell\MagicInputAirDrop"
  DeleteRegKey HKCU "Software\Classes\Directory\shell\MagicInputAirDrop"
SectionEnd
