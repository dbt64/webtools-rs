Unicode true
RequestExecutionLevel user
!if "${WEBTOOLS_COMPRESSOR}" == "solid"
  SetCompressor /SOLID lzma
!else
  SetCompressor zlib
!endif
ShowInstDetails show
ShowUninstDetails show
SetOverwrite on

!include MUI2.nsh
!include FileFunc.nsh
!include LogicLib.nsh
!include StrFunc.nsh
!include nsDialogs.nsh
${StrStr}

!define PRODUCT_NAME "WebTools"
!define UNINSTALL_ROOT "Software\Microsoft\Windows\CurrentVersion\Uninstall"
!define UNINSTALL_KEY "${UNINSTALL_ROOT}\WebToolsNative"
!define LEGACY_PREVIEW_KEY "${UNINSTALL_ROOT}\WebToolsNativePhase4FTest"
!ifndef WEBTOOLS_TEST_KEY_NAME
  !define WEBTOOLS_TEST_KEY_NAME "WebToolsInstallerSmokeTest"
!endif
!define TEST_UNINSTALL_KEY "${UNINSTALL_ROOT}\${WEBTOOLS_TEST_KEY_NAME}"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"

!ifndef WEBTOOLS_PRODUCT_VERSION
  !error "WEBTOOLS_PRODUCT_VERSION must be provided by the build script."
!endif
!ifndef WEBTOOLS_FILE_VERSION
  !error "WEBTOOLS_FILE_VERSION must be provided by the build script."
!endif
!ifndef WEBTOOLS_CHANNEL
  !error "WEBTOOLS_CHANNEL must be provided by the build script."
!endif

Name "${PRODUCT_NAME}"
!if "${WEBTOOLS_CHANNEL}" == "stable"
  OutFile "WebTools-Setup-${WEBTOOLS_PRODUCT_VERSION}.exe"
!else
  OutFile "WebTools-Setup-${WEBTOOLS_PRODUCT_VERSION}-${WEBTOOLS_CHANNEL}.exe"
!endif
VIProductVersion "${WEBTOOLS_FILE_VERSION}"
VIAddVersionKey /LANG=2052 "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${WEBTOOLS_PRODUCT_VERSION}"
VIAddVersionKey /LANG=2052 "FileVersion" "${WEBTOOLS_FILE_VERSION}"
VIAddVersionKey /LANG=2052 "FileDescription" "WebTools Installer"
InstallDir "$LOCALAPPDATA\Programs\WebTools"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
Icon "stage\application\app.ico"
UninstallIcon "stage\application\app.ico"

!define MUI_ABORTWARNING
!define MUI_ICON "stage\application\app.ico"
!define MUI_UNICON "stage\application\app.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\WebTools.NativeHost.exe"
!define MUI_FINISHPAGE_RUN_TEXT "启动 WebTools"
!define MUI_PAGE_CUSTOMFUNCTION_PRE DirectoryPagePre
!insertmacro MUI_PAGE_DIRECTORY
Page custom UpdatePageCreate UpdatePageLeave
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
UninstPage custom un.ConfirmPageCreate un.ConfirmPageLeave
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Var IsTestInstall
Var WasAutoStartEnabled
Var ShouldCreateDesktopShortcut
Var UpdateStatus
Var UnDeleteDataCheckbox
Var DeleteUserData
Var IsTestUninstall

Function .onInit
  SetShellVarContext current
  SetOutPath "$TEMP"
  StrCpy $IsTestInstall "0"
  StrCpy $WasAutoStartEnabled "0"
  StrCpy $ShouldCreateDesktopShortcut "1"
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/PHASE4FTEST" $1
  IfErrors +2
    StrCpy $IsTestInstall "1"
FunctionEnd

