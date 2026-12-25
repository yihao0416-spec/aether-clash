; Aether Clash Windows NSIS Installer
; Per-user installation under %LOCALAPPDATA%\Programs\Aether Clash by default.
; Supports upgrades in place while preserving user data and non-matching autostart entries.

Unicode True
SetCompressor /SOLID lzma
RequestExecutionLevel user

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "0.1.3"
!endif
!ifndef VI_VERSION
  !define VI_VERSION "0.1.3.0"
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
!ifndef WEBVIEW2_INSTALLER
  !define WEBVIEW2_INSTALLER "${__FILEDIR__}\..\target\installer-tools\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
!endif

!define APP_NAME "Aether Clash"
!define APP_EXE "AetherClash.exe"
!define APP_SERVICE_EXE "aether-service.exe"
!define APP_PUBLISHER "Aether Clash Contributors"
!define APP_URL "https://github.com/yihao0416-spec/aether-clash"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\AetherClash"
!define INSTALL_REG_KEY "Software\AetherClash"
!define RUN_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define MARKER_FILE ".aether-clash-install"
!define GEO1 "geoip.metadb"
!define GEO2 "geoip.dat"
!define GEO3 "geosite.dat"
!define GEO4 "Country.mmdb"
!define GEO5 "ASN.mmdb"

; ---------------------------------------------------------------------------
; Compile-time resource checks: never check build-machine STAGE_DIR at runtime.
; Missing payload (geo dbs, licenses, binaries, cores, WebView2) fails the build.
; ---------------------------------------------------------------------------
!if ! /FileExists "${STAGE_DIR}\${APP_EXE}"
  !error "Missing staged binary: ${STAGE_DIR}\${APP_EXE}"
!endif
!if ! /FileExists "${STAGE_DIR}\${APP_SERVICE_EXE}"
  !error "Missing staged service binary: ${STAGE_DIR}\${APP_SERVICE_EXE}"
!endif
!if ! /FileExists "${STAGE_DIR}\LICENSE"
  !error "Missing staged license file: ${STAGE_DIR}\LICENSE"
!endif
!if ! /FileExists "${STAGE_DIR}\THIRD-PARTY-NOTICES.md"
  !error "Missing staged notice file: ${STAGE_DIR}\THIRD-PARTY-NOTICES.md"
!endif
!if ! /FileExists "${STAGE_DIR}\data\cores\*.*"
  !error "Missing staged mihomo cores under ${STAGE_DIR}\data\cores"
!endif
!if ! /FileExists "${STAGE_DIR}\data\${GEO1}"
  !error "Missing staged geo database: ${STAGE_DIR}\data\${GEO1}"
!endif
!if ! /FileExists "${STAGE_DIR}\data\${GEO2}"
  !error "Missing staged geo database: ${STAGE_DIR}\data\${GEO2}"
!endif
!if ! /FileExists "${STAGE_DIR}\data\${GEO3}"
  !error "Missing staged geo database: ${STAGE_DIR}\data\${GEO3}"
!endif
!if ! /FileExists "${STAGE_DIR}\data\${GEO4}"
  !error "Missing staged geo database: ${STAGE_DIR}\data\${GEO4}"
!endif
!if ! /FileExists "${STAGE_DIR}\data\${GEO5}"
  !error "Missing staged geo database: ${STAGE_DIR}\data\${GEO5}"
!endif
!if ! /FileExists "${ICON_FILE}"
  !error "Missing icon file: ${ICON_FILE}"
!endif
!if ! /FileExists "${WEBVIEW2_INSTALLER}"
  !error "Missing offline WebView2 runtime installer: ${WEBVIEW2_INSTALLER} (run scripts/prepare-webview.ps1 first)"
!endif

Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Aether Clash"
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

Var PreviousInstallDir
Var ExplicitDir
Var DefaultInstallDir
Var HelperReady
Var PsExePath

; Installer pages
!insertmacro MUI_PAGE_WELCOME
!define MUI_DIRECTORYPAGE_VERIFYONLEAVE
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE OnDirectoryLeave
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
LangString SEC_MAIN_DESC ${LANG_SIMPCHINESE} "安装 ${APP_NAME} 客户端、后台服务、mihomo 内核、地理数据库与许可文件。"
LangString SEC_MAIN_DESC ${LANG_ENGLISH} "Install ${APP_NAME}, helper service, mihomo core, geo databases and license notices."

LangString SEC_DESKTOP_TITLE ${LANG_SIMPCHINESE} "创建桌面快捷方式"
LangString SEC_DESKTOP_TITLE ${LANG_ENGLISH} "Create Desktop Shortcut"
LangString SEC_DESKTOP_DESC ${LANG_SIMPCHINESE} "在桌面创建 ${APP_NAME} 快捷方式。"
LangString SEC_DESKTOP_DESC ${LANG_ENGLISH} "Create an ${APP_NAME} shortcut on the desktop."

LangString LAUNCH_APP ${LANG_SIMPCHINESE} "立即启动 ${APP_NAME}"
LangString LAUNCH_APP ${LANG_ENGLISH} "Launch ${APP_NAME} now"

LangString UNINST_REMOVE_DATA ${LANG_SIMPCHINESE} "是否同时删除本地订阅、偏好设置与流量统计数据？$\r$\n($INSTDIR\data)$\r$\n选择“否”将保留数据以便日后恢复。"
LangString UNINST_REMOVE_DATA ${LANG_ENGLISH} "Also remove local subscriptions, preferences, and traffic data?$\r$\n($INSTDIR\data)$\r$\nChoose No to keep your data."

LangString UNINST_SHORTCUT ${LANG_SIMPCHINESE} "卸载 ${APP_NAME}"
LangString UNINST_SHORTCUT ${LANG_ENGLISH} "Uninstall ${APP_NAME}"

LangString ERR_ARCH ${LANG_SIMPCHINESE} "${APP_NAME} 仅支持 64 位 x64 的 Windows 系统（当前系统不是原生 AMD64）。"
LangString ERR_ARCH ${LANG_ENGLISH} "${APP_NAME} requires a 64-bit x64 (AMD64) Windows system. The native architecture of this machine is not x64."

LangString ERR_OS ${LANG_SIMPCHINESE} "${APP_NAME} 需要 Windows 10（Build 10240 及以上）或更高版本的 64 位系统。"
LangString ERR_OS ${LANG_ENGLISH} "${APP_NAME} requires 64-bit Windows 10 (Build 10240) or later."

LangString ERR_DIR_UPGRADE_LOCKED ${LANG_SIMPCHINESE} "检测到 ${APP_NAME} 已安装在：$\r$\n$PreviousInstallDir$\r$\n$\r$\n升级安装必须使用原安装目录，以免产生多个副本或遗留失效启动项。请选择该目录，或先卸载原版本（可选择保留数据）。"
LangString ERR_DIR_UPGRADE_LOCKED ${LANG_ENGLISH} "An existing ${APP_NAME} installation was found at:$\r$\n$PreviousInstallDir$\r$\n$\r$\nAn upgrade must use the existing install directory to avoid duplicate copies or broken shortcuts. Please select that folder, or uninstall the previous version first (you may keep data)."

LangString ERR_DIR_UNSAFE ${LANG_SIMPCHINESE} "所选目录不能用于安装：$\r$\n$INSTDIR$\r$\n$\r$\n不能选择磁盘根目录、Windows/用户配置等系统目录或符号链接目录。"
LangString ERR_DIR_UNSAFE ${LANG_ENGLISH} "The selected directory cannot be used:$\r$\n$INSTDIR$\r$\n$\r$\nDrive roots, Windows/profile system folders, and symbolic link directories are not allowed."

LangString ERR_DIR_FOREIGN ${LANG_SIMPCHINESE} "所选文件夹不为空，且包含非 ${APP_NAME} 的文件：$\r$\n$INSTDIR$\r$\n$\r$\n为避免覆盖或混淆您的个人文件，请选择一个空文件夹或已有的 ${APP_NAME} 安装目录。"
LangString ERR_DIR_FOREIGN ${LANG_ENGLISH} "The selected folder is not empty and contains files not belonging to ${APP_NAME}:$\r$\n$INSTDIR$\r$\n$\r$\nTo protect your files, please choose an empty folder or an existing ${APP_NAME} installation folder."

LangString ERR_DIR_CHECK ${LANG_SIMPCHINESE} "检查安装目录时发生错误（PowerShell 无法启动或执行失败）。安装已中止。"
LangString ERR_DIR_CHECK ${LANG_ENGLISH} "Failed to validate the install directory (PowerShell helper could not run). Installation aborted."

LangString ERR_APP_RUNNING ${LANG_SIMPCHINESE} "检测到当前目录下的 ${APP_NAME} 正在运行且未能自动退出。$\r$\n请右键任务栏托盘中的 ${APP_NAME} 图标，选择“退出”关闭程序（请勿使用强制结束进程）。$\r$\n$\r$\n点击“重试”继续检测；点击“取消”中止操作（不会强制结束任何进程）。"
LangString ERR_APP_RUNNING ${LANG_ENGLISH} "${APP_NAME} from this install folder is still running and did not exit automatically.$\r$\nPlease right-click the ${APP_NAME} tray icon and choose Quit (force-killing is intentionally avoided).$\r$\n$\r$\nClick Retry after quitting, or Cancel to abort."

LangString ERR_WEBVIEW_DETECT ${LANG_SIMPCHINESE} "检测 WebView2 运行时状态失败（错误码 $0）。为避免错误地跳过或重复安装运行时，安装已安全中止。"
LangString ERR_WEBVIEW_DETECT ${LANG_ENGLISH} "Failed to determine the WebView2 Runtime status (code $0). Setup will abort rather than guess."

LangString ERR_WEBVIEW_INSTALL ${LANG_SIMPCHINESE} "未能安装 Microsoft Edge WebView2 运行时，${APP_NAME} 界面无法在没有该组件的情况下启动。$\r$\n$\r$\n安装程序返回码：$0$\r$\n如果刚才取消了管理员授权提示，请重试并允许授权；或先手动运行离线安装包后重试。"
LangString ERR_WEBVIEW_INSTALL ${LANG_ENGLISH} "The Microsoft Edge WebView2 Runtime could not be installed. ${APP_NAME} cannot start its UI without it.$\r$\n$\r$\nInstaller exit code: $0$\r$\nIf you declined the administrator prompt, click Retry and approve it."

LangString MSG_WEBVIEW_INSTALLING ${LANG_SIMPCHINESE} "未检测到 WebView2 运行时，正在安装内置的离线 Microsoft Edge WebView2 运行时..."
LangString MSG_WEBVIEW_INSTALLING ${LANG_ENGLISH} "WebView2 Runtime not found. Installing bundled offline Microsoft Edge WebView2 Runtime..."

LangString MSG_WEBVIEW_OK ${LANG_SIMPCHINESE} "WebView2 运行时已就绪。"
LangString MSG_WEBVIEW_OK ${LANG_ENGLISH} "WebView2 Runtime is ready."

LangString MSG_WEBVIEW_PRESENT ${LANG_SIMPCHINESE} "已检测到 WebView2 运行时，跳过运行时安装。"
LangString MSG_WEBVIEW_PRESENT ${LANG_ENGLISH} "WebView2 Runtime detected; skipping runtime installation."

LangString ERR_SERVICE_STOP ${LANG_SIMPCHINESE} "无法停止当前目录的 TUN 后台服务以释放文件锁定。为避免新旧程序文件混杂，安装已中止。$\r$\n如果您取消了管理员授权，请重试并允许授权。"
LangString ERR_SERVICE_STOP ${LANG_ENGLISH} "Could not stop this installation's TUN background service to release locked files. Setup aborted to avoid mixing old and new files. Please allow administrator elevation when retrying."

LangString ERR_SERVICE_REMOVE_UN ${LANG_SIMPCHINESE} "无法移除指向当前安装目录的 TUN 后台服务。为避免残留指向已删除文件的失效系统服务，卸载已中止且未删除程序文件。$\r$\n请点击“重试”并在管理员授权提示中点击“是”，或点击“取消”退出卸载。"
LangString ERR_SERVICE_REMOVE_UN ${LANG_ENGLISH} "Could not remove the TUN background service belonging to this installation. Uninstall has stopped without deleting program files to avoid leaving a broken service. Click Retry and approve elevation, or Cancel to exit."

LangString MSG_UNINSTALL_SAFE_ABORT ${LANG_SIMPCHINESE} "安全检查未通过：当前目录不是可确认归属的 ${APP_NAME} 安装目录（$INSTDIR）。$\r$\n为保护您的个人文件，未删除任何文件、快捷方式或注册表项。"
LangString MSG_UNINSTALL_SAFE_ABORT ${LANG_ENGLISH} "Safety check failed: this folder is not a verified ${APP_NAME} installation folder ($INSTDIR). No files, shortcuts, or registry entries were removed."

