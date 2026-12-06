//! 平台闸门：低于目标系统版本时**不进主界面**。
//!
//! # 为什么需要它
//!
//! `docs/plugin-gateway-reload.md` §4 把 Windows 最低版本定为 `10.0.17763`
//! （Windows 10 1809）。这不是为了"少维护几个分支"，而是下面这些能力在更低版本上
//! **没有可靠替代**：
//!
//! - WebView2 的常青运行时与 Web 平台特性（0.6.x 的界面依赖它们）；
//! - `DWMWA_SYSTEMBACKDROP_TYPE`（Mica/Acrylic 材质）与 Win11 原生圆角；
//! - Node Permission Model 所依赖的进程/令牌行为。
//!
//! 低于该版本时**软失败**只会变成一堆"界面空白 / 材质变白 / 插件起不来"的
//! 难以归因的崩溃报告，因此这里选择在启动期直接拒绝，并给出可操作的说明。
//!
//! # 判定口径
//!
//! 读 `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`：
//!
//! - `CurrentMajorVersionNumber` / `CurrentMinorVersionNumber`（DWORD，Win10 起才有）
//! - `CurrentBuildNumber`（字符串，如 `17763`）
//! - 上述 DWORD 不存在时（Win7/8.1）退回 `CurrentVersion`（`"6.3"` 之类）
//!
//! 刻意**不用** `GetVersionExW`：它不带 `windows-app.manifest` 里的兼容性声明时会
//! 谎报成 6.2。注册表这条路径没有版本说谎问题，也在 Win10 1809 上验证过。
//!
//! 读不到版本（注册表被策略挡住等）时**放行**并留痕：闸门的目的是挡"明确过旧"的
//! 系统，不是把"读不到"升级成"不能启动"。
//!
//! # 与安装器的分工
//!
//! 安装版在 NSIS 里另做一次同样的检查（`src-tauri/installer/win10-gate.nsh`）：
//! 启动期这次是给**便携版**和"绕过安装器直接替换 exe"的路径兜底的。

use std::io::Write;

/// 最低支持的 Windows 构建号：10.0.17763（Windows 10 1809）。
pub const MIN_WINDOWS_BUILD: u32 = 17_763;

/// 面向用户的最低版本描述。
pub const MIN_WINDOWS_LABEL: &str = "Windows 10 1809（10.0.17763）";

/// 系统版本号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsVersion {
    pub major: u32,
    pub minor: u32,
    pub build: u32,
}

impl WindowsVersion {
    pub fn label(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.build)
    }
}

/// 纯判定：版本是否满足最低要求。
///
/// 返回值是"给用户看的原因"，`None` 表示通过。抽成纯函数是为了能在任何平台上单测
/// （真实版本只有 Windows 读得到，而判定规则本身与平台无关）。
pub fn evaluate(version: WindowsVersion) -> Option<String> {
    if version.major > 10 {
        return None;
    }
    if version.major == 10 && version.build >= MIN_WINDOWS_BUILD {
        return None;
    }
    Some(format!(
        "当前系统是 Windows {}.{}.{}，低于 MC Link 要求的最低版本 {}。\n\n\
         请升级系统后再启动（Windows 7 / 8 / 8.1 以及 Windows 10 1809 之前的版本不受支持）。",
        version.major,
        version.minor,
        version.build,
        MIN_WINDOWS_LABEL
    ))
}

/// 当前系统是否受支持：`None` = 可以启动。
///
/// 非 Windows（Linux）恒通过：平台矩阵里 Linux 由包管理器负责系统依赖。
pub fn support_error() -> Option<String> {
    #[cfg(windows)]
    {
        match windows_version() {
            Some(version) => evaluate(version),
            None => {
                let _ = writeln!(
                    std::io::stderr(),
                    "[平台闸门] 读不到 Windows 版本号，跳过最低版本检查（按受支持处理）"
                );
                None
            }
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// 拒绝启动：写 stderr、弹一个系统对话框，然后退出。
///
/// 用 `-> !` 而不是返回错误：调用点在 `setup` 里，**继续往下走就是"进了主界面"**，
/// 那正是这条闸门要避免的结果。对话框是必需的一环——便携版用户没有控制台，
/// 只写 stderr 等于什么都没发生。
#[cfg(windows)]
pub fn reject(reason: &str) -> ! {
    let _ = writeln!(std::io::stderr(), "[平台闸门] {reason}");
    message_box("MC Link 无法启动", reason);
    std::process::exit(1)
}

/// 非 Windows 上不该被调用（`support_error` 恒为 `None`），保留同签名让调用方无分支。
#[cfg(not(windows))]
pub fn reject(reason: &str) -> ! {
    let _ = writeln!(std::io::stderr(), "[平台闸门] {reason}");
    std::process::exit(1)
}

/// 弹出仅含"确定"的错误对话框（阻塞到用户点掉）。
#[cfg(windows)]
fn message_box(caption: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let caption = wide(caption);
    let text = wide(text);
    // SAFETY: 两个指针都指向以 NUL 结尾的 UTF-16 缓冲，且在调用期间存活；
    // 其余参数是纯数值常量，没有所有权语义。
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// 读取 Windows 版本号（读不到返回 `None`）。
#[cfg(windows)]
pub fn windows_version() -> Option<WindowsVersion> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(KEY, KEY_READ)
        .ok()?;

    let build = key
        .get_value::<String, _>("CurrentBuildNumber")
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .unwrap_or(0);

    if let Ok(major) = key.get_value::<u32, _>("CurrentMajorVersionNumber") {
        let minor = key
            .get_value::<u32, _>("CurrentMinorVersionNumber")
            .unwrap_or(0);
        return Some(WindowsVersion {
            major,
            minor,
            build,
        });
    }

    // Win7/8.1：没有上面那两个 DWORD，只有 `CurrentVersion = "6.3"` 这类字符串。
    let raw = key.get_value::<String, _>("CurrentVersion").ok()?;
    let mut parts = raw.trim().split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
    Some(WindowsVersion {
        major,
        minor,
        build,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(major: u32, minor: u32, build: u32) -> WindowsVersion {
        WindowsVersion {
            major,
            minor,
            build,
        }
    }

    /// 边界：1809 本身要通过，1803 及更早要拒绝。
    #[test]
    fn windows_10_1809_is_the_boundary() {
        assert!(evaluate(version(10, 0, MIN_WINDOWS_BUILD)).is_none());
        assert!(evaluate(version(10, 0, MIN_WINDOWS_BUILD + 1)).is_none());
        assert!(evaluate(version(10, 0, MIN_WINDOWS_BUILD - 1)).is_some());
    }

    #[test]
    fn windows_11_and_later_pass() {
        assert!(evaluate(version(10, 0, 22_631)).is_none());
        assert!(evaluate(version(11, 0, 26_100)).is_none());
    }

    /// Windows 7 / 8 / 8.1 全部拒绝，且原因里要出现当前版本与要求版本。
    #[test]
    fn older_windows_is_rejected_with_actionable_reason() {
        for old in [version(6, 1, 7601), version(6, 2, 9200), version(6, 3, 9600)] {
            let reason = evaluate(old).expect("旧系统必须被拒绝");
            assert!(
                reason.contains(&old.label()),
                "原因里要写清当前版本: {reason}"
            );
            assert!(
                reason.contains(MIN_WINDOWS_LABEL),
                "原因里要写清最低版本: {reason}"
            );
        }
    }

    /// 版本号缺失（build = 0）不能因为 major 是 10 就放行。
    #[test]
    fn unknown_build_number_does_not_pass_silently() {
        assert!(evaluate(version(10, 0, 0)).is_some());
    }
}
