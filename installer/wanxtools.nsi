; WanXTools NSIS 安装脚本（按用户安装，无需管理员权限）
;
; 用法（在工作区根目录执行，脚本路径需为绝对路径，否则图标等相对资源会按脚本目录二次拼接）：
;   makensis /DVERSION=0.1.1 /DSOURCE_EXE=<WanxTools.exe 绝对路径> /DOUTPUT_DIR=<输出目录绝对路径> <安装脚本绝对路径>
; 产物：<输出目录>\WanXTools_<VERSION>_x64-setup.exe
;
; 运行数据（<安装目录>\data、<安装目录>\cache）与配置（%APPDATA%\WanxTools）位于用户目录，
; 安装与卸载默认不需要提权；卸载时可选择是否同时删除配置与数据。

Unicode true

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"

!define APP_NAME "WanXTools"
!define APP_DISPLAY_NAME "WanXTools 万象工具"
!define APP_PUBLISHER "WanXTools"
!define APP_EXE "WanxTools.exe"
!define APP_REG_KEY "Software\WanXTools"
!define UNINSTALL_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\WanXTools"
!define SINGLE_INSTANCE_MUTEX "Local\WanxTools.SingleInstance.Mutex"
!define INSTALLER_DIR "${__FILEDIR__}"

; 由命令行 /D 传入，未传入则报错，避免产物版本号与 Cargo.toml 脱节。
!ifndef VERSION
  !error "缺少 VERSION 定义，请传入 /DVERSION=<x.y.z>"
!endif
!ifndef SOURCE_EXE
  !define SOURCE_EXE "${INSTALLER_DIR}\..\target\release\WanxTools.exe"
!endif
!ifndef OUTPUT_DIR
  !define OUTPUT_DIR "${INSTALLER_DIR}\..\dist"
!endif

!ifdef INSTALLER_ICON
  !define ICON_FILE "${INSTALLER_ICON}"
!else
  !define ICON_FILE "${INSTALLER_DIR}\wanx.ico"
!endif

Name "${APP_DISPLAY_NAME}"
OutFile "${OUTPUT_DIR}\${APP_NAME}_${VERSION}_x64-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${APP_REG_KEY}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails nevershow
ShowUninstDetails nevershow
BrandingText "${APP_DISPLAY_NAME} ${VERSION}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=2052 "ProductName" "${APP_DISPLAY_NAME}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=2052 "FileDescription" "${APP_DISPLAY_NAME} 安装程序"
VIAddVersionKey /LANG=2052 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=2052 "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "Apache-2.0"

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_WELCOMEPAGE_TITLE "${APP_DISPLAY_NAME} 安装向导"
!define MUI_WELCOMEPAGE_TEXT "将安装 ${APP_DISPLAY_NAME} ${VERSION}（64 位）。$\r$\n$\r$\n程序安装到当前用户目录，无需管理员权限；配置与使用数据保存在用户目录中。$\r$\n$\r$\n点击「下一步」继续。"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "立即运行 ${APP_DISPLAY_NAME}"
!define MUI_FINISHPAGE_LINK "项目主页：github.com/wiainigi/wanxtools"
!define MUI_FINISHPAGE_LINK_LOCATION "https://github.com/wiainigi/wanxtools"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "SimpChinese"

; 检测程序是否正在运行（与程序内单实例互斥体同名），结果写入 VAR：1 = 正在运行。
!macro CHECK_RUNNING VAR
  System::Call 'kernel32::OpenMutexW(i 0x00100000, i 0, w "${SINGLE_INSTANCE_MUTEX}") p .r0'
  StrCpy ${VAR} 0
  ${If} $0 != 0
    System::Call 'kernel32::CloseHandle(p $0)'
    StrCpy ${VAR} 1
  ${EndIf}
!macroend

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "${APP_DISPLAY_NAME} 仅支持 64 位 Windows。"
    Abort
  ${EndIf}
  ; 仅本地打包冒烟测试使用：跳过运行中进程检查。
  !ifdef TEST_SKIP_RUNNING_CHECK
    Return
  !endif
check_running:
  !insertmacro CHECK_RUNNING $R9
  ${If} $R9 == 1
    ; 静默安装不弹窗，直接失败并交由调用方处理。
    IfSilent silent_abort
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "检测到 ${APP_DISPLAY_NAME} 正在运行。$\r$\n请先从托盘菜单退出程序，再点击「确定」继续安装。" IDOK check_running IDCANCEL abort_install
    Goto check_running
  ${EndIf}
  Return
silent_abort:
  SetErrorLevel 2
abort_install:
  Abort
FunctionEnd

Section "WanXTools" SecMain
  SetOutPath "$INSTDIR"
  SetOverwrite on

  ; 升级安装时保留已有的 data / cache 目录，仅替换可执行文件。
  File "${SOURCE_EXE}"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; 记录安装目录，供后续升级与卸载定位。
  WriteRegStr HKCU "${APP_REG_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${APP_REG_KEY}" "Version" "${VERSION}"

  ; 开始菜单快捷方式
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\卸载 ${APP_NAME}.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\uninstall.exe" 0

  ; 添加或删除程序（当前用户）登记项
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayName" "${APP_DISPLAY_NAME}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "NoRepair" 1

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "EstimatedSize" "$0"

  ; 通知资源管理器刷新图标与快捷方式缓存
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd

Function un.onInit
  !ifdef TEST_SKIP_RUNNING_CHECK
    Return
  !endif
check_running:
  !insertmacro CHECK_RUNNING $R9
  ${If} $R9 == 1
    IfSilent silent_abort
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "检测到 ${APP_DISPLAY_NAME} 正在运行。$\r$\n请先从托盘菜单退出程序，再点击「确定」继续卸载。" IDOK check_running IDCANCEL abort_uninstall
    Goto check_running
  ${EndIf}
  Return
silent_abort:
  SetErrorLevel 2
abort_uninstall:
  Abort
FunctionEnd

Section "Uninstall"
  ; 快捷方式与登记项总是清除。
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\卸载 ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  DeleteRegKey HKCU "${UNINSTALL_REG_KEY}"
  DeleteRegKey HKCU "${APP_REG_KEY}"

  ; 静默卸载默认保留用户配置与数据，避免自动化操作误删。
  IfSilent keep_data
  MessageBox MB_YESNO|MB_ICONQUESTION "是否同时删除 ${APP_DISPLAY_NAME} 的配置与数据？$\r$\n$\r$\n选择「否」将保留：$\r$\n  %APPDATA%\WanxTools（配置）$\r$\n  $INSTDIR\data、$INSTDIR\cache（数据与缓存）" IDNO keep_data

  ; 删除全部安装文件、配置与运行数据。
  RMDir /r "$INSTDIR"
  RMDir /r "$APPDATA\WanxTools"
  Goto done

keep_data:
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\uninstall.exe"
  ; 目录非空（保留 data / cache）时 RMDir 会安全失败，不会删除用户数据。
  RMDir "$INSTDIR"

done:
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd
