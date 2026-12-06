//! Node Host 运行时相关的 Tauri 命令。
//!
//! 单独成文件而不是塞进 `commands.rs`：那边是"插件清单/路由/授权"的门面，
//! 与"下载一个 30 MB 级的 Node LTS"是两件不同的事，混在一起会同时撑破行数上限
//! 与职责边界。
//!
//! B14 删除了旧共享 Bun 轨道的 `plugin_runtime_status` / `plugin_runtime_install`：
//! Node 插件现在只有 Node Host 一套运行时。

use std::sync::Arc;

use crate::node_host::runtime::NodeRuntimeStatus;
use crate::node_host::NodeHostStatus;
use crate::plugin::manager::PluginManager;

/// Node Host 使用的 Node LTS 运行时状态（不启动 Host、不联网）。
#[tauri::command]
pub(crate) fn plugin_node_runtime_status(
    manager: tauri::State<'_, Arc<PluginManager>>,
) -> NodeRuntimeStatus {
    let layout = crate::portable::RootLayout::new(manager.data_dir());
    let major = crate::config::app_config::load(&layout)
        .map(|loaded| loaded.value.node_host.node_version)
        .unwrap_or_else(|_| "24".to_string());
    crate::node_host::runtime::status(&layout, &major)
}

/// 安装/修复 Node LTS 运行时，返回实际安装的版本。
///
/// `async`：要下载并解压官方 Node 包（带 SHA256 与原子替换）。
#[tauri::command]
pub(crate) async fn plugin_node_runtime_install(
    manager: tauri::State<'_, Arc<PluginManager>>,
) -> Result<String, String> {
    let layout = crate::portable::RootLayout::new(manager.data_dir());
    let major = crate::config::app_config::load(&layout)
        .map(|loaded| loaded.value.node_host.node_version)
        .unwrap_or_else(|_| "24".to_string());
    crate::node_host::runtime::ensure(&layout, &major).await
}

/// Node Host 运行状态（开关、Node 版本、协议、活跃 worker）。
#[tauri::command]
pub(crate) fn plugin_node_host_status(
    manager: tauri::State<'_, Arc<PluginManager>>,
) -> NodeHostStatus {
    manager.node_host_status()
}

/// 重启 Node Host；返回重启后的状态。未启动时会直接拉起。
#[tauri::command]
pub(crate) async fn plugin_node_host_restart(
    manager: tauri::State<'_, Arc<PluginManager>>,
) -> Result<NodeHostStatus, String> {
    manager
        .restart_node_host()
        .await
        .map_err(|e| format!("{}（{}）", e.message, e.code))
}
