//! 数据根布局的唯一来源。
//!
//! Rust 侧此前在 `datadir.rs`、`plugin/plugin_data.rs`、`plugin/launcher.rs` 等多处
//! 各自 `join("Plugins")` / `join("Runtime")`。同一个名字拼错一次，就会让不同子系统
//! 看到不同的目录，而且很难在启动日志里发现。这里把目录名集中成一份 [`RootLayout`]，
//! 新增目录时只改这一个文件。
//!
//! `scripts/check-arch.mjs` 会拦下"在别处自己拼这几个目录名"的写法。
//!
//! 注意：本模块**只做路径计算**，不创建目录、不读文件。创建时机由调用方决定
//! （启动期一次 `ensure_base`，其余目录按需创建）。

use std::path::{Path, PathBuf};

/// 数据根下的固定目录/文件布局。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootLayout {
    /// 数据根（便携版 = exe 同目录；安装版 = Tauri `app_data_dir`）。
    pub root: PathBuf,
}

impl RootLayout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[allow(dead_code)] // B12 的 app_paths 命令会用它
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 内置联机引擎与共享运行时。
    pub fn runtime_dir(&self) -> PathBuf {
        self.root.join("Runtime")
    }

    /// Node Host 使用的 Node 运行时（`Runtime/node/<version>`）。
    #[allow(dead_code)] // B10 的 node_host::runtime 会用它
    pub fn node_runtime_dir(&self) -> PathBuf {
        self.runtime_dir().join("node")
    }

    /// 插件安装目录（`Plugins/<id>/`）。
    pub fn plugins_dir(&self) -> PathBuf {
        self.root.join("Plugins")
    }

    /// 插件可写数据目录（`PluginData/<id>/`）。
    pub fn plugin_data_dir(&self) -> PathBuf {
        self.root.join("PluginData")
    }

    /// 用户设置目录（YAML，保持不变）。
    pub fn settings_dir(&self) -> PathBuf {
        self.root.join("Setting")
    }

    /// 资源缓存目录。
    pub fn assets_dir(&self) -> PathBuf {
        self.root.join("Assets")
    }

    /// 背景图/视频目录。
    pub fn background_dir(&self) -> PathBuf {
        self.root.join("Background")
    }

    /// 日志目录（`tracing` 文件输出）。
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("Logs")
    }

    /// 后端运行配置（TOML）。
    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    /// 创建启动期必须存在的目录。
    ///
    /// 只创建"核心自己会写"的目录：根、Runtime、Plugins、PluginData、Logs。
    /// `Setting/` 与 `Assets/` 仍按需创建（保持既有语义，避免便携版首次启动就在
    /// exe 旁边摊开一堆空目录）。
    pub fn ensure_base(&self) -> Result<(), String> {
        for dir in [
            self.root.clone(),
            self.runtime_dir(),
            self.plugins_dir(),
            self.plugin_data_dir(),
            self.logs_dir(),
        ] {
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("创建目录 {} 失败: {e}", dir.display()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_share_one_root() {
        let layout = RootLayout::new("C:/data/mclink");
        assert_eq!(layout.root(), Path::new("C:/data/mclink"));
        assert_eq!(
            layout.runtime_dir(),
            Path::new("C:/data/mclink").join("Runtime")
        );
        assert_eq!(
            layout.node_runtime_dir(),
            Path::new("C:/data/mclink").join("Runtime").join("node")
        );
        assert_eq!(
            layout.plugins_dir(),
            Path::new("C:/data/mclink").join("Plugins")
        );
        assert_eq!(
            layout.plugin_data_dir(),
            Path::new("C:/data/mclink").join("PluginData")
        );
        assert_eq!(
            layout.settings_dir(),
            Path::new("C:/data/mclink").join("Setting")
        );
        assert_eq!(
            layout.config_file(),
            Path::new("C:/data/mclink").join("config.toml")
        );
        assert_eq!(layout.logs_dir(), Path::new("C:/data/mclink").join("Logs"));
    }

    #[test]
    fn ensure_base_creates_expected_dirs() {
        let root = std::env::temp_dir().join(format!(
            "mclink-layout-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let layout = RootLayout::new(&root);
        layout.ensure_base().unwrap();
        assert!(layout.runtime_dir().is_dir());
        assert!(layout.plugins_dir().is_dir());
        assert!(layout.plugin_data_dir().is_dir());
        assert!(layout.logs_dir().is_dir());
        assert!(!layout.settings_dir().exists(), "Setting/ 应按需创建");
        let _ = std::fs::remove_dir_all(&root);
    }
}
