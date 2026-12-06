; MC Link 安装前的系统版本闸门（B13）。
;
; 与 Rust 侧的 `src-tauri/src/platform_gate.rs` 同一口径：Windows 10 1809
; （10.0.17763）以下直接拒绝安装。两处都必须有：
;
; - 这里是**安装期**：安装版用户点开安装包时就知道装不上，而不是装完启动才发现；
; - 那边是**启动期**：便携版没有安装器，且安装版也可能被"手动替换 exe"绕过安装器。
;
; 判定来源与 Rust 侧一致（注册表而不是 GetVersionExW）：
;   HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion
;     CurrentMajorVersionNumber (DWORD，Win10 起才有)
;     CurrentBuildNumber        (字符串，如 "17763")
;
; 注意：本文件的宏只能出现一次（Tauri 会把整个文件含进 installer.nsi）。

!macro NSIS_HOOK_PREINSTALL
  ReadRegDWORD $0 HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion" "CurrentMajorVersionNumber"
  ReadRegStr $1 HKLM "SOFTWARE\Microsoft\Windows NT\CurrentVersion" "CurrentBuildNumber"

  ; 读不到主版本号 = Win8.1 或更早（这些系统没有这个值）
  StrCmp $0 "" mclink_old_windows

  ; 主版本 > 10（未来的 Windows）直接放行
  IntCmpU $0 10 mclink_win10 mclink_ok mclink_ok

mclink_win10:
  IntCmpU $1 17763 mclink_ok mclink_ok mclink_old_windows

mclink_old_windows:
  MessageBox MB_OK|MB_ICONSTOP \
    "MC Link 不支持当前系统。$\r$\n$\r$\n\
     MC Link 要求 Windows 10 1809（10.0.17763）或更高版本。$\r$\n\
     请先升级系统再安装。"
  Quit

mclink_ok:
!macroend
