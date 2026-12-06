use serde::Serialize;

use std::path::{Path, PathBuf};
use tauri::Manager;

pub use crate::portable::{exe_path, InstallMode};

/// 安装形态判定与数据根解析。
///
/// 实际判定在 [`crate::portable`]：那里集中了 `portable.flag` 的 magic/符号链接校验、
/// 旧标记兼容与目录布局。本文件保留既有公开函数作为薄门面，避免一次性改完全部调用方。
///
/// # 各平台的便携语义
///
/// - **Windows**：exe 同目录存在合法的 `portable.flag`（内容 `MCLINK-PORTABLE-V1`）
///   或旧标记（`data/`、`portable.txt`、`portable`）即为便携版。
/// - **Linux / macOS**：**刻意不提供便携模式**。Tauri 使用系统 WebView，裸二进制
///   依赖 `webkit2gtk` / GTK / WebKit 子进程，无法做到"拷走就能跑"；因此标记一律
///   忽略，数据走系统 app_data_dir。详见 `portable::marker::inspect`。
fn app_data_dir(app: &tauri::App) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| {
        format!(
            "无法确定应用数据目录：{}。\
             请确认系统用户目录可用（例如 Linux 上的 HOME / XDG_DATA_HOME 未设置或不可写）",
            e
        )
    })
}

/// 当前运行形态。
///
/// 标记不可信时返回 `Installed` 是**容错语义**；启动路径必须用
/// [`resolve_data_dir`]，它会把坏标记变成可读的启动失败。
pub fn install_mode() -> InstallMode {
    crate::portable::install_mode()
}

/// 解析应用数据目录绝对路径。
///
/// - Windows 便携模式：可执行文件同目录；
/// - Windows 安装模式 / Linux / macOS：Tauri app_data_dir。
///
/// # 解析不出来就**失败**，不静默换个目录
///
/// 旧实现回退到相对路径 `"."`，那是**当前工作目录**——设置、插件密钥、会话令牌
/// 全都落到那里：换个启动方式（快捷方式 / 任务计划 / 终端）数据就"不见了"，
/// 而共享目录里的文件也拿不到 `fs_secure` 的 0600 保护。
/// 拿不到数据目录属于**环境坏了**，让用户看到明确报错比静默写到别处好。
///
/// # 便携版**绝不**回退到系统共享目录
///
/// 便携版的语义是"数据跟着 exe 走"——同一台机器上**任意两份便携版**靠单实例锁互斥
/// （见 `lib.rs` 的单实例初始化），但数据隔离的真正防线在这里：一旦判定为便携版，
/// 就必须拿到 exe 所在目录，**拿不到就直接报错**，绝不能掉进下面的 `app_data_dir`
/// 分支。否则两份便携版（或便携版 + 安装版）会共享同一份设置与密钥，数据就串了。
///
/// # 标记不可信时也不猜
///
/// `portable.flag` 是符号链接/内容非法时，宁可启动失败并让用户修正标记，也不猜一个
/// 数据根继续跑——那会把用户数据写到非预期位置，而且是静默的。
pub fn resolve_data_dir(app: &tauri::App) -> Result<PathBuf, String> {
    crate::portable::resolve_data_root(|| app_data_dir(app))
}

pub fn setting_dir(data_dir: &Path) -> Result<PathBuf, String> {
    let dir = crate::portable::RootLayout::new(data_dir).settings_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建设置目录失败: {}", e))?;
    Ok(dir)
}

pub fn assets_dir(data_dir: &Path) -> Result<PathBuf, String> {
    let dir = crate::portable::RootLayout::new(data_dir).assets_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 Assets 目录失败: {}", e))?;
    Ok(dir)
}

pub fn background_dir(data_dir: &Path) -> PathBuf {
    crate::portable::RootLayout::new(data_dir).background_dir()
}

/// 旧版兼容：可执行文件同目录的 Background
pub fn old_background_dir() -> Option<PathBuf> {
    exe_path()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .map(|p| p.join("Background"))
}

// `InstallMode` 需要 Serialize；枚举已移动到 `portable` 并保留同一 serde 表示。
// 这里用一个编译期断言防止将来误删 derive（它被 `update` 的 IPC 载荷使用）。
const _: fn() = || {
    fn assert_serialize<T: Serialize>() {}
    assert_serialize::<InstallMode>();
};

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mclink-datadir-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn setting_dir_creates_directory() {
        let dir = temp_dir("setting");
        let setting = setting_dir(&dir).unwrap();
        assert!(setting.is_dir());
        assert_eq!(setting, dir.join("Setting"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn assets_dir_creates_directory() {
        let dir = temp_dir("assets");
        let assets = assets_dir(&dir).unwrap();
        assert!(assets.is_dir());
        assert_eq!(assets, dir.join("Assets"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_dir_is_under_data_root() {
        let dir = temp_dir("background");
        assert_eq!(background_dir(&dir), dir.join("Background"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}