Function FindPreviousWebTools
  StrCpy $R0 0
  find_previous:
    EnumRegKey $R1 HKCU "${UNINSTALL_ROOT}" $R0
    StrCmp $R1 "" check_legacy_preview
    ReadRegStr $R2 HKCU "${UNINSTALL_ROOT}\$R1" "DisplayName"
    StrCmp $R1 "WebToolsNative" check_native_product
    StrCpy $R6 $R2 9
    StrCmp $R6 "${PRODUCT_NAME} " check_versioned_product next_key
  check_native_product:
    StrCmp $R2 "${PRODUCT_NAME}" matching_product next_key
  check_versioned_product:
    StrCpy $R6 $R2 "" 9
    StrCpy $R7 $R6 1
    StrCmp $R7 "0" check_version_dot
    StrCmp $R7 "1" check_version_dot
    StrCmp $R7 "2" check_version_dot
    StrCmp $R7 "3" check_version_dot
    StrCmp $R7 "4" check_version_dot
    StrCmp $R7 "5" check_version_dot
    StrCmp $R7 "6" check_version_dot
    StrCmp $R7 "7" check_version_dot
    StrCmp $R7 "8" check_version_dot
    StrCmp $R7 "9" check_version_dot next_key
  check_version_dot:
    ${StrStr} $R7 $R6 "."
    StrCmp $R7 "" next_key
    ${StrStr} $R7 $R6 " "
    StrCmp $R7 "" check_version_uninstaller next_key
  check_version_uninstaller:
    ReadRegStr $R3 HKCU "${UNINSTALL_ROOT}\$R1" "UninstallString"
    ${StrStr} $R7 $R3 "Uninstall WebTools.exe"
    StrCmp $R7 "" next_key
    Goto matching_product
  matching_product:
    ReadRegStr $R3 HKCU "${UNINSTALL_ROOT}\$R1" "UninstallString"
    StrCmp $R3 "" next_key
    ReadRegStr $R8 HKCU "${UNINSTALL_ROOT}\$R1" "InstallLocation"
    Return
  next_key:
    IntOp $R0 $R0 + 1
    Goto find_previous
  check_legacy_preview:
    ; 正式版安装时顺便识别旧版 Rust 预览安装（WebTools-Rust-Preview），以便迁移清理
    StrCmp $IsTestInstall "1" not_found
    ReadRegStr $R3 HKCU "${LEGACY_PREVIEW_KEY}" "UninstallString"
    StrCmp $R3 "" not_found
    ReadRegStr $R8 HKCU "${LEGACY_PREVIEW_KEY}" "InstallLocation"
    ${StrStr} $R7 $R8 "WebTools-Rust-Preview"
    StrCmp $R7 "" not_found
    StrCpy $R1 "WebToolsNativePhase4FTest"
    Return
  not_found:
    StrCpy $R3 ""
    StrCpy $R8 ""
FunctionEnd

Function ExtractUpdateHelper
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File "stage\updater\WebTools.UpdateHelper.exe"
  SetOutPath "$TEMP"
FunctionEnd

Function DirectoryPagePre
  StrCmp $IsTestInstall "1" done
  Call FindPreviousWebTools
  StrCmp $R3 "" done
  StrCmp $R8 "" done
  ; 若识别到旧版正式安装，沿用原安装路径不重复询问；若是从旧预览迁移，则切至正式目录
  StrCmp $R1 "WebToolsNativePhase4FTest" done
  StrCpy $INSTDIR $R8
  Abort
  done:
FunctionEnd

Function UpdatePageCreate
  StrCmp $IsTestInstall "1" skip_page
  Call FindPreviousWebTools
  StrCmp $R3 "" skip_page
  StrCmp $R8 "" skip_page
  Call ExtractUpdateHelper
  ClearErrors
  ExecWait '"$PLUGINSDIR\WebTools.UpdateHelper.exe" --check-install "$R8\."' $R9
  IfErrors show_page
  IntCmp $R9 0 skip_page show_page show_page
  show_page:
    !insertmacro MUI_HEADER_TEXT "更新 WebTools" "退出正在运行的 WebTools，然后继续当前安装。"
    nsDialogs::Create 1018
    Pop $0
    StrCmp $0 error skip_page
    ${NSD_CreateLabel} 0 0 100% 50u "WebTools 仍在后台运行。请先保存插件中的工作；点击“退出后台”将通知 WebTools 优雅关闭窗口与服务，然后继续更新。"
    Pop $UpdateStatus
    ${NSD_CreateLabel} 0 60u 100% 45u "目标安装目录：$\r$\n$INSTDIR$\r$\n$\r$\n点击“取消”可以停止安装。"
    Pop $0
    GetDlgItem $0 $HWNDPARENT 1
    SendMessage $0 ${WM_SETTEXT} 0 "STR:退出后台"
    GetDlgItem $0 $HWNDPARENT 3
    ShowWindow $0 ${SW_HIDE}
    nsDialogs::Show
    Return
  skip_page:
    Abort
FunctionEnd