!macro AETHER_WRITE_HELPER
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  SetFileAttributes "$PLUGINSDIR\aether-installer-helper.ps1" NORMAL
  FileOpen $R9 "$PLUGINSDIR\aether-installer-helper.ps1" w
  FileWriteUTF16LE /BOM $R9 ""
  FileWriteUTF16LE $R9 "# Aether Clash installer/uninstaller helper (pure ASCII).$\r$\n"
  FileWriteUTF16LE $R9 "# Invoked via Windows PowerShell 5.1+ with -File <this script> -Mode <mode> [-InputFile <utf16le-or-utf8>]$\r$\n"
  FileWriteUTF16LE $R9 "# Parameters are passed through an input file to avoid command-line quoting/encoding issues.$\r$\n"
  FileWriteUTF16LE $R9 "param($\r$\n"
  FileWriteUTF16LE $R9 "  [Parameter(Mandatory=$$true)][string]$$Mode,$\r$\n"
  FileWriteUTF16LE $R9 "  [Parameter(Mandatory=$$false)][string]$$InputFile = '',$\r$\n"
  FileWriteUTF16LE $R9 "  [switch]$$CheckOnly,$\r$\n"
  FileWriteUTF16LE $R9 "  [switch]$$SkipLockProbe$\r$\n"
  FileWriteUTF16LE $R9 ")$\r$\n"
  FileWriteUTF16LE $R9 "$$ErrorActionPreference = 'Stop'$\r$\n"
  FileWriteUTF16LE $R9 "$$ProgressPreference = 'SilentlyContinue'$\r$\n"
  FileWriteUTF16LE $R9 "$$LF = [string][char]10$\r$\n"
  FileWriteUTF16LE $R9 "$$CRLF = [string][char]13 + $$LF$\r$\n"
  FileWriteUTF16LE $R9 "$$NL2 = $$LF + $$LF$\r$\n"
  FileWriteUTF16LE $R9 "try { [Console]::OutputEncoding = [System.Text.Encoding]::ASCII } catch {}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "$$script:Lines = @()$\r$\n"
  FileWriteUTF16LE $R9 "if ($$InputFile) {$\r$\n"
  FileWriteUTF16LE $R9 "  if (-not (Test-Path -LiteralPath $$InputFile -PathType Leaf)) {$\r$\n"
  FileWriteUTF16LE $R9 "    [Console]::Out.WriteLine('ERR:Input file not found')$\r$\n"
  FileWriteUTF16LE $R9 "    exit 90$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  $$rawBytes = [System.IO.File]::ReadAllBytes($$InputFile)$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$rawBytes.Length -ge 2 -and $$rawBytes[0] -eq 0xFF -and $$rawBytes[1] -eq 0xFE) {$\r$\n"
  FileWriteUTF16LE $R9 "    $$text = [System.Text.Encoding]::Unicode.GetString($$rawBytes, 2, $$rawBytes.Length - 2)$\r$\n"
  FileWriteUTF16LE $R9 "  } else {$\r$\n"
  FileWriteUTF16LE $R9 "    $$text = [System.Text.Encoding]::UTF8.GetString($$rawBytes)$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  $$cr = [string][char]13$\r$\n"
  FileWriteUTF16LE $R9 "  $$text = $$text.Replace($$CRLF, $$LF).Replace($$cr, $$LF)$\r$\n"
  FileWriteUTF16LE $R9 "  $$parts = $$text.Split([char]10)$\r$\n"
  FileWriteUTF16LE $R9 "  # Drop only the single trailing terminator element produced by a final newline.$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$parts.Count -gt 0 -and $$parts[$$parts.Count - 1] -eq '' -and $$text.EndsWith($$LF)) {$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$parts.Count -eq 1) { $$script:Lines = @() }$\r$\n"
  FileWriteUTF16LE $R9 "    else { $$script:Lines = $$parts[0..($$parts.Count - 2)] }$\r$\n"
  FileWriteUTF16LE $R9 "  } else {$\r$\n"
  FileWriteUTF16LE $R9 "    $$script:Lines = $$parts$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Emit([string]$$s) { [Console]::Out.WriteLine($$s) }$\r$\n"
  FileWriteUTF16LE $R9 "function Fail([int]$$code, [string]$$msg) {$\r$\n"
  FileWriteUTF16LE $R9 "  $$clean = ($$msg -replace $$LF, ' ' -replace [string][char]13, ' ')$\r$\n"
  FileWriteUTF16LE $R9 "  Emit ('ERR: ' + $$clean)$\r$\n"
  FileWriteUTF16LE $R9 "  exit $$code$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Get-NormalizedPath([string]$$p) {$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$null -eq $$p) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  $$t = $$p.Trim()$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$t.Length -ge 2 -and $$t[0] -eq [char]34 -and $$t[$$t.Length-1] -eq [char]34) {$\r$\n"
  FileWriteUTF16LE $R9 "    $$t = $$t.Substring(1, $$t.Length - 2).Trim()$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$t.Length -eq 0) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  # Reject any embedded double quotes (e.g. a full command line with arguments).$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$t.IndexOf([char]34) -ge 0) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  try { if (-not [System.IO.Path]::IsPathRooted($$t)) { return $$null } } catch { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  # Refuse UNC (\\server) and NT device (\?\ or \\.\) paths.$\r$\n"
  FileWriteUTF16LE $R9 "  $$bs = [string][char]92$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$t.StartsWith($$bs)) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$t.Length -lt 3 -or $$t[1] -ne ':') { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  try {$\r$\n"
  FileWriteUTF16LE $R9 "    $$full = [System.IO.Path]::GetFullPath($$t)$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$full.Length -ge 3 -and $$full[1] -eq ':') {$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$full.Length -eq 3) { return $$full.Substring(0, 3) }$\r$\n"
  FileWriteUTF16LE $R9 "      return $$full.TrimEnd([char]92)$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    return $$full.TrimEnd([char]92)$\r$\n"
  FileWriteUTF16LE $R9 "  } catch { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Extract-ExeFromCommand([string]$$cmd) {$\r$\n"
  FileWriteUTF16LE $R9 "  if ([string]::IsNullOrWhiteSpace($$cmd)) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  $$s = $$cmd.Trim()$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$s.StartsWith([string][char]34)) {$\r$\n"
  FileWriteUTF16LE $R9 "    $$end = $$s.IndexOf([char]34, 1)$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$end -le 1) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "    return (Get-NormalizedPath ($$s.Substring(1, $$end - 1)))$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  # Unquoted command line: walk space-separated prefixes, first existing .exe file wins.$\r$\n"
  FileWriteUTF16LE $R9 "  for ($$i = $$s.IndexOf(' '); $$i -gt 2; $$i = $$s.IndexOf(' ', $$i + 1)) {$\r$\n"
  FileWriteUTF16LE $R9 "    $$cand = $$s.Substring(0, $$i).TrimEnd('.')$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$cand.ToLowerInvariant().EndsWith('.exe') -and [System.IO.File]::Exists($$cand)) {$\r$\n"
  FileWriteUTF16LE $R9 "      return (Get-NormalizedPath $$cand)$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  $$bare = $$s.Split([char]' ')[0]$\r$\n"
  FileWriteUTF16LE $R9 "  return (Get-NormalizedPath $$bare)$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Get-ProcessExePathIfAlive([int]$$procId) {$\r$\n"
  FileWriteUTF16LE $R9 "  try {$\r$\n"
  FileWriteUTF16LE $R9 "    $$p = Get-Process -Id $$procId -ErrorAction Stop$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$p.HasExited) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$p.Path) { return (Get-NormalizedPath $$p.Path) }$\r$\n"
  FileWriteUTF16LE $R9 "  } catch { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  return $$null$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Get-MatchingProcesses([string]$$exeFullPath) {$\r$\n"
  FileWriteUTF16LE $R9 "  $$expected = Get-NormalizedPath $$exeFullPath$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$null -eq $$expected) { return @() }$\r$\n"
  FileWriteUTF16LE $R9 "  $$leaf = [System.IO.Path]::GetFileNameWithoutExtension($$expected)$\r$\n"
  FileWriteUTF16LE $R9 "  $$candidates = @(Get-Process -Name $$leaf -ErrorAction SilentlyContinue)$\r$\n"
  FileWriteUTF16LE $R9 "  foreach ($$p in $$candidates) {$\r$\n"
  FileWriteUTF16LE $R9 "    $$path = Get-ProcessExePathIfAlive $$p.Id$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$null -ne $$path -and [string]::Equals($$path, $$expected, [System.StringComparison]::OrdinalIgnoreCase)) {$\r$\n"
  FileWriteUTF16LE $R9 "      Write-Output $$p$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Get-ServiceKeyBase {$\r$\n"
  FileWriteUTF16LE $R9 "  return [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Get-ServiceImagePathRaw {$\r$\n"
  FileWriteUTF16LE $R9 "  $$base = Get-ServiceKeyBase$\r$\n"
  FileWriteUTF16LE $R9 "  $$key = $$null$\r$\n"
  FileWriteUTF16LE $R9 "  try {$\r$\n"
  FileWriteUTF16LE $R9 "    $$key = $$base.OpenSubKey('SYSTEM\CurrentControlSet\Services\AetherClashTun', $$false)$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$null -eq $$key) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "    $$val = $$key.GetValue('ImagePath', $$null)$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$null -eq $$val -or -not ($$val -is [string])) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "    return [string]$$val$\r$\n"
  FileWriteUTF16LE $R9 "  } finally { if ($$null -ne $$key) { $$key.Dispose() }; $$base.Dispose() }$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Get-ServiceExePath {$\r$\n"
  FileWriteUTF16LE $R9 "  $$raw = Get-ServiceImagePathRaw$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$null -eq $$raw) { return $$null }$\r$\n"
  FileWriteUTF16LE $R9 "  return (Extract-ExeFromCommand $$raw)$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Test-ServiceRegistered {$\r$\n"
  FileWriteUTF16LE $R9 "  $$base = Get-ServiceKeyBase$\r$\n"
  FileWriteUTF16LE $R9 "  $$key = $$null$\r$\n"
  FileWriteUTF16LE $R9 "  try {$\r$\n"
  FileWriteUTF16LE $R9 "    $$key = $$base.OpenSubKey('SYSTEM\CurrentControlSet\Services\AetherClashTun', $$false)$\r$\n"
  FileWriteUTF16LE $R9 "    return ($$null -ne $$key)$\r$\n"
  FileWriteUTF16LE $R9 "  } finally { if ($$null -ne $$key) { $$key.Dispose() }; $$base.Dispose() }$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Get-ServiceState {$\r$\n"
  FileWriteUTF16LE $R9 "  # Returns 0 when not registered, else state code (1=Stopped, 2=StartPending, 3=StopPending, 4=Running), or negative on error.$\r$\n"
  FileWriteUTF16LE $R9 "  if (-not (Test-ServiceRegistered)) { return 0 }$\r$\n"
  FileWriteUTF16LE $R9 "  try {$\r$\n"
  FileWriteUTF16LE $R9 "    $$svc = Get-Service -Name 'AetherClashTun' -ErrorAction Stop$\r$\n"
  FileWriteUTF16LE $R9 "    switch ([int]$$svc.Status) {$\r$\n"
  FileWriteUTF16LE $R9 "      1 { return 1 } # Stopped$\r$\n"
  FileWriteUTF16LE $R9 "      2 { return 2 } # StartPending$\r$\n"
  FileWriteUTF16LE $R9 "      3 { return 3 } # StopPending$\r$\n"
  FileWriteUTF16LE $R9 "      4 { return 4 } # Running$\r$\n"
  FileWriteUTF16LE $R9 "      default { return 4 }$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "  } catch {$\r$\n"
  FileWriteUTF16LE $R9 "    # Marked for deletion or SCM transient issue.$\r$\n"
  FileWriteUTF16LE $R9 "    return 1$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Invoke-ScExe([string[]]$$scArgs) {$\r$\n"
  FileWriteUTF16LE $R9 "  $$scPath = Join-Path $$env:SystemRoot 'System32\sc.exe'$\r$\n"
  FileWriteUTF16LE $R9 "  $$p = Start-Process -FilePath $$scPath -ArgumentList $$scArgs -Wait -PassThru -WindowStyle Hidden$\r$\n"
  FileWriteUTF16LE $R9 "  return [int]$$p.ExitCode$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Test-IsElevated {$\r$\n"
  FileWriteUTF16LE $R9 "  $$id = [Security.Principal.WindowsIdentity]::GetCurrent()$\r$\n"
  FileWriteUTF16LE $R9 "  $$pr = New-Object Security.Principal.WindowsPrincipal($$id)$\r$\n"
  FileWriteUTF16LE $R9 "  return $$pr.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Test-IsProtectedDir([string]$$normDir) {$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$null -eq $$normDir) { return $$true }$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$normDir.Length -le 3) { return $$true } # Drive root C:\$\r$\n"
  FileWriteUTF16LE $R9 "  $$protectedExact = New-Object System.Collections.ArrayList$\r$\n"
  FileWriteUTF16LE $R9 "  foreach ($$envVar in @('SystemRoot','windir','ProgramFiles','ProgramFiles(x86)','ProgramW6432','USERPROFILE','LOCALAPPDATA','APPDATA','PUBLIC','TEMP','TMP')) {$\r$\n"
  FileWriteUTF16LE $R9 "    $$v = [Environment]::GetEnvironmentVariable($$envVar)$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$v) {$\r$\n"
  FileWriteUTF16LE $R9 "      $$n = Get-NormalizedPath $$v$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$n) { [void]$$protectedExact.Add($$n) }$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  $$desk = [Environment]::GetFolderPath('Desktop')$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$desk) { $$nd = Get-NormalizedPath $$desk; if ($$nd) { [void]$$protectedExact.Add($$nd) } }$\r$\n"
  FileWriteUTF16LE $R9 "  foreach ($$p in $$protectedExact) {$\r$\n"
  FileWriteUTF16LE $R9 "    if ([string]::Equals($$normDir, $$p, [System.StringComparison]::OrdinalIgnoreCase)) { return $$true }$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  $$winRoot = Get-NormalizedPath $$env:SystemRoot$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$winRoot) {$\r$\n"
  FileWriteUTF16LE $R9 "    $$bs = [string][char]92$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$normDir.StartsWith($$winRoot + $$bs, [System.StringComparison]::OrdinalIgnoreCase)) { return $$true }$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  # Refuse reparse-point components along existing ancestor chain (junction/symlink tricks).$\r$\n"
  FileWriteUTF16LE $R9 "  $$probe = $$normDir$\r$\n"
  FileWriteUTF16LE $R9 "  while ($$probe) {$\r$\n"
  FileWriteUTF16LE $R9 "    if ([System.IO.Directory]::Exists($$probe)) {$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        $$attr = [System.IO.File]::GetAttributes($$probe)$\r$\n"
  FileWriteUTF16LE $R9 "        if (($$attr -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { return $$true }$\r$\n"
  FileWriteUTF16LE $R9 "      } catch { return $$true }$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    $$parent = [System.IO.Directory]::GetParent($$probe)$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$null -eq $$parent) { break }$\r$\n"
  FileWriteUTF16LE $R9 "    $$probe = $$parent.FullName$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  return $$false$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "function Get-DirOwnershipKind([string]$$dirPath) {$\r$\n"
  FileWriteUTF16LE $R9 "  # 0 = empty/non-existent (safe for fresh install)$\r$\n"
  FileWriteUTF16LE $R9 "  # 1 = known Aether Clash install dir (marker, or main exe + uninstaller/service)$\r$\n"
  FileWriteUTF16LE $R9 "  # 2 = only retained data dir / known app files (safe to reinstall into)$\r$\n"
  FileWriteUTF16LE $R9 "  # 3 = non-empty foreign directory$\r$\n"
  FileWriteUTF16LE $R9 "  # 4 = unsafe / protected / reparse point$\r$\n"
  FileWriteUTF16LE $R9 "  $$norm = Get-NormalizedPath $$dirPath$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$null -eq $$norm) { return 4 }$\r$\n"
  FileWriteUTF16LE $R9 "  if (Test-IsProtectedDir $$norm) { return 4 }$\r$\n"
  FileWriteUTF16LE $R9 "  if (-not [System.IO.Directory]::Exists($$norm)) { return 0 }$\r$\n"
  FileWriteUTF16LE $R9 "  try {$\r$\n"
  FileWriteUTF16LE $R9 "    $$entries = @(Get-ChildItem -LiteralPath $$norm -Force -ErrorAction Stop)$\r$\n"
  FileWriteUTF16LE $R9 "  } catch { return 4 }$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$entries.Count -eq 0) { return 0 }$\r$\n"
  FileWriteUTF16LE $R9 "  $$hasMarker = Test-Path -LiteralPath (Join-Path $$norm '.aether-clash-install') -PathType Leaf$\r$\n"
  FileWriteUTF16LE $R9 "  $$hasMain = Test-Path -LiteralPath (Join-Path $$norm 'AetherClash.exe') -PathType Leaf$\r$\n"
  FileWriteUTF16LE $R9 "  $$hasUninst = Test-Path -LiteralPath (Join-Path $$norm 'Uninstall.exe') -PathType Leaf$\r$\n"
  FileWriteUTF16LE $R9 "  $$hasSvc = Test-Path -LiteralPath (Join-Path $$norm 'aether-service.exe') -PathType Leaf$\r$\n"
  FileWriteUTF16LE $R9 "  $$knownFiles = @('AetherClash.exe','aether-service.exe','Uninstall.exe','LICENSE','THIRD-PARTY-NOTICES.md','.aether-clash-install','aether-service.owner')$\r$\n"
  FileWriteUTF16LE $R9 "  $$foreign = $$false$\r$\n"
  FileWriteUTF16LE $R9 "  foreach ($$e in $$entries) {$\r$\n"
  FileWriteUTF16LE $R9 "    if ($$e.PSIsContainer) {$\r$\n"
  FileWriteUTF16LE $R9 "      if (($$e.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { return 3 }$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$e.Name -ieq 'data') { continue }$\r$\n"
  FileWriteUTF16LE $R9 "      $$foreign = $$true$\r$\n"
  FileWriteUTF16LE $R9 "    } else {$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$knownFiles -notcontains $$e.Name -and $$e.Name -notlike '*.log' -and $$e.Name -notlike '*.tmp') {$\r$\n"
  FileWriteUTF16LE $R9 "        $$foreign = $$true$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  if ($$hasMarker -or ($$hasMain -and $$hasUninst) -or ($$hasMain -and $$hasSvc)) {$\r$\n"
  FileWriteUTF16LE $R9 "    return 1$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "  if (-not $$foreign) { return 2 }$\r$\n"
  FileWriteUTF16LE $R9 "  return 3$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileWriteUTF16LE $R9 "$\r$\n"
  FileWriteUTF16LE $R9 "try {$\r$\n"
  FileWriteUTF16LE $R9 "  switch ($$Mode) {$\r$\n"
  FileWriteUTF16LE $R9 "    'webview-status' {$\r$\n"
  FileWriteUTF16LE $R9 "      $$guid = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'$\r$\n"
  FileWriteUTF16LE $R9 "      $$foundVersion = $$null$\r$\n"
  FileWriteUTF16LE $R9 "      $$candidates = @()$\r$\n"
  FileWriteUTF16LE $R9 "      $$bs = [string][char]92$\r$\n"
  FileWriteUTF16LE $R9 "      if ([Environment]::Is64BitOperatingSystem) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$candidates += ,@([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64, ('SOFTWARE' + $$bs + 'WOW6432Node' + $$bs + 'Microsoft' + $$bs + 'EdgeUpdate' + $$bs + 'Clients' + $$bs + $$guid))$\r$\n"
  FileWriteUTF16LE $R9 "        $$candidates += ,@([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64, ('SOFTWARE' + $$bs + 'Microsoft' + $$bs + 'EdgeUpdate' + $$bs + 'Clients' + $$bs + $$guid))$\r$\n"
  FileWriteUTF16LE $R9 "      } else {$\r$\n"
  FileWriteUTF16LE $R9 "        $$candidates += ,@([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry32, ('SOFTWARE' + $$bs + 'Microsoft' + $$bs + 'EdgeUpdate' + $$bs + 'Clients' + $$bs + $$guid))$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$candidates += ,@([Microsoft.Win32.RegistryHive]::CurrentUser, [Microsoft.Win32.RegistryView]::Default, ('Software' + $$bs + 'Microsoft' + $$bs + 'EdgeUpdate' + $$bs + 'Clients' + $$bs + $$guid))$\r$\n"
  FileWriteUTF16LE $R9 "      foreach ($$c in $$candidates) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$base = $$null; $$key = $$null$\r$\n"
  FileWriteUTF16LE $R9 "        try {$\r$\n"
  FileWriteUTF16LE $R9 "          $$base = [Microsoft.Win32.RegistryKey]::OpenBaseKey($$c[0], $$c[1])$\r$\n"
  FileWriteUTF16LE $R9 "          $$key = $$base.OpenSubKey($$c[2], $$false)$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$null -eq $$key) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "          $$names = @($$key.GetValueNames())$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$names -notcontains 'pv') { continue }$\r$\n"
  FileWriteUTF16LE $R9 "          $$kind = $$key.GetValueKind('pv')$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$kind -ne [Microsoft.Win32.RegistryValueKind]::String -and $$kind -ne [Microsoft.Win32.RegistryValueKind]::ExpandString) {$\r$\n"
  FileWriteUTF16LE $R9 "            Fail 2 ($\"Unexpected pv value kind $$kind at $$($$c[2])$\")$\r$\n"
  FileWriteUTF16LE $R9 "          }$\r$\n"
  FileWriteUTF16LE $R9 "          $$pv = $$key.GetValue('pv', $$null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$null -eq $$pv) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "          $$s = ([string]$$pv).Trim()$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$s -eq '' -or $$s -eq '0.0.0.0') { continue }$\r$\n"
  FileWriteUTF16LE $R9 "          $$foundVersion = $$s$\r$\n"
  FileWriteUTF16LE $R9 "          break$\r$\n"
  FileWriteUTF16LE $R9 "        } catch {$\r$\n"
  FileWriteUTF16LE $R9 "          Fail 2 ($\"Registry read failed at $$($$c[2]): $$($$_.Exception.Message)$\")$\r$\n"
  FileWriteUTF16LE $R9 "        } finally { if ($$null -ne $$key) { $$key.Dispose() }; if ($$null -ne $$base) { $$base.Dispose() } }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -ne $$foundVersion) { Emit ('INSTALLED ' + $$foundVersion); exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit 'NOT_INSTALLED'; exit 1$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'os-check' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Uses HKLM Windows NT CurrentVersion (real build number, not GetVersionEx manifest-shimmed). No Add-Type needed.$\r$\n"
  FileWriteUTF16LE $R9 "      $$ntPath = 'SOFTWARE\Microsoft\Windows NT\CurrentVersion'$\r$\n"
  FileWriteUTF16LE $R9 "      $$base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)$\r$\n"
  FileWriteUTF16LE $R9 "      $$key = $$null$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        $$key = $$base.OpenSubKey($$ntPath, $$false)$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$null -eq $$key) { Fail 60 'Cannot open Windows NT CurrentVersion registry key.' }$\r$\n"
  FileWriteUTF16LE $R9 "        $$buildRaw = $$key.GetValue('CurrentBuildNumber', $$null)$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$null -eq $$buildRaw) { Fail 61 'CurrentBuildNumber missing.' }$\r$\n"
  FileWriteUTF16LE $R9 "        $$build = 0$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not [int]::TryParse([string]$$buildRaw, [ref]$$build)) { Fail 62 ('Invalid CurrentBuildNumber: ' + $$buildRaw) }$\r$\n"
  FileWriteUTF16LE $R9 "        $$major = 0$\r$\n"
  FileWriteUTF16LE $R9 "        try { $$major = [int]$$key.GetValue('CurrentMajorVersionNumber', 10) } catch { $$major = 10 }$\r$\n"
  FileWriteUTF16LE $R9 "        Emit ('WIN_VERSION ' + $$major + '.0.' + $$build)$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$major -lt 10 -or $$build -lt 10240) { exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "        exit 0$\r$\n"
  FileWriteUTF16LE $R9 "      } finally { if ($$null -ne $$key) { $$key.Dispose() }; $$base.Dispose() }$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'run-elevated-webview' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0] = full path to MicrosoftEdgeWebView2RuntimeInstallerX64.exe$\r$\n"
  FileWriteUTF16LE $R9 "      $$exe = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$exe -or -not [System.IO.File]::Exists($$exe)) { Fail 61 'WebView2 installer not found.' }$\r$\n"
  FileWriteUTF16LE $R9 "      if ([System.IO.Path]::GetFileName($$exe) -ine 'MicrosoftEdgeWebView2RuntimeInstallerX64.exe') {$\r$\n"
  FileWriteUTF16LE $R9 "        Fail 62 'Unexpected WebView2 installer file name.'$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        if (Test-IsElevated) {$\r$\n"
  FileWriteUTF16LE $R9 "          $$p = Start-Process -FilePath $$exe -ArgumentList @('/silent', '/install') -Wait -PassThru$\r$\n"
  FileWriteUTF16LE $R9 "        } else {$\r$\n"
  FileWriteUTF16LE $R9 "          $$p = Start-Process -FilePath $$exe -ArgumentList @('/silent', '/install') -Verb RunAs -Wait -PassThru -ErrorAction Stop$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "        Emit ('WEBVIEW_INSTALLER_EXIT ' + $$p.ExitCode)$\r$\n"
  FileWriteUTF16LE $R9 "        exit $$p.ExitCode$\r$\n"
  FileWriteUTF16LE $R9 "      } catch {$\r$\n"
  FileWriteUTF16LE $R9 "        Fail 1223 ('WebView2 elevation declined or failed: ' + $$_.Exception.Message)$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'close-app' {$\r$\n"
  FileWriteUTF16LE $R9 "      $$target = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$target) { Fail 10 'Invalid target executable path.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$timeoutSec = 10$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$script:Lines.Count -gt 1 -and $$script:Lines[1]) { [void][int]::TryParse($$script:Lines[1], [ref]$$timeoutSec) }$\r$\n"
  FileWriteUTF16LE $R9 "      $$procs = @(Get-MatchingProcesses $$target)$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$procs.Count -eq 0) { Emit 'CLOSED'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      # Graceful close only: CloseMainWindow (WM_CLOSE). Never Stop-Process / Kill / taskkill.$\r$\n"
  FileWriteUTF16LE $R9 "      foreach ($$p in $$procs) { try { [void]$$p.CloseMainWindow() } catch {} }$\r$\n"
  FileWriteUTF16LE $R9 "      $$sw = [Diagnostics.Stopwatch]::StartNew()$\r$\n"
  FileWriteUTF16LE $R9 "      $$limitMs = [Math]::Max(1, $$timeoutSec) * 1000$\r$\n"
  FileWriteUTF16LE $R9 "      $$lastRetryMs = 0$\r$\n"
  FileWriteUTF16LE $R9 "      while ($$sw.ElapsedMilliseconds -lt $$limitMs) {$\r$\n"
  FileWriteUTF16LE $R9 "        Start-Sleep -Milliseconds 400$\r$\n"
  FileWriteUTF16LE $R9 "        $$remaining = @(Get-MatchingProcesses $$target)$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$remaining.Count -eq 0) { Emit 'CLOSED'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "        $$elapsed = $$sw.ElapsedMilliseconds$\r$\n"
  FileWriteUTF16LE $R9 "        if (($$elapsed - $$lastRetryMs) -ge 5000) {$\r$\n"
  FileWriteUTF16LE $R9 "          $$lastRetryMs = $$elapsed$\r$\n"
  FileWriteUTF16LE $R9 "          foreach ($$p in $$remaining) {$\r$\n"
  FileWriteUTF16LE $R9 "            try { [void]$$p.Refresh(); [void]$$p.CloseMainWindow() } catch {}$\r$\n"
  FileWriteUTF16LE $R9 "          }$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$remaining = @(Get-MatchingProcesses $$target)$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$remaining.Count -eq 0) { Emit 'CLOSED'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit ('STILL_RUNNING ' + $$remaining.Count)$\r$\n"
  FileWriteUTF16LE $R9 "      exit 1$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'path-match' {$\r$\n"
  FileWriteUTF16LE $R9 "      $$target = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$target) { Fail 11 'Invalid target path.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$raw = ''$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$script:Lines.Count -gt 1 -and $$null -ne $$script:Lines[1]) { $$raw = $$script:Lines[1] }$\r$\n"
  FileWriteUTF16LE $R9 "      if ([string]::IsNullOrWhiteSpace($$raw)) { Emit 'NOT_MATCH'; exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "      $$normRaw = Get-NormalizedPath $$raw$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -ne $$normRaw -and [string]::Equals($$target, $$normRaw, [System.StringComparison]::OrdinalIgnoreCase)) {$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'MATCH'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$extracted = Extract-ExeFromCommand $$raw$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -ne $$extracted -and [string]::Equals($$target, $$extracted, [System.StringComparison]::OrdinalIgnoreCase)) {$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'MATCH'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit 'NOT_MATCH'; exit 1$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'clean-shortcuts' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0]=app exe; Lines[1]=uninstaller exe; Lines[2]=optional extra exact target (or '');$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[3..]=candidate .lnk paths. Only removes .lnk whose TargetPath matches an exact target.$\r$\n"
  FileWriteUTF16LE $R9 "      $$appExe = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      $$unExe = Get-NormalizedPath $$script:Lines[1]$\r$\n"
  FileWriteUTF16LE $R9 "      $$extraExe = $$null$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$script:Lines.Count -gt 2 -and $$script:Lines[2]) { $$extraExe = Get-NormalizedPath $$script:Lines[2] }$\r$\n"
  FileWriteUTF16LE $R9 "      $$targets = @($$appExe, $$unExe, $$extraExe) | Where-Object { $$null -ne $$_ }$\r$\n"
  FileWriteUTF16LE $R9 "      $$ws = New-Object -ComObject WScript.Shell$\r$\n"
  FileWriteUTF16LE $R9 "      $$removed = 0$\r$\n"
  FileWriteUTF16LE $R9 "      for ($$i = 3; $$i -lt $$script:Lines.Count; $$i++) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$lnk = $$script:Lines[$$i]$\r$\n"
  FileWriteUTF16LE $R9 "        if ([string]::IsNullOrWhiteSpace($$lnk)) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not $$lnk.ToLowerInvariant().EndsWith('.lnk')) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not [System.IO.File]::Exists($$lnk)) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        try {$\r$\n"
  FileWriteUTF16LE $R9 "          $$sc = $$ws.CreateShortcut($$lnk)$\r$\n"
  FileWriteUTF16LE $R9 "          $$tp = Get-NormalizedPath $$sc.TargetPath$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$null -eq $$tp) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "          $$match = $$false$\r$\n"
  FileWriteUTF16LE $R9 "          foreach ($$t in $$targets) {$\r$\n"
  FileWriteUTF16LE $R9 "            if ([string]::Equals($$tp, $$t, [System.StringComparison]::OrdinalIgnoreCase)) { $$match = $$true }$\r$\n"
  FileWriteUTF16LE $R9 "          }$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$match) {$\r$\n"
  FileWriteUTF16LE $R9 "            Remove-Item -LiteralPath $$lnk -Force -ErrorAction Stop$\r$\n"
  FileWriteUTF16LE $R9 "            $$removed++$\r$\n"
  FileWriteUTF16LE $R9 "          }$\r$\n"
  FileWriteUTF16LE $R9 "        } catch {$\r$\n"
  FileWriteUTF16LE $R9 "          # If shortcut cannot be resolved or deleted, leave it untouched rather than guess.$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      [void][Runtime.InteropServices.Marshal]::ReleaseComObject($$ws)$\r$\n"
  FileWriteUTF16LE $R9 "      Emit ('REMOVED_SHORTCUTS ' + $$removed)$\r$\n"
  FileWriteUTF16LE $R9 "      exit 0$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'dir-check' {$\r$\n"
  FileWriteUTF16LE $R9 "      $$kind = Get-DirOwnershipKind $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      Emit ('DIR_KIND ' + $$kind)$\r$\n"
  FileWriteUTF16LE $R9 "      exit $$kind$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'same-path' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0], Lines[1] = directory/file paths to compare case-insensitively after normalization.$\r$\n"
  FileWriteUTF16LE $R9 "      $$a = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      $$b = Get-NormalizedPath $$script:Lines[1]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$a -or $$null -eq $$b) { Emit 'INVALID_PATH'; exit 2 }$\r$\n"
  FileWriteUTF16LE $R9 "      if ([string]::Equals($$a, $$b, [System.StringComparison]::OrdinalIgnoreCase)) { Emit 'SAME'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit 'DIFFERENT'; exit 1$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'geo-need' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0] = target full path under $$INSTDIR\data.$\r$\n"
  FileWriteUTF16LE $R9 "      # rc 0 (NEED) if missing or smaller than 1024 bytes (corrupt placeholder); removes tiny corrupt file.$\r$\n"
  FileWriteUTF16LE $R9 "      # rc 1 (KEEP) if existing file is >= 1024 bytes (preserve user/newer geo db on upgrade).$\r$\n"
  FileWriteUTF16LE $R9 "      $$target = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$target) { Fail 15 'Invalid geo target path.' }$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not [System.IO.File]::Exists($$target)) { Emit 'NEED'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      $$fi = Get-Item -LiteralPath $$target -Force -ErrorAction Stop$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$fi.PSIsContainer) { Fail 16 'Geo target path is a directory.' }$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$fi.Length -ge 1024) { Emit 'KEEP'; exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        Remove-Item -LiteralPath $$target -Force -ErrorAction Stop$\r$\n"
  FileWriteUTF16LE $R9 "      } catch {$\r$\n"
  FileWriteUTF16LE $R9 "        Fail 17 ('Cannot replace undersized geo file: ' + $$_.Exception.Message)$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit 'NEED'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'payload-check' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0] = staging root; Lines[1..] = relative file paths (forward or back slashes).$\r$\n"
  FileWriteUTF16LE $R9 "      # Verifies every listed file exists, is non-empty, and geo files are >= 1024 bytes.$\r$\n"
  FileWriteUTF16LE $R9 "      $$root = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$root -or -not [System.IO.Directory]::Exists($$root)) { Emit 'PAYLOAD_ROOT_MISSING'; exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "      $$errors = New-Object System.Collections.ArrayList$\r$\n"
  FileWriteUTF16LE $R9 "      for ($$i = 1; $$i -lt $$script:Lines.Count; $$i++) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$rel = $$script:Lines[$$i].Trim()$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$rel -eq '') { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$rel.Contains('..')) { [void]$$errors.Add(('BAD_REL:' + $$rel)); continue }$\r$\n"
  FileWriteUTF16LE $R9 "        $$p = Join-Path $$root $$rel$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not [System.IO.File]::Exists($$p)) { [void]$$errors.Add(('MISSING:' + $$rel)); continue }$\r$\n"
  FileWriteUTF16LE $R9 "        $$len = (Get-Item -LiteralPath $$p -Force).Length$\r$\n"
  FileWriteUTF16LE $R9 "        $$minLen = 1$\r$\n"
  FileWriteUTF16LE $R9 "        $$leaf = [System.IO.Path]::GetFileName($$rel).ToLowerInvariant()$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$leaf -in @('geoip.metadb','geoip.dat','geosite.dat','country.mmdb','asn.mmdb')) { $$minLen = 1024 }$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$len -lt $$minLen) { [void]$$errors.Add(('TOO_SMALL:' + $$rel)) }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$errors.Count -gt 0) { Emit ('PAYLOAD_INVALID ' + ($$errors -join ',')); exit 2 }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit 'PAYLOAD_OK'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'files-match' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0] = staging root; Lines[1] = installed root; Lines[2..] = relative paths.$\r$\n"
  FileWriteUTF16LE $R9 "      # Every staged file must exist and installed counterpart must exist with exact same byte length.$\r$\n"
  FileWriteUTF16LE $R9 "      $$srcRoot = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      $$dstRoot = Get-NormalizedPath $$script:Lines[1]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$srcRoot -or $$null -eq $$dstRoot) { Emit 'BAD_ROOT'; exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "      $$errors = New-Object System.Collections.ArrayList$\r$\n"
  FileWriteUTF16LE $R9 "      for ($$i = 2; $$i -lt $$script:Lines.Count; $$i++) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$rel = $$script:Lines[$$i].Trim()$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$rel -eq '') { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$rel.Contains('..')) { [void]$$errors.Add(('BAD_REL:' + $$rel)); continue }$\r$\n"
  FileWriteUTF16LE $R9 "        $$s = Join-Path $$srcRoot $$rel$\r$\n"
  FileWriteUTF16LE $R9 "        $$d = Join-Path $$dstRoot $$rel$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not [System.IO.File]::Exists($$d)) { [void]$$errors.Add(('MISSING:' + $$rel)); continue }$\r$\n"
  FileWriteUTF16LE $R9 "        $$sl = (Get-Item -LiteralPath $$s -Force).Length$\r$\n"
  FileWriteUTF16LE $R9 "        $$dl = (Get-Item -LiteralPath $$d -Force).Length$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$sl -ne $$dl -or $$dl -eq 0) { [void]$$errors.Add(('SIZE_DIFF:' + $$rel)) }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$errors.Count -gt 0) { Emit ('MISMATCH ' + ($$errors -join ',')); exit 2 }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit 'ALL_MATCH'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'install-payload' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0] = staging payload root (pre-extracted by NSIS into $$PLUGINSDIR).$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[1] = target install root ($$INSTDIR).$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[2..] = relative paths to install (explicit whitelist; geo files handled by geo rule).$\r$\n"
  FileWriteUTF16LE $R9 "      # Phase 1: verify staging payload completeness (zero target changes on failure).$\r$\n"
  FileWriteUTF16LE $R9 "      # Phase 2: preflight writability/lock of every existing target file BEFORE touching any file.$\r$\n"
  FileWriteUTF16LE $R9 "      # Phase 3: copy each file to <target>.aether-tmp, verify length, then atomically replace.$\r$\n"
  FileWriteUTF16LE $R9 "      $$srcRoot = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      $$dstRoot = Get-NormalizedPath $$script:Lines[1]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$srcRoot -or $$null -eq $$dstRoot) { Fail 70 'Invalid payload root.' }$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not [System.IO.Directory]::Exists($$srcRoot)) { Emit 'SRC_ROOT_MISSING'; exit 2 }$\r$\n"
  FileWriteUTF16LE $R9 "      if (Test-IsProtectedDir $$dstRoot) { Emit 'UNSAFE_DST'; exit 2 }$\r$\n"
  FileWriteUTF16LE $R9 "      $$rels = @()$\r$\n"
  FileWriteUTF16LE $R9 "      for ($$i = 2; $$i -lt $$script:Lines.Count; $$i++) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$r = $$script:Lines[$$i].Trim()$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$r -eq '') { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$r.Contains('..')) { Fail 71 'Unsafe relative path.' }$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$r.StartsWith('@DIR:')) {$\r$\n"
  FileWriteUTF16LE $R9 "          $$subRel = $$r.Substring(5).Replace('/', '\').TrimEnd('\')$\r$\n"
  FileWriteUTF16LE $R9 "          $$subAbs = Join-Path $$srcRoot $$subRel$\r$\n"
  FileWriteUTF16LE $R9 "          if (-not [System.IO.Directory]::Exists($$subAbs)) { Emit ('SRC_DIR_MISSING ' + $$subRel); exit 3 }$\r$\n"
  FileWriteUTF16LE $R9 "          foreach ($$f in @(Get-ChildItem -LiteralPath $$subAbs -Recurse -Force -File)) {$\r$\n"
  FileWriteUTF16LE $R9 "            $$sub = $$subRel + '\' + $$f.FullName.Substring($$subAbs.Length).TrimStart('\')$\r$\n"
  FileWriteUTF16LE $R9 "            $$rels += $$sub$\r$\n"
  FileWriteUTF16LE $R9 "          }$\r$\n"
  FileWriteUTF16LE $R9 "        } else {$\r$\n"
  FileWriteUTF16LE $R9 "          $$rels += $$r.Replace('/', '\')$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$plan = New-Object System.Collections.ArrayList$\r$\n"
  FileWriteUTF16LE $R9 "      foreach ($$rel in $$rels) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$s = Join-Path $$srcRoot $$rel$\r$\n"
  FileWriteUTF16LE $R9 "        $$d = Join-Path $$dstRoot $$rel$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not [System.IO.File]::Exists($$s)) { Emit ('SRC_MISSING ' + $$rel); exit 3 }$\r$\n"
  FileWriteUTF16LE $R9 "        $$sl = (Get-Item -LiteralPath $$s -Force).Length$\r$\n"
  FileWriteUTF16LE $R9 "        $$leaf = [System.IO.Path]::GetFileName($$rel).ToLowerInvariant()$\r$\n"
  FileWriteUTF16LE $R9 "        $$isGeo = ($$leaf -in @('geoip.metadb','geoip.dat','geosite.dat','country.mmdb','asn.mmdb'))$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$sl -eq 0 -or ($$isGeo -and $$sl -lt 1024)) { Emit ('SRC_TOO_SMALL ' + $$rel); exit 3 }$\r$\n"
  FileWriteUTF16LE $R9 "        $$copy = $$true$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$isGeo -and [System.IO.File]::Exists($$d)) {$\r$\n"
  FileWriteUTF16LE $R9 "          try {$\r$\n"
  FileWriteUTF16LE $R9 "            if ((Get-Item -LiteralPath $$d -Force).Length -ge 1024) { $$copy = $$false }$\r$\n"
  FileWriteUTF16LE $R9 "          } catch { Emit ('LOCKED ' + $$rel); exit 4 }$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "        [void]$$plan.Add(@{ Rel = $$rel; Src = $$s; Dst = $$d; Copy = $$copy; Len = $$sl })$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      # Preflight destination dir + every target file that would be written.$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        [void][System.IO.Directory]::CreateDirectory($$dstRoot)$\r$\n"
  FileWriteUTF16LE $R9 "      } catch { Emit ('DST_DIR_UNWRITABLE ' + ($$_.Exception.Message -replace '[\r\n]', ' ')); exit 5 }$\r$\n"
  FileWriteUTF16LE $R9 "      foreach ($$item in $$plan) {$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not $$item.Copy) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        $$d = $$item.Dst$\r$\n"
  FileWriteUTF16LE $R9 "        $$parent = [System.IO.Path]::GetDirectoryName($$d)$\r$\n"
  FileWriteUTF16LE $R9 "        try { [void][System.IO.Directory]::CreateDirectory($$parent) } catch { Emit ('PARENT_UNWRITABLE ' + $$item.Rel); exit 5 }$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$SkipLockProbe) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        if ([System.IO.File]::Exists($$d)) {$\r$\n"
  FileWriteUTF16LE $R9 "          $$fs = $$null$\r$\n"
  FileWriteUTF16LE $R9 "          try {$\r$\n"
  FileWriteUTF16LE $R9 "            $$fs = [System.IO.File]::Open($$d, [System.IO.FileMode]::Open, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)$\r$\n"
  FileWriteUTF16LE $R9 "          } catch {$\r$\n"
  FileWriteUTF16LE $R9 "            Emit ('LOCKED ' + $$item.Rel)$\r$\n"
  FileWriteUTF16LE $R9 "            exit 4$\r$\n"
  FileWriteUTF16LE $R9 "          } finally { if ($$null -ne $$fs) { $$fs.Dispose() } }$\r$\n"
  FileWriteUTF16LE $R9 "        } else {$\r$\n"
  FileWriteUTF16LE $R9 "          $$probe = Join-Path $$parent ('.aether-wtest-' + [Guid]::NewGuid().ToString('N') + '.tmp')$\r$\n"
  FileWriteUTF16LE $R9 "          try {$\r$\n"
  FileWriteUTF16LE $R9 "            $$ws = [System.IO.File]::Open($$probe, [System.IO.FileMode]::CreateNew, [System.IO.FileAccess]::Write, [System.IO.FileShare]::None)$\r$\n"
  FileWriteUTF16LE $R9 "            $$ws.Dispose()$\r$\n"
  FileWriteUTF16LE $R9 "            Remove-Item -LiteralPath $$probe -Force -ErrorAction SilentlyContinue$\r$\n"
  FileWriteUTF16LE $R9 "          } catch { Emit ('DIR_UNWRITABLE ' + $$item.Rel); exit 5 }$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      # Write all files to temp names first, then swap with backups for rollback.$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$CheckOnly) {$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'PREFLIGHT_OK'$\r$\n"
  FileWriteUTF16LE $R9 "        exit 0$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$tmpFiles = New-Object System.Collections.ArrayList$\r$\n"
  FileWriteUTF16LE $R9 "      foreach ($$item in $$plan) {$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not $$item.Copy) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "        $$tmp = $$item.Dst + '.aether-tmp'$\r$\n"
  FileWriteUTF16LE $R9 "        try {$\r$\n"
  FileWriteUTF16LE $R9 "          [System.IO.File]::Copy($$item.Src, $$tmp, $$true)$\r$\n"
  FileWriteUTF16LE $R9 "          if ((Get-Item -LiteralPath $$tmp -Force).Length -ne $$item.Len) {$\r$\n"
  FileWriteUTF16LE $R9 "            Remove-Item -LiteralPath $$tmp -Force -ErrorAction SilentlyContinue$\r$\n"
  FileWriteUTF16LE $R9 "            Emit ('TMP_SIZE_MISMATCH ' + $$item.Rel)$\r$\n"
  FileWriteUTF16LE $R9 "            exit 6$\r$\n"
  FileWriteUTF16LE $R9 "          }$\r$\n"
  FileWriteUTF16LE $R9 "          [void]$$tmpFiles.Add(@{ Tmp = $$tmp; Dst = $$item.Dst; Rel = $$item.Rel })$\r$\n"
  FileWriteUTF16LE $R9 "        } catch {$\r$\n"
  FileWriteUTF16LE $R9 "          Remove-Item -LiteralPath $$tmp -Force -ErrorAction SilentlyContinue$\r$\n"
  FileWriteUTF16LE $R9 "          Emit ('STAGE_COPY_FAILED ' + $$item.Rel)$\r$\n"
  FileWriteUTF16LE $R9 "          exit 6$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$backups = New-Object System.Collections.ArrayList$\r$\n"
  FileWriteUTF16LE $R9 "      $$applied = New-Object System.Collections.ArrayList$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        foreach ($$t in $$tmpFiles) {$\r$\n"
  FileWriteUTF16LE $R9 "          $$bak = $$t.Dst + '.aether-bak'$\r$\n"
  FileWriteUTF16LE $R9 "          if (Test-Path -LiteralPath $$bak) { Remove-Item -LiteralPath $$bak -Force -ErrorAction Stop }$\r$\n"
  FileWriteUTF16LE $R9 "          $$hadOld = [System.IO.File]::Exists($$t.Dst)$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$hadOld) { [System.IO.File]::Move($$t.Dst, $$bak) }$\r$\n"
  FileWriteUTF16LE $R9 "          [void]$$backups.Add(@{ Dst = $$t.Dst; Bak = $$bak; HadOld = $$hadOld })$\r$\n"
  FileWriteUTF16LE $R9 "          [System.IO.File]::Move($$t.Tmp, $$t.Dst)$\r$\n"
  FileWriteUTF16LE $R9 "          [void]$$applied.Add($$t.Dst)$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "      } catch {$\r$\n"
  FileWriteUTF16LE $R9 "        # Rollback already-replaced files best-effort so target is not left half-upgraded.$\r$\n"
  FileWriteUTF16LE $R9 "        for ($$k = $$backups.Count - 1; $$k -ge 0; $$k--) {$\r$\n"
  FileWriteUTF16LE $R9 "          $$b = $$backups[$$k]$\r$\n"
  FileWriteUTF16LE $R9 "          try {$\r$\n"
  FileWriteUTF16LE $R9 "            if ($$b.HadOld -and (Test-Path -LiteralPath $$b.Bak)) {$\r$\n"
  FileWriteUTF16LE $R9 "              if (Test-Path -LiteralPath $$b.Dst) { Remove-Item -LiteralPath $$b.Dst -Force -ErrorAction SilentlyContinue }$\r$\n"
  FileWriteUTF16LE $R9 "              [System.IO.File]::Move($$b.Bak, $$b.Dst)$\r$\n"
  FileWriteUTF16LE $R9 "            } elseif (-not $$b.HadOld -and (Test-Path -LiteralPath $$b.Dst)) {$\r$\n"
  FileWriteUTF16LE $R9 "              Remove-Item -LiteralPath $$b.Dst -Force -ErrorAction SilentlyContinue$\r$\n"
  FileWriteUTF16LE $R9 "            }$\r$\n"
  FileWriteUTF16LE $R9 "          } catch {}$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "        Emit ('COMMIT_FAILED ' + ($$_.Exception.Message -replace '[\r\n]', ' '))$\r$\n"
  FileWriteUTF16LE $R9 "        exit 7$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      # Success: remove backups.$\r$\n"
  FileWriteUTF16LE $R9 "      foreach ($$b in $$backups) {$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$b.HadOld -and (Test-Path -LiteralPath $$b.Bak)) { Remove-Item -LiteralPath $$b.Bak -Force -ErrorAction SilentlyContinue }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit ('INSTALLED_FILES ' + $$tmpFiles.Count)$\r$\n"
  FileWriteUTF16LE $R9 "      exit 0$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'uninstall-check' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Confirms target is a genuine Aether Clash install directory (never a foreign folder / protected root).$\r$\n"
  FileWriteUTF16LE $R9 "      $$dir = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$dir) { Emit 'UNSAFE'; exit 2 }$\r$\n"
  FileWriteUTF16LE $R9 "      if (Test-IsProtectedDir $$dir) { Emit 'UNSAFE'; exit 2 }$\r$\n"
  FileWriteUTF16LE $R9 "      $$kind = Get-DirOwnershipKind $$dir$\r$\n"
  FileWriteUTF16LE $R9 "      $$hasUninst = Test-Path -LiteralPath (Join-Path $$dir 'Uninstall.exe') -PathType Leaf$\r$\n"
  FileWriteUTF16LE $R9 "      $$hasMarker = Test-Path -LiteralPath (Join-Path $$dir '.aether-clash-install') -PathType Leaf$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$kind -eq 1 -and ($$hasUninst -or $$hasMarker)) { Emit 'INSTALL_DIR'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit 'NOT_INSTALL_DIR'$\r$\n"
  FileWriteUTF16LE $R9 "      exit 1$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'check-autostart' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0] = expected full path of AetherClash.exe for this install dir.$\r$\n"
  FileWriteUTF16LE $R9 "      # Returns 0 ONLY if HKCU\...\Run\AetherClash exists, is a string, and points to that exact exe.$\r$\n"
  FileWriteUTF16LE $R9 "      # Returns 1 if value absent or points elsewhere. Returns 2 on unreadable/invalid type.$\r$\n"
  FileWriteUTF16LE $R9 "      $$expected = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$expected) { Fail 12 'Invalid expected autostart exe path.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$base = $$null; $$key = $$null$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        $$base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, [Microsoft.Win32.RegistryView]::Default)$\r$\n"
  FileWriteUTF16LE $R9 "        $$key = $$base.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Run', $$false)$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$null -eq $$key) { Emit 'RUN_KEY_ABSENT'; exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "        $$names = @($$key.GetValueNames())$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$names -notcontains 'AetherClash') { Emit 'VALUE_ABSENT'; exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "        $$kind = $$key.GetValueKind('AetherClash')$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$kind -ne [Microsoft.Win32.RegistryValueKind]::String -and $$kind -ne [Microsoft.Win32.RegistryValueKind]::ExpandString) {$\r$\n"
  FileWriteUTF16LE $R9 "          Emit 'BAD_VALUE_KIND'$\r$\n"
  FileWriteUTF16LE $R9 "          exit 2$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "        $$val = $$key.GetValue('AetherClash', $$null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$null -eq $$val -or [string]::IsNullOrWhiteSpace([string]$$val)) { Emit 'EMPTY_VALUE'; exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "        $$s = ([string]$$val).Trim()$\r$\n"
  FileWriteUTF16LE $R9 "        $$normRaw = Get-NormalizedPath $$s$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$null -ne $$normRaw -and [string]::Equals($$normRaw, $$expected, [System.StringComparison]::OrdinalIgnoreCase)) {$\r$\n"
  FileWriteUTF16LE $R9 "          Emit 'AUTOSTART_MATCH'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "        $$ext = Extract-ExeFromCommand $$s$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$null -ne $$ext -and [string]::Equals($$ext, $$expected, [System.StringComparison]::OrdinalIgnoreCase)) {$\r$\n"
  FileWriteUTF16LE $R9 "          Emit 'AUTOSTART_MATCH'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'AUTOSTART_OTHER'$\r$\n"
  FileWriteUTF16LE $R9 "        exit 1$\r$\n"
  FileWriteUTF16LE $R9 "      } catch {$\r$\n"
  FileWriteUTF16LE $R9 "        Emit ('AUTOSTART_READ_ERROR ' + ($$_.Exception.Message -replace '[\r\n]', ' '))$\r$\n"
  FileWriteUTF16LE $R9 "        exit 2$\r$\n"
  FileWriteUTF16LE $R9 "      } finally { if ($$null -ne $$key) { $$key.Dispose() }; if ($$null -ne $$base) { $$base.Dispose() } }$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'reg-owner-check' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0] = $$INSTDIR being uninstalled; Lines[1] = 'uninstall-key' or 'install-dir'.$\r$\n"
  FileWriteUTF16LE $R9 "      # Exit 0 only when the shared HKCU registration belongs to this exact install dir.$\r$\n"
  FileWriteUTF16LE $R9 "      $$dir = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$dir) { Emit 'INVALID_DIR'; exit 2 }$\r$\n"
  FileWriteUTF16LE $R9 "      $$which = $$script:Lines[1]$\r$\n"
  FileWriteUTF16LE $R9 "      $$bs = [string][char]92$\r$\n"
  FileWriteUTF16LE $R9 "      $$expectedUn = $$dir + $$bs + 'Uninstall.exe'$\r$\n"
  FileWriteUTF16LE $R9 "      $$expectedApp = $$dir + $$bs + 'AetherClash.exe'$\r$\n"
  FileWriteUTF16LE $R9 "      $$sub = ''$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$which -eq 'uninstall-key') { $$sub = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\AetherClash' }$\r$\n"
  FileWriteUTF16LE $R9 "      elseif ($$which -eq 'install-dir') { $$sub = 'Software\AetherClash' }$\r$\n"
  FileWriteUTF16LE $R9 "      else { Fail 13 'Invalid reg-owner-check target.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$base = $$null; $$key = $$null$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        $$base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, [Microsoft.Win32.RegistryView]::Default)$\r$\n"
  FileWriteUTF16LE $R9 "        $$key = $$base.OpenSubKey($$sub, $$false)$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$null -eq $$key) { Emit 'KEY_ABSENT'; exit 1 }$\r$\n"
  FileWriteUTF16LE $R9 "        $$matched = $$false$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$which -eq 'uninstall-key') {$\r$\n"
  FileWriteUTF16LE $R9 "          foreach ($$name in @('InstallLocation', 'UninstallString', 'DisplayIcon')) {$\r$\n"
  FileWriteUTF16LE $R9 "            if (@($$key.GetValueNames()) -notcontains $$name) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "            $$k = $$key.GetValueKind($$name)$\r$\n"
  FileWriteUTF16LE $R9 "            if ($$k -ne [Microsoft.Win32.RegistryValueKind]::String -and $$k -ne [Microsoft.Win32.RegistryValueKind]::ExpandString) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "            $$v = $$key.GetValue($$name, '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)$\r$\n"
  FileWriteUTF16LE $R9 "            if ($$null -eq $$v) { continue }$\r$\n"
  FileWriteUTF16LE $R9 "            $$sv = ([string]$$v).Trim()$\r$\n"
  FileWriteUTF16LE $R9 "            if ($$name -eq 'InstallLocation') {$\r$\n"
  FileWriteUTF16LE $R9 "              $$nd = Get-NormalizedPath $$sv$\r$\n"
  FileWriteUTF16LE $R9 "              if ($$null -ne $$nd -and [string]::Equals($$nd, $$dir, [System.StringComparison]::OrdinalIgnoreCase)) { $$matched = $$true }$\r$\n"
  FileWriteUTF16LE $R9 "            } else {$\r$\n"
  FileWriteUTF16LE $R9 "              $$ne = Extract-ExeFromCommand $$sv$\r$\n"
  FileWriteUTF16LE $R9 "              if ($$null -ne $$ne -and ([string]::Equals($$ne, $$expectedUn, [System.StringComparison]::OrdinalIgnoreCase) -or [string]::Equals($$ne, $$expectedApp, [System.StringComparison]::OrdinalIgnoreCase))) { $$matched = $$true }$\r$\n"
  FileWriteUTF16LE $R9 "            }$\r$\n"
  FileWriteUTF16LE $R9 "          }$\r$\n"
  FileWriteUTF16LE $R9 "        } else {$\r$\n"
  FileWriteUTF16LE $R9 "          if (@($$key.GetValueNames()) -contains 'InstallDir') {$\r$\n"
  FileWriteUTF16LE $R9 "            $$v = $$key.GetValue('InstallDir', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)$\r$\n"
  FileWriteUTF16LE $R9 "            if ($$null -ne $$v) {$\r$\n"
  FileWriteUTF16LE $R9 "              $$nd = Get-NormalizedPath ([string]$$v)$\r$\n"
  FileWriteUTF16LE $R9 "              if ($$null -ne $$nd -and [string]::Equals($$nd, $$dir, [System.StringComparison]::OrdinalIgnoreCase)) { $$matched = $$true }$\r$\n"
  FileWriteUTF16LE $R9 "            }$\r$\n"
  FileWriteUTF16LE $R9 "          }$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$matched) { Emit 'REG_OWNER_MATCH'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'REG_OWNER_OTHER'$\r$\n"
  FileWriteUTF16LE $R9 "        exit 1$\r$\n"
  FileWriteUTF16LE $R9 "      } catch {$\r$\n"
  FileWriteUTF16LE $R9 "        Emit ('REG_READ_ERROR ' + ($$_.Exception.Message -replace '[\r\n]', ' '))$\r$\n"
  FileWriteUTF16LE $R9 "        exit 2$\r$\n"
  FileWriteUTF16LE $R9 "      } finally { if ($$null -ne $$key) { $$key.Dispose() }; if ($$null -ne $$base) { $$base.Dispose() } }$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'service-ours-state' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0] = expected full path of aether-service.exe for this install dir.$\r$\n"
  FileWriteUTF16LE $R9 "      # ABSENT (rc 0) | NOT_OURS (rc 3) | OURS_RUNNING (rc 10) | OURS_STOPPED (rc 20) | UNKNOWN (rc 4).$\r$\n"
  FileWriteUTF16LE $R9 "      $$expected = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$expected) { Fail 14 'Invalid expected service path.' }$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not (Test-ServiceRegistered)) { Emit 'ABSENT'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      $$curExe = Get-ServiceExePath$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$curExe) { Emit 'UNKNOWN'; exit 4 }$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not [string]::Equals($$curExe, $$expected, [System.StringComparison]::OrdinalIgnoreCase)) {$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'NOT_OURS'; exit 3$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$st = Get-ServiceState$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$st -eq 0 -or $$st -eq 1) { Emit 'OURS_STOPPED'; exit 20 }$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$st -ge 2 -and $$st -le 7) { Emit 'OURS_RUNNING'; exit 10 }$\r$\n"
  FileWriteUTF16LE $R9 "      Emit 'UNKNOWN'; exit 4$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'service-info' {$\r$\n"
  FileWriteUTF16LE $R9 "      $$reg = Test-ServiceRegistered$\r$\n"
  FileWriteUTF16LE $R9 "      $$imgExe = if ($$reg) { Get-ServiceExePath } else { $$null }$\r$\n"
  FileWriteUTF16LE $R9 "      $$st = Get-ServiceState$\r$\n"
  FileWriteUTF16LE $R9 "      Emit ('REGISTERED=' + $$reg.ToString())$\r$\n"
  FileWriteUTF16LE $R9 "      Emit ('IMAGE_EXE=' + $$(if ($$imgExe) { $$imgExe } else { '' }))$\r$\n"
  FileWriteUTF16LE $R9 "      Emit ('STATE=' + $$st)$\r$\n"
  FileWriteUTF16LE $R9 "      Emit ('ELEVATED=' + (Test-IsElevated).ToString())$\r$\n"
  FileWriteUTF16LE $R9 "      exit 0$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'service-remove' {$\r$\n"
  FileWriteUTF16LE $R9 "      $$expectedExe = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$expectedExe) { Fail 30 'Invalid expected service path.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$curExe = Get-ServiceExePath$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$curExe) {$\r$\n"
  FileWriteUTF16LE $R9 "        if (Test-ServiceRegistered) { Fail 31 'Service ImagePath is unreadable; refusing to remove an unverified service.' }$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'SERVICE_REMOVED'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not [string]::Equals($$curExe, $$expectedExe, [System.StringComparison]::OrdinalIgnoreCase)) {$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'NOT_OURS'; exit 3$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not (Test-IsElevated)) { Fail 1223 'Elevation required.' }$\r$\n"
  FileWriteUTF16LE $R9 "      # Stop service cleanly through SCM (sc.exe stop sends SERVICE_CONTROL_STOP to the service).$\r$\n"
  FileWriteUTF16LE $R9 "      $$st0 = Get-ServiceState$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$st0 -ne 0 -and $$st0 -ne 1) {$\r$\n"
  FileWriteUTF16LE $R9 "        [void](Invoke-ScExe @('stop', 'AetherClashTun'))$\r$\n"
  FileWriteUTF16LE $R9 "        for ($$i = 0; $$i -lt 40; $$i++) {$\r$\n"
  FileWriteUTF16LE $R9 "          $$stW = Get-ServiceState$\r$\n"
  FileWriteUTF16LE $R9 "          if ($$stW -eq 0 -or $$stW -eq 1) { break }$\r$\n"
  FileWriteUTF16LE $R9 "          Start-Sleep -Milliseconds 250$\r$\n"
  FileWriteUTF16LE $R9 "        }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$stNow = Get-ServiceState$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$stNow -ne 0 -and $$stNow -ne 1) { Fail 24 ('Service did not reach STOPPED (state ' + $$stNow + ').') }$\r$\n"
  FileWriteUTF16LE $R9 "      $$delRc = Invoke-ScExe @('delete', 'AetherClashTun')$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$delRc -ne 0 -and $$delRc -ne 1060) {$\r$\n"
  FileWriteUTF16LE $R9 "        # 1072 marked for deletion is also acceptable if it eventually unregisters$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$delRc -ne 1072) { Fail 22 ('sc.exe delete failed with exit code ' + $$delRc) }$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      for ($$i = 0; $$i -lt 40; $$i++) {$\r$\n"
  FileWriteUTF16LE $R9 "        if (-not (Test-ServiceRegistered) -and (Get-ServiceState) -eq 0) { Emit 'SERVICE_REMOVED'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "        Start-Sleep -Milliseconds 250$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      Fail 23 'Service is still registered after removal attempt.'$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'service-stop' {$\r$\n"
  FileWriteUTF16LE $R9 "      $$expectedExe = Get-NormalizedPath $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$expectedExe) { Fail 30 'Invalid expected service path.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$curExe = Get-ServiceExePath$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$null -eq $$curExe) { Emit 'SERVICE_ABSENT_OR_NOT_OURS'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not [string]::Equals($$curExe, $$expectedExe, [System.StringComparison]::OrdinalIgnoreCase)) {$\r$\n"
  FileWriteUTF16LE $R9 "        Emit 'SERVICE_ABSENT_OR_NOT_OURS'; exit 0$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$st = Get-ServiceState$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$st -eq 0 -or $$st -eq 1) { Emit 'SERVICE_ALREADY_STOPPED'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not (Test-IsElevated)) { Fail 1223 'Elevation required.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$stopRc = Invoke-ScExe @('stop', 'AetherClashTun')$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$stopRc -ne 0 -and $$stopRc -ne 1062 -and $$stopRc -ne 1060) {$\r$\n"
  FileWriteUTF16LE $R9 "        # 1062 = service has not been started$\r$\n"
  FileWriteUTF16LE $R9 "        Fail 33 ('sc.exe stop failed with exit code ' + $$stopRc)$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      for ($$i = 0; $$i -lt 40; $$i++) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$st = Get-ServiceState$\r$\n"
  FileWriteUTF16LE $R9 "        if ($$st -eq 0 -or $$st -eq 1) { Emit 'SERVICE_STOPPED'; exit 0 }$\r$\n"
  FileWriteUTF16LE $R9 "        Start-Sleep -Milliseconds 500$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      Fail 34 'Service did not stop within timeout.'$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    'run-elevated' {$\r$\n"
  FileWriteUTF16LE $R9 "      # Lines[0]=submode ('service-remove'|'service-stop'); Lines[1]=svc exe path; Lines[2]=child input file path$\r$\n"
  FileWriteUTF16LE $R9 "      $$subMode = $$script:Lines[0]$\r$\n"
  FileWriteUTF16LE $R9 "      if ($$subMode -ne 'service-remove' -and $$subMode -ne 'service-stop') { Fail 40 'Invalid submode.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$selfPath = $$MyInvocation.MyCommand.Path$\r$\n"
  FileWriteUTF16LE $R9 "      if ([string]::IsNullOrWhiteSpace($$selfPath) -or -not (Test-Path -LiteralPath $$selfPath)) {$\r$\n"
  FileWriteUTF16LE $R9 "        Fail 41 'Cannot locate helper script path.'$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      $$childIn = $$script:Lines[2]$\r$\n"
  FileWriteUTF16LE $R9 "      if (-not (Test-Path -LiteralPath $$childIn -PathType Leaf)) { Fail 42 'Child input file missing.' }$\r$\n"
  FileWriteUTF16LE $R9 "      $$q = [string][char]34$\r$\n"
  FileWriteUTF16LE $R9 "      $$bs = [string][char]92$\r$\n"
  FileWriteUTF16LE $R9 "      $$psExe = $$env:SystemRoot + $$bs + 'System32' + $$bs + 'WindowsPowerShell' + $$bs + 'v1.0' + $$bs + 'powershell.exe'$\r$\n"
  FileWriteUTF16LE $R9 "      $$argLine = '-NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File ' + $$q + $$selfPath + $$q + ' -Mode ' + $$subMode + ' -InputFile ' + $$q + $$childIn + $$q$\r$\n"
  FileWriteUTF16LE $R9 "      if (Test-IsElevated) {$\r$\n"
  FileWriteUTF16LE $R9 "        $$p = Start-Process -FilePath $$psExe -ArgumentList $$argLine -WindowStyle Hidden -Wait -PassThru$\r$\n"
  FileWriteUTF16LE $R9 "        exit $$p.ExitCode$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      try {$\r$\n"
  FileWriteUTF16LE $R9 "        $$p = Start-Process -FilePath $$psExe -ArgumentList $$argLine -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ErrorAction Stop$\r$\n"
  FileWriteUTF16LE $R9 "      } catch {$\r$\n"
  FileWriteUTF16LE $R9 "        Fail 1223 ('Elevation declined or failed: ' + $$_.Exception.Message)$\r$\n"
  FileWriteUTF16LE $R9 "      }$\r$\n"
  FileWriteUTF16LE $R9 "      exit $$p.ExitCode$\r$\n"
  FileWriteUTF16LE $R9 "    }$\r$\n"
  FileWriteUTF16LE $R9 "    default { Fail 50 ('Unknown mode: ' + $$Mode) }$\r$\n"
  FileWriteUTF16LE $R9 "  }$\r$\n"
  FileWriteUTF16LE $R9 "} catch {$\r$\n"
  FileWriteUTF16LE $R9 "  Fail 99 ('Unhandled helper error: ' + $$_.Exception.Message)$\r$\n"
  FileWriteUTF16LE $R9 "}$\r$\n"
  FileClose $R9
!macroend

; ---------------------------------------------------------------------------
; Helper invocation utilities
; ---------------------------------------------------------------------------
Function InitHelper
  ${If} $HelperReady == 1
    Return
  ${EndIf}
  InitPluginsDir
  !insertmacro AETHER_WRITE_HELPER
  StrCpy $PsExePath "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  ${IfNot} ${FileExists} "$PsExePath"
    StrCpy $PsExePath "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  ${EndIf}
  ${IfNot} ${FileExists} "$PsExePath"
    StrCpy $PsExePath "powershell.exe"
  ${EndIf}
  StrCpy $HelperReady 1
FunctionEnd

!macro RUN_HELPER _MODE _INFILE _OUTRC _OUTTEXT
  ${If} "${_INFILE}" == ""
    nsExec::ExecToStack /TIMEOUT=120000 '"$PsExePath" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\aether-installer-helper.ps1" -Mode ${_MODE}'
  ${Else}
    nsExec::ExecToStack /TIMEOUT=120000 '"$PsExePath" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\aether-installer-helper.ps1" -Mode ${_MODE} -InputFile "${_INFILE}"'
  ${EndIf}
  Pop ${_OUTRC}
  Pop ${_OUTTEXT}
  ${If} ${_OUTRC} == "error"
    StrCpy ${_OUTRC} 99
  ${EndIf}
  ${If} ${_OUTRC} == "timeout"
    StrCpy ${_OUTRC} 99
  ${EndIf}
  ClearErrors
!macroend

!macro RUN_HELPER_EX _MODE _INFILE _OUTRC _OUTTEXT _EXTRA
  ${If} "${_INFILE}" == ""
    nsExec::ExecToStack /TIMEOUT=180000 '"$PsExePath" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\aether-installer-helper.ps1" -Mode ${_MODE} ${_EXTRA}'
  ${Else}
    nsExec::ExecToStack /TIMEOUT=180000 '"$PsExePath" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\aether-installer-helper.ps1" -Mode ${_MODE} -InputFile "${_INFILE}" ${_EXTRA}'
  ${EndIf}
  Pop ${_OUTRC}
  Pop ${_OUTTEXT}
  ${If} ${_OUTRC} == "error"
    StrCpy ${_OUTRC} 99
  ${EndIf}
  ${If} ${_OUTRC} == "timeout"
    StrCpy ${_OUTRC} 99
  ${EndIf}
  ClearErrors
!macroend

!macro WRITE_INPUT1 _INFILE _LINE1
  FileOpen $R8 "${_INFILE}" w
  FileWriteUTF16LE /BOM $R8 "${_LINE1}"
  FileWriteUTF16LE $R8 "$\r$\n"
  FileClose $R8
  ClearErrors
!macroend

!macro WRITE_INPUT2 _INFILE _LINE1 _LINE2
  FileOpen $R8 "${_INFILE}" w
  FileWriteUTF16LE /BOM $R8 "${_LINE1}"
  FileWriteUTF16LE $R8 "$\r$\n"
  FileWriteUTF16LE $R8 "${_LINE2}"
  FileWriteUTF16LE $R8 "$\r$\n"
  FileClose $R8
  ClearErrors
!macroend
Function CheckDirKind
  !insertmacro WRITE_INPUT1 "$PLUGINSDIR\dir-in.txt" "$INSTDIR"
  !insertmacro RUN_HELPER dir-check "$PLUGINSDIR\dir-in.txt" $0 $1
  ${If} $0 != 0
  ${AndIf} $0 != 1
  ${AndIf} $0 != 2
  ${AndIf} $0 != 3
  ${AndIf} $0 != 4
    StrCpy $0 99
  ${EndIf}
FunctionEnd

Function .onVerifyInstDir
  ; Detailed ownership / upgrade lock checks run in OnDirectoryLeave and again in SecMain.
FunctionEnd

Function OnDirectoryLeave
  Call CheckDirKind
  ${If} $0 == 0
    Return
  ${EndIf}
  ${If} $0 == 1
    Return
  ${EndIf}
  ${If} $0 == 2
    Return
  ${EndIf}
  ${If} $0 == 3
    MessageBox MB_ICONEXCLAMATION|MB_OK "$(ERR_DIR_FOREIGN)" /SD IDOK
  ${EndIf}
  ${If} $0 == 4
    MessageBox MB_ICONEXCLAMATION|MB_OK "$(ERR_DIR_UNSAFE)" /SD IDOK
  ${EndIf}
  MessageBox MB_ICONSTOP|MB_OK "$(ERR_DIR_CHECK)" /SD IDOK
  Abort
FunctionEnd
Function .onInit
  StrCpy $HelperReady 0
  StrCpy $PreviousInstallDir ""
  StrCpy $ExplicitDir "0"
  StrCpy $DefaultInstallDir "$LOCALAPPDATA\Programs\Aether Clash"
  ${IfNot} ${IsNativeAMD64}
    MessageBox MB_ICONSTOP|MB_OK "$(ERR_ARCH)" /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}
  Call InitHelper
  !insertmacro RUN_HELPER os-check "" $0 $1
  ${If} $0 != 0
    MessageBox MB_ICONSTOP|MB_OK "$(ERR_OS)" /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}
  ; Do not overwrite $INSTDIR here when /D= was passed on the command line: NSIS applies /D= after .onInit.
  ; Without /D= (fresh or normal GUI launch), inherit previous install location only if it is a known install dir.
  ReadRegStr $0 HKCU "${UNINST_KEY}" "InstallLocation"
  ${If} $0 == ""
    ReadRegStr $0 HKCU "${INSTALL_REG_KEY}" "InstallDir"
  ${EndIf}
  ${If} $0 != ""
    !insertmacro WRITE_INPUT1 "$PLUGINSDIR\prev-in.txt" "$0"
    !insertmacro RUN_HELPER dir-check "$PLUGINSDIR\prev-in.txt" $2 $3
    ${If} $2 == 1
      ; /D= (if supplied) overrides $INSTDIR after .onInit returns; otherwise inherit prior install dir.
      StrCpy $INSTDIR $0
    ${EndIf}
  ${EndIf}
FunctionEnd

Function EnsureAppClosed
  ${If} $HelperReady != 1
    Call InitHelper
  ${EndIf}
  ensure_retry:
  !insertmacro WRITE_INPUT2 "$PLUGINSDIR\close-in.txt" "$INSTDIR\${APP_EXE}" "15"
  !insertmacro RUN_HELPER close-app "$PLUGINSDIR\close-in.txt" $0 $1
  ${If} $0 == 0
    Return
  ${EndIf}
  IfSilent silent_fail
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(ERR_APP_RUNNING)" /SD IDCANCEL IDRETRY ensure_retry
  SetErrorLevel 2
  Quit
  silent_fail:
  DetailPrint "AetherClash.exe from install directory is still running; aborting safely."
  SetErrorLevel 2
  Quit
FunctionEnd

Function StopOwnServiceForInstall
  !insertmacro WRITE_INPUT1 "$PLUGINSDIR\svc-ours-in.txt" "$INSTDIR\${APP_SERVICE_EXE}"
  !insertmacro RUN_HELPER service-ours-state "$PLUGINSDIR\svc-ours-in.txt" $0 $1
  ${If} $0 == 10
    DetailPrint "Stopping this installation's TUN service..."
    stop_service_retry:
    FileOpen $R8 "$PLUGINSDIR\elev-in.txt" w
    FileWriteUTF16LE /BOM $R8 "service-stop"
    FileWriteUTF16LE $R8 "$\r$\n"
    FileWriteUTF16LE $R8 "$INSTDIR\${APP_SERVICE_EXE}"
    FileWriteUTF16LE $R8 "$\r$\n"
    FileWriteUTF16LE $R8 "$PLUGINSDIR\svc-stop-child.txt"
    FileWriteUTF16LE $R8 "$\r$\n"
    FileClose $R8
    !insertmacro WRITE_INPUT1 "$PLUGINSDIR\svc-stop-child.txt" "$INSTDIR\${APP_SERVICE_EXE}"
    !insertmacro RUN_HELPER run-elevated "$PLUGINSDIR\elev-in.txt" $0 $1
    ${If} $0 == 0
      DetailPrint "TUN service stopped."
    ${Else}
      IfSilent svc_stop_silent_fail
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(ERR_SERVICE_STOP)" /SD IDCANCEL IDRETRY stop_service_retry
      svc_stop_silent_fail:
      SetErrorLevel 2
      Quit
    ${EndIf}
  ${ElseIf} $0 == 4
    DetailPrint "Service state could not be determined; refusing to overwrite potentially locked service binary."
    SetErrorLevel 2
    Quit
  ${EndIf}
FunctionEnd

Function EnsureWebView2
  !insertmacro RUN_HELPER webview-status "" $0 $1
  ${If} $0 == 0
    DetailPrint "$(MSG_WEBVIEW_PRESENT)"
    Return
  ${EndIf}
  ${If} $0 != 1
    IfSilent webview_detect_silent
    MessageBox MB_ICONSTOP|MB_OK "$(ERR_WEBVIEW_DETECT)" /SD IDOK
    webview_detect_silent:
    SetErrorLevel 2
    Quit
  ${EndIf}

  DetailPrint "$(MSG_WEBVIEW_INSTALLING)"
  SetOutPath "$PLUGINSDIR\webview2"
  SetOverwrite on
  File /oname=MicrosoftEdgeWebView2RuntimeInstallerX64.exe "${WEBVIEW2_INSTALLER}"
  ExecWait '"$PLUGINSDIR\webview2\MicrosoftEdgeWebView2RuntimeInstallerX64.exe" /silent /install' $2
  DetailPrint "WebView2 installer exit code: $2"
  Delete "$PLUGINSDIR\webview2\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
  RMDir "$PLUGINSDIR\webview2"

  !insertmacro RUN_HELPER webview-status "" $0 $1
  ${If} $0 == 0
    DetailPrint "$(MSG_WEBVIEW_OK)"
    Return
  ${EndIf}
  ${If} $0 != 1
    IfSilent webview_post_detect_silent
    MessageBox MB_ICONSTOP|MB_OK "$(ERR_WEBVIEW_DETECT)" /SD IDOK
    webview_post_detect_silent:
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; Runtime still not detected after direct run: retry once with elevation via official offline installer.
  webview_elevate_loop:
  SetOutPath "$PLUGINSDIR\webview2"
  File /oname=MicrosoftEdgeWebView2RuntimeInstallerX64.exe "${WEBVIEW2_INSTALLER}"
  !insertmacro WRITE_INPUT1 "$PLUGINSDIR\wv-elev-in.txt" "$PLUGINSDIR\webview2\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
  !insertmacro RUN_HELPER run-elevated-webview "$PLUGINSDIR\wv-elev-in.txt" $2 $1
  Delete "$PLUGINSDIR\webview2\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
  RMDir "$PLUGINSDIR\webview2"

  !insertmacro RUN_HELPER webview-status "" $0 $1
  ${If} $0 == 0
    DetailPrint "$(MSG_WEBVIEW_OK)"
    Return
  ${EndIf}
  ${If} $0 != 1
    IfSilent webview_elev_detect_silent
    MessageBox MB_ICONSTOP|MB_OK "$(ERR_WEBVIEW_DETECT)" /SD IDOK
    webview_elev_detect_silent:
    SetErrorLevel 2
    Quit
  ${EndIf}
  IfSilent webview_elev_silent_fail
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(ERR_WEBVIEW_INSTALL)" /SD IDCANCEL IDRETRY webview_elevate_loop
  webview_elev_silent_fail:
  SetErrorLevel 2
  Quit
FunctionEnd



LangString ERR_PAYLOAD_INVALID ${LANG_SIMPCHINESE} "安装包内部载荷不完整或预检失败（$1）。$\r$\n为保护现有程序与数据，未修改安装目录，安装已中止。"
LangString ERR_PAYLOAD_INVALID ${LANG_ENGLISH} "Package payload is incomplete or failed preflight ($1).$\r$\nNothing was changed in your install folder. Setup aborted."

LangString ERR_PAYLOAD_LOCKED ${LANG_SIMPCHINESE} "目标文件被其他进程锁定或目录不可写（$1）。$\r$\n未替换任何现有程序文件。请关闭占用该文件的其他程序后重试，或检查文件夹权限。"
LangString ERR_PAYLOAD_LOCKED ${LANG_ENGLISH} "A target file is locked by another program or the folder is not writable ($1).$\r$\nNo existing program files were replaced. Please close any program using this folder (or fix folder permissions) and try again."

Section "$(SEC_MAIN_TITLE)" SecMain
  SectionIn RO

  Call InitHelper

  Call CheckDirKind
  ${If} $0 == 0
    Goto inst_dir_ok
  ${EndIf}
  ${If} $0 == 1
    Goto inst_dir_ok
  ${EndIf}
  ${If} $0 == 2
    Goto inst_dir_ok
  ${EndIf}
  DetailPrint "Install directory rejected by ownership/safety check (kind=$0)."
  ${If} $0 == 3
    MessageBox MB_ICONEXCLAMATION|MB_OK "$(ERR_DIR_FOREIGN)" /SD IDOK
  ${EndIf}
  ${If} $0 == 4
    MessageBox MB_ICONEXCLAMATION|MB_OK "$(ERR_DIR_UNSAFE)" /SD IDOK
  ${EndIf}
  MessageBox MB_ICONSTOP|MB_OK "$(ERR_DIR_CHECK)" /SD IDOK
  SetErrorLevel 2
  Quit
  inst_dir_ok:

  ; 2. Pre-extract and preflight the COMPLETE payload BEFORE touching running processes,
  ;    services, or any file in $INSTDIR.
  DetailPrint "Staging and verifying complete installation payload..."
  RMDir /r "$PLUGINSDIR\payload"
  SetOutPath "$PLUGINSDIR\payload"
  SetOverwrite on
  File "${STAGE_DIR}\${APP_EXE}"
  IfErrors payload_extract_failed
  File "${STAGE_DIR}\${APP_SERVICE_EXE}"
  IfErrors payload_extract_failed
  File "${STAGE_DIR}\LICENSE"
  IfErrors payload_extract_failed
  File "${STAGE_DIR}\THIRD-PARTY-NOTICES.md"
  IfErrors payload_extract_failed
  SetOutPath "$PLUGINSDIR\payload\data\cores"
  File /r "${STAGE_DIR}\data\cores\*.*"
  IfErrors payload_extract_failed
  SetOutPath "$PLUGINSDIR\payload\data"
  File "${STAGE_DIR}\data\${GEO1}"
  IfErrors payload_extract_failed
  File "${STAGE_DIR}\data\${GEO2}"
  IfErrors payload_extract_failed
  File "${STAGE_DIR}\data\${GEO3}"
  IfErrors payload_extract_failed
  File "${STAGE_DIR}\data\${GEO4}"
  IfErrors payload_extract_failed
  File "${STAGE_DIR}\data\${GEO5}"
  IfErrors payload_extract_failed

  FileOpen $R7 "$PLUGINSDIR\payload-list.txt" w
  IfErrors payload_extract_failed
  FileWriteUTF16LE /BOM $R7 "$PLUGINSDIR\payload"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "$INSTDIR"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "${APP_EXE}"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "${APP_SERVICE_EXE}"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "LICENSE"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "THIRD-PARTY-NOTICES.md"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "@DIR:data/cores"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "data/${GEO1}"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "data/${GEO2}"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "data/${GEO3}"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "data/${GEO4}"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "data/${GEO5}"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileClose $R7

  ; Phase A: zero-side-effect preflight (checks payload completeness AND destination locks/writability).
  !insertmacro RUN_HELPER_EX install-payload "$PLUGINSDIR\payload-list.txt" $0 $1 "-CheckOnly -SkipLockProbe"
  ${If} $0 != 0
    DetailPrint "Payload preflight failed: $1"
    RMDir /r "$PLUGINSDIR\payload"
    IfSilent payload_preflight_silent
    ${If} $0 == 4
      MessageBox MB_ICONSTOP|MB_OK "$(ERR_PAYLOAD_LOCKED)" /SD IDOK
    ${Else}
      MessageBox MB_ICONSTOP|MB_OK "$(ERR_PAYLOAD_INVALID)" /SD IDOK
    ${EndIf}
    payload_preflight_silent:
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; 3. WebView2 runtime (skip if installed, install offline if absent, fail explicitly otherwise).
  Call EnsureWebView2

  ; 4. Gracefully close running instance from THIS install folder only (never force-kill).
  Call EnsureAppClosed

  ; 5. Stop only this folder's TUN service if running (unlocks aether-service.exe).
  Call StopOwnServiceForInstall

  ; 6a. Re-check target file locks AFTER graceful close/service stop, BEFORE writing any file.
  ;      If an external process locks AetherClash.exe or another payload file, exit non-zero (2) untouched.
  !insertmacro RUN_HELPER_EX install-payload "$PLUGINSDIR\payload-list.txt" $0 $1 "-CheckOnly"
  ${If} $0 != 0
    DetailPrint "Target lock check failed before write: rc=$0 $1"
    RMDir /r "$PLUGINSDIR\payload"
    IfSilent lock_check_silent
    ${If} $0 == 4
      MessageBox MB_ICONSTOP|MB_OK "$(ERR_PAYLOAD_LOCKED)" /SD IDOK
    ${Else}
      MessageBox MB_ICONSTOP|MB_OK "$(ERR_PAYLOAD_INVALID)" /SD IDOK
    ${EndIf}
    lock_check_silent:
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; 6b. Commit staged payload atomically (temp files + backup rollback). Never wipes $INSTDIR\data.
  !insertmacro RUN_HELPER install-payload "$PLUGINSDIR\payload-list.txt" $0 $1
  RMDir /r "$PLUGINSDIR\payload"
  ${If} $0 != 0
    DetailPrint "Payload commit failed: $1"
    IfSilent payload_commit_silent
    ${If} $0 == 4
      MessageBox MB_ICONSTOP|MB_OK "$(ERR_PAYLOAD_LOCKED)" /SD IDOK
    ${Else}
      MessageBox MB_ICONSTOP|MB_OK "$(ERR_PAYLOAD_INVALID)" /SD IDOK
    ${EndIf}
    payload_commit_silent:
    SetErrorLevel 2
    Quit
  ${EndIf}
  ClearErrors

  ; Write installation marker.
  FileOpen $0 "$INSTDIR\${MARKER_FILE}" w
  IfErrors payload_marker_failed
  FileWrite $0 "AetherClash installation marker$\r$\n"
  FileClose $0
  Goto payload_marker_ok
  payload_marker_failed:
  IfSilent marker_fail_silent
  MessageBox MB_ICONSTOP|MB_OK "$(ERR_PAYLOAD_INVALID)" /SD IDOK
  marker_fail_silent:
  SetErrorLevel 2
  Quit
  payload_marker_ok:

  ; 7. Start Menu shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\$(UNINST_SHORTCUT).lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0

  ; 8. Uninstaller and HKCU registration (only HKCU; no HKLM needed for per-user app).
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "${INSTALL_REG_KEY}" "InstallDir" "$INSTDIR"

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
  Return

  payload_extract_failed:
  RMDir /r "$PLUGINSDIR\payload"
  IfSilent extract_fail_silent
  MessageBox MB_ICONSTOP|MB_OK "$(ERR_PAYLOAD_INVALID)" /SD IDOK
  extract_fail_silent:
  SetErrorLevel 2
  Quit
SectionEnd

Section "$(SEC_DESKTOP_TITLE)" SecDesktop
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "$(SEC_MAIN_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(SEC_DESKTOP_DESC)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  Call un.InitHelper

  ; 1. Hard safety gate: verify $INSTDIR is a genuine, non-system, non-symlink install folder.
  !insertmacro WRITE_INPUT1 "$PLUGINSDIR\un-check-in.txt" "$INSTDIR"
  !insertmacro RUN_HELPER uninstall-check "$PLUGINSDIR\un-check-in.txt" $0 $1
  ${If} $0 != 0
    IfSilent un_safe_abort_done
      MessageBox MB_ICONSTOP|MB_OK "$(MSG_UNINSTALL_SAFE_ABORT)" /SD IDOK
    un_safe_abort_done:
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; 2. Gracefully close only AetherClash.exe running from this folder (never kill by image name).
  Call un.EnsureAppClosed

  ; 3. Remove TUN service only if its ImagePath points to this install's aether-service.exe.
  un_svc_retry:
  !insertmacro WRITE_INPUT1 "$PLUGINSDIR\svc-ours-in.txt" "$INSTDIR\${APP_SERVICE_EXE}"
  !insertmacro RUN_HELPER service-ours-state "$PLUGINSDIR\svc-ours-in.txt" $0 $1
  ${If} $0 == 10
    ${OrIf} $0 == 20
    FileOpen $R8 "$PLUGINSDIR\elev-unsvc-in.txt" w
    FileWriteUTF16LE /BOM $R8 "service-remove"
    FileWriteUTF16LE $R8 "$\r$\n"
    FileWriteUTF16LE $R8 "$INSTDIR\${APP_SERVICE_EXE}"
    FileWriteUTF16LE $R8 "$\r$\n"
    FileWriteUTF16LE $R8 "$PLUGINSDIR\svc-un-child.txt"
    FileWriteUTF16LE $R8 "$\r$\n"
    FileClose $R8
    !insertmacro WRITE_INPUT1 "$PLUGINSDIR\svc-un-child.txt" "$INSTDIR\${APP_SERVICE_EXE}"
    !insertmacro RUN_HELPER run-elevated "$PLUGINSDIR\elev-unsvc-in.txt" $0 $1
    ${If} $0 != 0
      IfSilent un_svc_fail_silent
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(ERR_SERVICE_REMOVE_UN)" /SD IDCANCEL IDRETRY un_svc_retry
      un_svc_fail_silent:
      SetErrorLevel 2
      Quit
    ${EndIf}
  ${ElseIf} $0 == 4
    DetailPrint "TUN service registration could not be verified; aborting uninstall safely."
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; 4. Delete only program-owned files explicitly. Never RMDir /r "$INSTDIR" or user data.
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\${APP_SERVICE_EXE}"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\THIRD-PARTY-NOTICES.md"
  Delete "$INSTDIR\${MARKER_FILE}"
  Delete "$INSTDIR\aether-service.owner"
  Delete "$INSTDIR\Uninstall.exe"
  ${If} ${FileExists} "$INSTDIR\${APP_EXE}"
  ${OrIf} ${FileExists} "$INSTDIR\${APP_SERVICE_EXE}"
    DetailPrint "Program executables could not be removed (still locked); reporting failure."
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; 5. Remove only shortcuts whose target matches this install dir's exe/uninstaller.
  FileOpen $R7 "$PLUGINSDIR\sc-in.txt" w
  FileWriteUTF16LE /BOM $R7 "$INSTDIR\${APP_EXE}"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "$INSTDIR\Uninstall.exe"
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 ""
  FileWriteUTF16LE $R7 "$\r$\n"
  FileWriteUTF16LE $R7 "$DESKTOP\${APP_NAME}.lnk"
  FileWriteUTF16LE $R7 "$\r$\n"
  FindFirst $0 $1 "$SMPROGRAMS\${APP_NAME}\*.lnk"
  un_sc_loop:
    StrCmp $1 "" un_sc_done
    FileWriteUTF16LE $R7 "$SMPROGRAMS\${APP_NAME}\$1"
    FileWriteUTF16LE $R7 "$\r$\n"
    FindNext $0 $1
    Goto un_sc_loop
  un_sc_done:
  FindClose $0
  FileClose $R7
  !insertmacro RUN_HELPER clean-shortcuts "$PLUGINSDIR\sc-in.txt" $0 $1
  RMDir "$SMPROGRAMS\${APP_NAME}"

  ; 6. Autostart: remove HKCU Run\AetherClash ONLY when it points to THIS $INSTDIR\${APP_EXE}.
  !insertmacro WRITE_INPUT1 "$PLUGINSDIR\run-in.txt" "$INSTDIR\${APP_EXE}"
  !insertmacro RUN_HELPER check-autostart "$PLUGINSDIR\run-in.txt" $0 $1
  ${If} $0 == 0
    DeleteRegValue HKCU "${RUN_REG_KEY}" "AetherClash"
  ${Else}
    DetailPrint "Keeping HKCU Run AetherClash value (does not point to this installation)."
  ${EndIf}

  ; 7. Shared HKCU keys: remove only if they refer to this installation.
  !insertmacro WRITE_INPUT2 "$PLUGINSDIR\reg-in.txt" "$INSTDIR" "uninstall-key"
  !insertmacro RUN_HELPER reg-owner-check "$PLUGINSDIR\reg-in.txt" $0 $1
  ${If} $0 == 0
    DeleteRegKey HKCU "${UNINST_KEY}"
  ${EndIf}

  !insertmacro WRITE_INPUT2 "$PLUGINSDIR\reg-in.txt" "$INSTDIR" "install-dir"
  !insertmacro RUN_HELPER reg-owner-check "$PLUGINSDIR\reg-in.txt" $0 $1
  ${If} $0 == 0
    DeleteRegValue HKCU "${INSTALL_REG_KEY}" "InstallDir"
  ${EndIf}
  DeleteRegKey /ifempty HKCU "${INSTALL_REG_KEY}"

  ; 8. User data: remove only on explicit interactive Yes (silent mode preserves data).
  IfSilent skip_data_prompt
  MessageBox MB_YESNO|MB_ICONQUESTION "$(UNINST_REMOVE_DATA)" /SD IDNO IDNO skip_data_prompt
    RMDir /r "$INSTDIR\data"
  skip_data_prompt:

  ; 9. Remove install dir ONLY if now empty.
  RMDir "$INSTDIR"
SectionEnd

Function un.InitHelper
  InitPluginsDir
  !insertmacro AETHER_WRITE_HELPER
  StrCpy $PsExePath "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  ${IfNot} ${FileExists} "$PsExePath"
    StrCpy $PsExePath "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  ${EndIf}
  ${IfNot} ${FileExists} "$PsExePath"
    StrCpy $PsExePath "powershell.exe"
  ${EndIf}
FunctionEnd

Function un.EnsureAppClosed
  un_close_retry:
  FileOpen $R8 "$PLUGINSDIR\un-close-in.txt" w
  FileWriteUTF16LE /BOM $R8 "$INSTDIR\${APP_EXE}"
  FileWriteUTF16LE $R8 "$\r$\n"
  FileWriteUTF16LE $R8 "15"
  FileWriteUTF16LE $R8 "$\r$\n"
  FileClose $R8
  nsExec::ExecToStack /TIMEOUT=60000 '"$PsExePath" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\aether-installer-helper.ps1" -Mode close-app -InputFile "$PLUGINSDIR\un-close-in.txt"'
  Pop $0
  Pop $1
  ${If} $0 == 0
    Return
  ${EndIf}
  IfSilent un_close_silent_fail
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(ERR_APP_RUNNING)" /SD IDCANCEL IDRETRY un_close_retry
  SetErrorLevel 2
  Quit
  un_close_silent_fail:
  SetErrorLevel 2
  Quit
FunctionEnd
