//! 便携模式判定与数据根布局。
//!
//! 这个模块是"数据放在哪里"的**唯一来源**：
//!
//! - [`marker`]：exe 同目录的便携标记（新 `portable.flag` + 旧三标记兼容）；
//! - [`layout`]：数据根下的目录名（Runtime / Plugins / PluginData / Logs / config.toml）；
//! - [`install_mode`] / [`resolve_data_root`]：把两者拼成"当前该用哪个根"。
//!
//! `datadir` 保留原有公开函数作为薄门面，避免调用方一次性改完。

pub mod layout;
pub mod marker;

pub use layout::RootLayout;
pub use marker::{inspect, MarkerError};

use std::path::{Path, PathBuf};

/// 安装形态。
///
/// 它决定两件互相关联的事：**用户数据放在哪里**，以及**更新时怎么落地**
/// （便携版直接替换 exe；安装版必须交给安装器，因为文件受注册表/系统目录管理）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallMode {
    /// 便携版：可执行文件所在目录即数据目录。
    Portable,
    /// 安装版：数据目录在系统 app_data_dir。
    Installed,
}

impl InstallMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            InstallMode::Portable => "portable",
            InstallMode::Installed => "installed",
        }
    }
}

/// 当前可执行文件的绝对路径。
///
/// 更新落地需要它：便携版要替换这个文件，安装版要据此在安装结束后重新拉起应用。
pub fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// 当前可执行文件所在目录。
pub fn exe_dir() -> Option<PathBuf> {
    exe_path().and_then(|p| p.parent().map(Path::to_path_buf))
}

/// 判定当前运行形态；标记不可信时返回错误。
///
/// 这是启动期应当调用的版本：`portable.flag` 是符号链接/内容非法时，绝不能
/// "猜一个模式"继续跑——那会把数据写到非预期位置。拿不到 exe 目录时按安装版处理
/// （后续 `resolve_data_root` 会因拿不到 app_data_dir 或 exe 目录而给出明确错误）。
pub fn install_mode_checked() -> Result<InstallMode, MarkerError> {
    let Some(dir) = exe_dir() else {
        return Ok(InstallMode::Installed);
    };
    let decision = inspect(&dir)?;
    Ok(if decision.portable {
        InstallMode::Portable
    } else {
        InstallMode::Installed
    })
}

/// 判定当前运行形态（容错版）。
///
/// 标记不可信时返回 [`InstallMode::Installed`]：这是为了不让"读更新清单"这类
/// 非启动路径因为一个坏标记直接 panic。**启动路径必须用 [`install_mode_checked`]**，
/// 由它把错误变成可操作的启动失败。
pub fn install_mode() -> InstallMode {
    install_mode_checked().unwrap_or(InstallMode::Installed)
}

/// 解析数据根。
///
/// - 便携模式：exe 同目录；拿不到就直接报错，**绝不**回退到系统共享目录。
/// - 安装模式：调用方提供的 `app_data_dir`。
pub fn resolve_data_root(
    app_data_dir: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    match install_mode_checked() {
        Ok(InstallMode::Portable) => exe_dir().ok_or_else(|| {
            "便携版无法确定自身可执行文件所在目录，数据无处安放（进程可能被非常规方式启动）"
                .to_string()
        }),
        Ok(InstallMode::Installed) => app_data_dir(),
        Err(e) => Err(format!(
            "{e}。请修正或删除 exe 同目录的便携标记后重试；\
             核心不会在标记不可信时猜测数据目录"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_mode_labels_are_stable() {
        assert_eq!(InstallMode::Portable.as_str(), "portable");
        assert_eq!(InstallMode::Installed.as_str(), "installed");
    }

    #[test]
    fn installed_root_uses_callback() {
        // 只要当前进程不是便携模式（CI/开发机上没有标记），就走回调。
        // 若开发者本机 exe 同目录恰好有标记，这条用例会跳过，避免环境误报。
        if install_mode_checked()
            .map(|m| m == InstallMode::Portable)
            .unwrap_or(false)
        {
            return;
        }
        let root = resolve_data_root(|| Ok(PathBuf::from("C:/fake/app-data"))).unwrap();
        assert_eq!(root, PathBuf::from("C:/fake/app-data"));
    }
}