Function UpdatePageLeave
  ${NSD_SetText} $UpdateStatus "正在等待 WebTools 优雅退出，请稍候……"
  ClearErrors
  ExecWait '"$PLUGINSDIR\WebTools.UpdateHelper.exe" --prepare-install "$R8\."' $R9
  IfErrors preparation_failed
  IntCmp $R9 0 prepared preparation_failed preparation_failed
  preparation_failed:
    ${NSD_SetText} $UpdateStatus "WebTools 尚未正常退出（检测代码 $R9）。你可以先从托盘退出，再点击下方按钮继续。安装窗口会保留，尚未修改原有文件。"
    GetDlgItem $0 $HWNDPARENT 1
    SendMessage $0 ${WM_SETTEXT} 0 "STR:重试退出"
    Abort
  prepared:
FunctionEnd

; 确认指定目录上的所有 WebTools 进程均已退出；/S 静默模式下会自动尝试协作退出
Function EnsureTargetProcessesStopped
  ; 输入：$R8 = 目录路径
  Call ExtractUpdateHelper
  check_loop:
    DetailPrint "正在检查安装目录中的 WebTools 进程是否已退出..."
    ClearErrors
    ExecWait '"$PLUGINSDIR\WebTools.UpdateHelper.exe" --check-install "$R8\."' $R9
    IfErrors check_failed
    IntCmp $R9 0 stopped check_nonzero check_nonzero
  check_nonzero:
    IntCmp $R9 10 still_running check_failed check_failed
  still_running:
    IfSilent auto_prepare
    MessageBox MB_ICONEXCLAMATION|MB_OKCANCEL "WebTools 仍在后台运行。点击“确定”自动退出后台并继续当前安装，点击“取消”停止安装。" IDOK auto_prepare
    Abort
  auto_prepare:
    ClearErrors
    ExecWait '"$PLUGINSDIR\WebTools.UpdateHelper.exe" --prepare-install "$R8\."' $R9
    IfErrors check_failed
    IntCmp $R9 0 check_loop check_failed check_failed
  check_failed:
    IfSilent silent_abort
    MessageBox MB_ICONSTOP|MB_RETRYCANCEL "暂时无法确认 WebTools 已退出（检测代码 $R9）。请从托盘手动退出 WebTools 后点击“重试”。$\r$\n$\r$\n尚未替换任何安装文件。" IDRETRY check_loop
  silent_abort:
    Abort
  stopped:
FunctionEnd

Function PreparePreviousOrSameDir
  StrCmp $IsTestInstall "1" check_same_dir_only
  ReadRegStr $R5 HKCU "${RUN_KEY}" "WebTools"
  StrCmp $R5 "" no_previous_startup
  StrCpy $WasAutoStartEnabled "1"
  no_previous_startup:

  find_previous:
    Call FindPreviousWebTools
    StrCmp $R3 "" check_same_dir_only
    StrCmp $R8 "" update_location_failed
    Call EnsureTargetProcessesStopped

    ; 同目录正式版支持下文原子备份替换；其余情况（不同目录、历史版本或旧预览迁移）执行旧版卸载清理
    StrCmp $R1 "WebToolsNative" 0 legacy_uninstall
    StrCmp "$R8" "$INSTDIR" same_dir_ready legacy_uninstall

  legacy_uninstall:
    DetailPrint "正在清理旧版安装 ($R8)..."
    ClearErrors
    ExecWait '$R3 /S _?=$R8' $R4
    IfErrors previous_failed
    IntCmp $R4 0 verify_previous_removed previous_failed previous_failed
  verify_previous_removed:
    ReadRegStr $R7 HKCU "${UNINSTALL_ROOT}\$R1" "UninstallString"
    StrCmp $R7 "" 0 previous_failed
    IfFileExists "$R8\WebTools.NativeHost.exe" previous_failed
    IfFileExists "$R8\Manager\WebTools.exe" previous_failed
    IfFileExists "$R8\WebTools.exe" previous_failed
    Goto find_previous
  previous_failed:
    IfSilent abort_install
    MessageBox MB_ICONSTOP|MB_RETRYCANCEL "旧版卸载尚未完成（返回代码 $R4）。点击“重试”继续当前安装，点击“取消”停止。$\r$\n$\r$\n尚未写入新版文件。" IDRETRY find_previous
  abort_install:
    Abort
  update_location_failed:
    IfSilent abort_install
    MessageBox MB_ICONSTOP|MB_OK "无法确认旧版 WebTools 的安装目录。请从 Windows 应用列表卸载旧版本后重试。"
    Abort

  check_same_dir_only:
    IfFileExists "$INSTDIR\*.*" 0 done
    StrCpy $R8 "$INSTDIR"
    Call EnsureTargetProcessesStopped
  same_dir_ready:
    ; 尊重老用户的桌面快捷方式选择：若目标目录已有安装且用户已删除桌面快捷方式，升级时不强行重建
    IfFileExists "$INSTDIR\WebTools.NativeHost.exe" 0 done
    IfFileExists "$DESKTOP\WebTools.lnk" done
    StrCpy $ShouldCreateDesktopShortcut "0"
  done:
FunctionEnd

Section "Install WebTools NativeHost and Manager" SEC_INSTALL
  SetShellVarContext current
  Call PreparePreviousOrSameDir

  SetOutPath "$TEMP"
  StrCpy $R9 "0"
  StrCpy $R6 "$INSTDIR.__wt_backup"
  IfFileExists "$INSTDIR\*.*" 0 write_new_files
  DetailPrint "正在创建原安装目录原子备份..."
  RMDir /r "$R6"
  ClearErrors
  Rename "$INSTDIR" "$R6"
  IfErrors fallback_direct_overwrite
  StrCpy $R9 "1"
  Goto write_new_files

  fallback_direct_overwrite:
    DetailPrint "无法原子重命名备份，直接覆盖写入目标目录..."

  write_new_files:
    CreateDirectory "$INSTDIR"
    SetOutPath "$INSTDIR"
    ClearErrors
    File /r "stage\application\*.*"
    IfErrors write_failed
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    IfErrors write_failed
    IfFileExists "$INSTDIR\WebTools.NativeHost.exe" 0 write_failed
    IfFileExists "$INSTDIR\Manager\WebTools.exe" 0 write_failed
    IfFileExists "$INSTDIR\Uninstall.exe" 0 write_failed
    Goto write_succeeded

  write_failed:
    SetOutPath "$TEMP"
    StrCmp $R9 "1" 0 fail_without_backup
    DetailPrint "新版写入失败，正在自动回滚原版本..."
    RMDir /r "$INSTDIR"
    Rename "$R6" "$INSTDIR"
    IfSilent +2
    MessageBox MB_ICONSTOP|MB_OK "新版 WebTools 文件写入失败，已自动恢复原版本。"
    Abort
  fail_without_backup:
    IfSilent +2
    MessageBox MB_ICONSTOP|MB_OK "WebTools 文件写入失败，请检查磁盘空间或权限后重试。"
    Abort

  write_succeeded:
    SetOutPath "$TEMP"
    StrCmp $R9 "1" 0 register_install
    RMDir /r "$R6"

  register_install:
    ${If} $IsTestInstall == "1"
      FileOpen $R0 "$INSTDIR\.phase4f-test-install" w
      FileWrite $R0 "test"
      FileClose $R0
      WriteRegStr HKCU "${TEST_UNINSTALL_KEY}" "DisplayName" "${PRODUCT_NAME} Phase 4F Test"
      WriteRegStr HKCU "${TEST_UNINSTALL_KEY}" "DisplayVersion" "${WEBTOOLS_PRODUCT_VERSION}"
      WriteRegStr HKCU "${TEST_UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
      WriteRegStr HKCU "${TEST_UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    ${Else}
      ${If} $WasAutoStartEnabled == "1"
        WriteRegStr HKCU "${RUN_KEY}" "WebTools" '"$INSTDIR\WebTools.NativeHost.exe" --startup'
      ${Else}
        DeleteRegValue HKCU "${RUN_KEY}" "WebTools"
      ${EndIf}
      CreateDirectory "$SMPROGRAMS\WebTools"
      CreateShortcut "$SMPROGRAMS\WebTools\WebTools.lnk" "$INSTDIR\WebTools.NativeHost.exe" "" "$INSTDIR\app.ico" 0 SW_SHOWNORMAL "" "启动 WebTools"
      ${If} $ShouldCreateDesktopShortcut == "1"
        CreateShortcut "$DESKTOP\WebTools.lnk" "$INSTDIR\WebTools.NativeHost.exe" "" "$INSTDIR\app.ico" 0 SW_SHOWNORMAL "" "启动 WebTools"
      ${EndIf}
      WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT_NAME}"
      WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${WEBTOOLS_PRODUCT_VERSION}"
      WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
      WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
      WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\app.ico"
      WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "WebTools"
    ${EndIf}
SectionEnd

Function un.onInit
  SetShellVarContext current
  SetOutPath "$TEMP"
  StrCpy $DeleteUserData "0"
  StrCpy $IsTestUninstall "0"
  IfFileExists "$INSTDIR\.phase4f-test-install" 0 +2
    StrCpy $IsTestUninstall "1"
FunctionEnd

