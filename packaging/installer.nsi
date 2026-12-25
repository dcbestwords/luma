; Luma 启动器安装脚本（NSIS 3.x）
; 由 packaging/build.py 通过 makensis 生成安装包，命令行传入：
;   /DSTAGE_DIR=...  待安装文件目录（luma.exe、luma.ico、使用说明.txt）
;   /DOUT_FILE=...   输出安装包路径
;   /DAPP_VERSION=... 版本号

Unicode true
SetCompressor /SOLID lzma

!define APP_NAME "Luma 启动器"
!define APP_EXE "luma.exe"
!define APP_PUBLISHER "Luma"
!define APP_REGKEY "Software\Luma Launcher"
!define UNINST_REGKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\LumaLauncher"

!ifndef STAGE_DIR
  !error "STAGE_DIR 未定义"
!endif
!ifndef OUT_FILE
  !error "OUT_FILE 未定义"
!endif
!ifndef APP_VERSION
  !define APP_VERSION "0.0.0"
!endif

Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\Luma Launcher"
InstallDirRegKey HKCU "${APP_REGKEY}" "InstallDir"
; 安装到当前用户目录，不需要管理员权限
RequestExecutionLevel user
; 默认即当前用户上下文（$LOCALAPPDATA、$SMPROGRAMS、$DESKTOP 均指向当前用户）
ShowInstDetails show
ShowUninstDetails show

VIProductVersion "${APP_VERSION}.0"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "FileDescription" "${APP_NAME} 安装程序"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "LegalCopyright" "MIT License"

!include "MUI2.nsh"
!include "FileFunc.nsh"

!define MUI_ICON "${STAGE_DIR}\luma.ico"
!define MUI_UNICON "${STAGE_DIR}\luma.ico"
!define MUI_ABORTWARNING
!define MUI_WELCOMEFINISHPAGE_BITMAP "${STAGE_DIR}\welcome.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "${STAGE_DIR}\welcome.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP_NOSTRETCH
!define MUI_UNWELCOMEFINISHPAGE_BITMAP_NOSTRETCH
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "立即启动 ${APP_NAME}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"

; ----------------------------------------------------------------------------
; 安装
; ----------------------------------------------------------------------------
Section "${APP_NAME}（必需）" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  SetOverwrite on

  ; 覆盖安装时旧实例会占用 luma.exe；Luma 没有未保存状态，直接结束后再写入文件
  nsExec::ExecToLog 'taskkill /IM ${APP_EXE} /F'
  Sleep 500

  File "${STAGE_DIR}\${APP_EXE}"
  File "${STAGE_DIR}\luma.ico"
  File "${STAGE_DIR}\使用说明.txt"

  ; 卸载程序
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; 注册表：安装目录与卸载项
  WriteRegStr HKCU "${APP_REGKEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_REGKEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINST_REGKEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINST_REGKEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_REGKEY}" "DisplayIcon" "$INSTDIR\luma.ico"
  WriteRegStr HKCU "${UNINST_REGKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_REGKEY}" "UninstallString" "$\"$INSTDIR\Uninstall.exe$\""
  WriteRegStr HKCU "${UNINST_REGKEY}" "QuietUninstallString" "$\"$INSTDIR\Uninstall.exe$\" /S"
  WriteRegDWORD HKCU "${UNINST_REGKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_REGKEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINST_REGKEY}" "EstimatedSize" 10000

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINST_REGKEY}" "EstimatedSize" "$0"
SectionEnd

Section "开始菜单快捷方式" SecStartMenu
  CreateDirectory "$SMPROGRAMS\Luma 启动器"
  CreateShortCut "$SMPROGRAMS\Luma 启动器\Luma 启动器.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\luma.ico" 0 SW_SHOWNORMAL "" "启动 ${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\Luma 启动器\卸载 Luma 启动器.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\luma.ico" 0 SW_SHOWNORMAL "" "卸载 ${APP_NAME}"
SectionEnd

Section /o "桌面快捷方式" SecDesktop
  CreateShortCut "$DESKTOP\Luma 启动器.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\luma.ico" 0 SW_SHOWNORMAL "" "启动 ${APP_NAME}"
SectionEnd

Section /o "开机自动启动" SecAutostart
  ; 与程序内「通用 → 开机自启」写入同一个 Run 值，卸载时一并清理
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Luma" "$\"$INSTDIR\${APP_EXE}$\""
SectionEnd

Section -Post
  SetShellVarContext current
  ; 覆盖升级时刷新已存在的快捷方式图标
  IfFileExists "$DESKTOP\Luma 启动器.lnk" 0 +2
    CreateShortCut "$DESKTOP\Luma 启动器.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\luma.ico" 0 SW_SHOWNORMAL "" "启动 ${APP_NAME}"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "安装 ${APP_NAME} 主程序、图标与使用说明。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecStartMenu} "在开始菜单中创建「Luma 启动器」文件夹。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "在桌面上创建快捷方式。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} "登录 Windows 后自动在后台启动（可随时在设置中心关闭）。"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ----------------------------------------------------------------------------
; 卸载
; ----------------------------------------------------------------------------
Section "Uninstall"
  ; 结束可能正在运行的实例，避免文件被占用
  nsExec::ExecToLog 'taskkill /IM ${APP_EXE} /F'
  Sleep 800

  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\luma.ico"
  Delete "$INSTDIR\使用说明.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\Luma 启动器\Luma 启动器.lnk"
  Delete "$SMPROGRAMS\Luma 启动器\卸载 Luma 启动器.lnk"
  RMDir "$SMPROGRAMS\Luma 启动器"
  Delete "$DESKTOP\Luma 启动器.lnk"

  ; 开机自启项
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Luma"

  ; 卸载项与安装目录记录
  DeleteRegKey HKCU "${UNINST_REGKEY}"
  DeleteRegKey HKCU "${APP_REGKEY}"

  ; 用户数据默认保留；仅在用户明确选择时删除
  IfSilent SkipDataPrompt
  MessageBox MB_YESNO|MB_ICONQUESTION "是否同时删除个人数据（网址数据、使用记录、设置与图标缓存）？$\n$\n选择「否」将保留这些文件，以便日后重新安装后继续使用。" IDNO SkipDataDelete
  RMDir /r "$APPDATA\Luma"
SkipDataDelete:
SkipDataPrompt:
SectionEnd
