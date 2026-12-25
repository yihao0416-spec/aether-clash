; Aether Clash Windows NSIS Installer
; Per-user installation under %LOCALAPPDATA%\Programs\Aether Clash (no UAC needed,
; keeps the install directory writable for in-app one-click self-updates).

Unicode True
SetCompressor /SOLID lzma
RequestExecutionLevel user

!include "MUI2.nsh"
!include "FileFunc.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "0.1.2"
!endif
!ifndef VI_VERSION
  !define VI_VERSION "0.1.2.0"
!endif
!ifndef STAGE_DIR
  !error "STAGE_DIR must be defined"
!endif
!ifndef ICON_FILE
  !error "ICON_FILE must be defined"
!endif
!ifndef OUT_FILE
  !error "OUT_FILE must be defined"
!endif

!define APP_NAME "Aether Clash"
!define APP_EXE "AetherClash.exe"
!define APP_SERVICE_EXE "aether-service.exe"
!define APP_PUBLISHER "Aether Clash Contributors"
!define APP_URL "https://github.com/yihao0416-spec/aether-clash"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\AetherClash"
!define INSTALL_REG_KEY "Software\AetherClash"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Aether Clash"
InstallDirRegKey HKCU "${INSTALL_REG_KEY}" "InstallDir"
BrandingText "${APP_NAME} ${APP_VERSION}"

VIProductVersion "${VI_VERSION}"
VIAddVersionKey /LANG=2052 "ProductName" "${APP_NAME}"
VIAddVersionKey /LANG=2052 "FileDescription" "${APP_NAME} 安装程序"
VIAddVersionKey /LANG=2052 "FileVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "GPL-3.0"

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"

; Installer pages
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES

!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "$(LAUNCH_APP)"
!insertmacro MUI_PAGE_FINISH

; Uninstaller pages
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

; Languages (SimpChinese primary)
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

LangString SEC_MAIN_TITLE ${LANG_SIMPCHINESE} "${APP_NAME} 主程序（必选）"
LangString SEC_MAIN_TITLE ${LANG_ENGLISH} "${APP_NAME} Application (Required)"
LangString SEC_MAIN_DESC ${LANG_SIMPCHINESE} "安装 ${APP_NAME} 客户端、后台服务与内置 mihomo 内核。"
LangString SEC_MAIN_DESC ${LANG_ENGLISH} "Install ${APP_NAME}, helper service, and bundled mihomo core."

LangString SEC_DESKTOP_TITLE ${LANG_SIMPCHINESE} "创建桌面快捷方式"
LangString SEC_DESKTOP_TITLE ${LANG_ENGLISH} "Create Desktop Shortcut"
LangString SEC_DESKTOP_DESC ${LANG_SIMPCHINESE} "在桌面创建 ${APP_NAME} 快捷方式。"
LangString SEC_DESKTOP_DESC ${LANG_ENGLISH} "Create an ${APP_NAME} shortcut on the desktop."

LangString LAUNCH_APP ${LANG_SIMPCHINESE} "立即启动 ${APP_NAME}"
LangString LAUNCH_APP ${LANG_ENGLISH} "Launch ${APP_NAME} now"

LangString UNINST_REMOVE_DATA ${LANG_SIMPCHINESE} "是否同时删除本地订阅、偏好设置与流量统计数据？$\r$\n($INSTDIR\data)"
LangString UNINST_REMOVE_DATA ${LANG_ENGLISH} "Also remove local subscriptions, preferences, and traffic data?$\r$\n($INSTDIR\data)"

LangString UNINST_SHORTCUT ${LANG_SIMPCHINESE} "卸载 ${APP_NAME}"
LangString UNINST_SHORTCUT ${LANG_ENGLISH} "Uninstall ${APP_NAME}"

Section "$(SEC_MAIN_TITLE)" SecMain
  SectionIn RO

  ; Gracefully close running AetherClash.exe before replacing files.
  nsExec::ExecToStack 'taskkill /IM "${APP_EXE}" /T'
  Pop $0
  Pop $1
  Sleep 600
  nsExec::ExecToStack 'taskkill /F /IM "${APP_EXE}" /T'
  Pop $0
  Pop $1
  Sleep 400

  SetOutPath "$INSTDIR"

  ; Main executable
  SetOverwrite on
  File "${STAGE_DIR}\${APP_EXE}"

  ; Privileged helper binary (use `try` so a running TUN Windows service never breaks reinstall)
  SetOverwrite try
  File "${STAGE_DIR}\${APP_SERVICE_EXE}"
  SetOverwrite on

  ; Legal notices
  IfFileExists "${STAGE_DIR}\LICENSE" 0 +2
    File "${STAGE_DIR}\LICENSE"
  IfFileExists "${STAGE_DIR}\THIRD-PARTY-NOTICES.md" 0 +2
    File "${STAGE_DIR}\THIRD-PARTY-NOTICES.md"

  ; Bundled mihomo cores only — never touch user profiles, app_prefs.json,
  ; traffic_stats.json, or aether-service.owner.
  SetOutPath "$INSTDIR\data\cores"
  File /r "${STAGE_DIR}\data\cores\*.*"

  ; Start Menu shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\$(UNINST_SHORTCUT).lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0

  ; Remember install dir and write uninstaller
  WriteRegStr HKCU "${INSTALL_REG_KEY}" "InstallDir" "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Add/Remove Programs (HKCU per-user)
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "${APP_URL}"

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "$(SEC_DESKTOP_TITLE)" SecDesktop
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "$(SEC_MAIN_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(SEC_DESKTOP_DESC)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  nsExec::ExecToStack 'taskkill /IM "${APP_EXE}" /T'
  Pop $0
  Pop $1
  Sleep 600
  nsExec::ExecToStack 'taskkill /F /IM "${APP_EXE}" /T'
  Pop $0
  Pop $1
  Sleep 400

  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\${APP_SERVICE_EXE}"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\THIRD-PARTY-NOTICES.md"
  Delete "$INSTDIR\Uninstall.exe"

  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"

  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "${INSTALL_REG_KEY}"

  IfSilent skip_data_prompt
  MessageBox MB_YESNO|MB_ICONQUESTION "$(UNINST_REMOVE_DATA)" IDNO skip_data_prompt
    RMDir /r "$INSTDIR\data"
  skip_data_prompt:

  RMDir "$INSTDIR"
SectionEnd