Function un.ConfirmPageCreate
  !insertmacro MUI_HEADER_TEXT "卸载 WebTools" "确认卸载选项与个人数据保留策略。"
  nsDialogs::Create 1018
  Pop $0
  StrCmp $0 error abort_page

  ${NSD_CreateLabel} 0 0 100% 34u "即将从以下目录卸载 WebTools 应用程序：$\r$\n$INSTDIR"
  Pop $0

  IfFileExists "$INSTDIR\.phase4f-test-install" show_dialog
  StrCmp $IsTestUninstall "1" show_dialog
  ${NSD_CreateCheckBox} 0 46u 100% 24u "同时删除个人配置、插件数据与剪贴板历史（%APPDATA%\Nook）"
  Pop $UnDeleteDataCheckbox
  ${NSD_SetState} $UnDeleteDataCheckbox ${BST_UNCHECKED}

  ${NSD_CreateLabel} 0 74u 100% 30u "默认情况下会保留您的收藏网址、设置与插件数据，方便日后重新安装时直接恢复。"
  Pop $0

  show_dialog:
    GetDlgItem $0 $HWNDPARENT 1
    SendMessage $0 ${WM_SETTEXT} 0 "STR:卸载"
    nsDialogs::Show
    Return
  abort_page:
    Abort
FunctionEnd

Function un.ConfirmPageLeave
  StrCpy $DeleteUserData "0"
  StrCmp $IsTestUninstall "1" done
  IfFileExists "$INSTDIR\.phase4f-test-install" done
  ${NSD_GetState} $UnDeleteDataCheckbox $0
  StrCmp $0 ${BST_CHECKED} 0 done
  MessageBox MB_YESNO|MB_ICONEXCLAMATION "确认永久删除个人数据目录（$APPDATA\Nook）吗？$\r$\n$\r$\n此操作不可撤销，您的收藏网址、插件数据、AI 配置与剪贴板历史将被全部清空。" /SD IDNO IDYES confirmed_delete
  ${NSD_SetState} $UnDeleteDataCheckbox ${BST_UNCHECKED}
  Abort
  confirmed_delete:
    StrCpy $DeleteUserData "1"
  done:
FunctionEnd

Function un.EnsureProcessesStopped
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File "stage\updater\WebTools.UpdateHelper.exe"
  SetOutPath "$TEMP"

  un_check_loop:
    DetailPrint "正在检查运行中的 WebTools 进程..."
    ClearErrors
    ExecWait '"$PLUGINSDIR\WebTools.UpdateHelper.exe" --check-install "$INSTDIR\."' $R9
    IfErrors un_check_failed
    IntCmp $R9 0 un_stopped un_nonzero un_nonzero
  un_nonzero:
    IntCmp $R9 10 un_running un_check_failed un_check_failed
  un_running:
    IfSilent un_auto_prepare
    MessageBox MB_ICONQUESTION|MB_YESNO "检测到 WebTools 仍在后台运行。是否自动关闭后台进程并继续卸载？" IDYES un_auto_prepare
    Abort
  un_auto_prepare:
    ClearErrors
    ExecWait '"$PLUGINSDIR\WebTools.UpdateHelper.exe" --prepare-install "$INSTDIR\."' $R9
    IfErrors un_check_failed
    IntCmp $R9 0 un_check_loop un_check_failed un_check_failed
  un_check_failed:
    IfSilent un_silent_abort
    MessageBox MB_ICONSTOP|MB_RETRYCANCEL "无法关闭或确认 WebTools 进程已退出（检测代码 $R9）。请手动从托盘退出后点击“重试”。" IDRETRY un_check_loop
  un_silent_abort:
    Abort
  un_stopped:
FunctionEnd

Section "Uninstall"
  SetShellVarContext current
  SetOutPath "$TEMP"
  Call un.EnsureProcessesStopped

  IfFileExists "$INSTDIR\.phase4f-test-install" test_uninstall product_uninstall
  test_uninstall:
    DeleteRegKey HKCU "${TEST_UNINSTALL_KEY}"
    Goto remove_files
  product_uninstall:
    DeleteRegValue HKCU "${RUN_KEY}" "WebTools"
    Delete "$DESKTOP\WebTools.lnk"
    Delete "$SMPROGRAMS\WebTools\WebTools.lnk"
    RMDir "$SMPROGRAMS\WebTools"
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
  remove_files:
    Delete "$INSTDIR\Uninstall.exe"
    RMDir /r "$INSTDIR"
    StrCmp $IsTestUninstall "1" done
    StrCmp $DeleteUserData "1" 0 done
    RMDir /r "$APPDATA\Nook"
  done:
SectionEnd
