//! Node Host 的进程间数据模型。
//!
//! 这些类型是 Rust ↔ Host 的唯一契约：新增字段要同步 `node-host/host.cjs`
//! 与 `schemas/plugin.schema.json`（后者只覆盖清单侧）。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::plugin::permission::perm_name;
use crate::plugin::registry::PluginRecord;

/// 下发给 Host 的插件描述符。
///
/// Host **不做**信任/权限判定，它只按这份描述符执行代理层检查；描述符里的
/// `permissions` 是 Rust 已算好的生效权限，不是清单声明值。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDescriptor {
    pub id: String,
    pub version: String,
    /// 插件安装目录（绝对路径）。
    pub dir: String,
    /// 插件可写数据目录（绝对路径，`PluginData/<id>`）。
    pub data_dir: String,
    /// CJS 入口的相对路径。
    pub entry: String,
    pub kind: String,
    pub permissions: Vec<String>,
    pub limits: HostLimits,
    pub trust: String,
    pub sandbox: HostSandbox,
    /// 允许读取的游戏目录（v1 由 Rust 扫描结果提供；当前可能为空）。
    #[serde(default)]
    pub game_dirs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostLimits {
    pub max_rpc_per_sec: u32,
    pub rpc_timeout_ms: u64,
    pub max_frame_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSandbox {
    pub fs_roots: Vec<String>,
    pub network: String,
    pub allow_child_process: bool,
}

impl HostDescriptor {
    /// 由注册表条目生成描述符。
    ///
    /// `data_dir` 是数据根（`<root>`），函数内部会创建并返回
    /// `PluginData/<id>` —— Host 只拿到这一个可写目录。
    pub fn from_record(
        record: &PluginRecord,
        data_dir: &std::path::Path,
        game_dirs: Vec<String>,
    ) -> Result<Self, String> {
        let plugin_data = crate::plugin::plugin_data::ensure(data_dir, record.id())?;
        let limits = record.manifest.limits.clamped();
        Ok(Self {
            id: record.id().to_string(),
            version: record.manifest.version.clone(),
            dir: record.dir.to_string_lossy().to_string(),
            data_dir: plugin_data.to_string_lossy().to_string(),
            entry: record.manifest.runtime.entry.clone().unwrap_or_default(),
            kind: record.manifest.kind.as_str().to_string(),
            permissions: record
                .permissions
                .allowed()
                .into_iter()
                .map(perm_name)
                .map(str::to_string)
                .collect(),
            limits: HostLimits {
                max_rpc_per_sec: limits.max_rpc_per_sec,
                rpc_timeout_ms: limits.rpc_timeout_ms,
                max_frame_bytes: limits.max_frame_bytes,
            },
            trust: format!("{:?}", record.trust).to_ascii_lowercase(),
            sandbox: HostSandbox {
                fs_roots: record.manifest.sandbox.fs_roots.clone(),
                network: record.manifest.sandbox.network.clone(),
                allow_child_process: record.manifest.sandbox.allow_child_process,
            },
            game_dirs,
        })
    }
}

/// Host 进程上报的事件与请求。
pub enum HostEvent {
    /// 插件主动推送（`ctx.emit`）。
    Event {
        plugin_id: String,
        topic: String,
        data: Value,
    },
    /// 插件日志（`ctx.log` / `plugin.log` 主题）。
    Log {
        plugin_id: String,
        level: String,
        message: String,
        data: Value,
    },
    /// worker 生命周期变化。
    State {
        plugin_id: String,
        state: String,
        error: Option<String>,
    },
    /// Host 向 Rust 发起的请求（`peer.call` / `native.game.launch`）。
    ///
    /// 回复通过 oneshot 回到 RPC 读循环，由它写出响应帧；Host 侧表现为一次
    /// 普通的 `request()` 等待。
    Request {
        method: String,
        params: Value,
        reply: tokio::sync::oneshot::Sender<Result<Value, crate::plugin::protocol::ErrorInfo>>,
    },
    /// 协议帧损坏 / Host 内部致命错误。
    Fault { reason: String },
    /// Host 进程退出。
    Exited { code: Option<i32> },
}

/// 对外暴露的 Host 状态（诊断命令用）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeHostStatus {
    /// `config.toml` 里的总开关。
    pub enabled: bool,
    /// Host 进程是否可用。
    pub running: bool,
    /// Host 脚本路径（缺失时界面可以提示"安装包不完整"）。
    pub host_path: String,
    /// Node 可执行文件路径（未安装为 `null`）。
    pub node_path: Option<String>,
    /// 实际 Node 版本（`host.hello` 回报）。
    pub node_version: Option<String>,
    /// 协议版本（握手成功后为 `1`）。
    pub protocol: Option<u16>,
    /// 崩溃重启次数。
    pub restarts: u32,
    /// 最近一次错误。
    pub last_error: Option<String>,
    /// 当前活跃的 Host 插件。
    pub active_plugins: Vec<String>,
}

/// RPC 帧解析结果（纯函数，便于单测）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Response,
    Request,
    Notification,
}

/// 判断一个协议帧是响应、Host 发起的请求，还是单向通知。
pub fn classify_frame(value: &Value) -> Option<FrameKind> {
    let object = value.as_object()?;
    let has_id = object.get("id").and_then(Value::as_str).is_some();
    let has_method = object.get("method").and_then(Value::as_str).is_some();
    match (has_id, has_method) {
        (true, false) => Some(FrameKind::Response),
        (true, true) => Some(FrameKind::Request),
        (false, true) => Some(FrameKind::Notification),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn frame_classification_covers_all_three_shapes() {
        assert_eq!(
            classify_frame(&json!({"id":"1","result":{}})),
            Some(FrameKind::Response)
        );
        assert_eq!(
            classify_frame(&json!({"id":"1","method":"peer.call","params":{}})),
            Some(FrameKind::Request)
        );
        assert_eq!(
            classify_frame(&json!({"method":"plugin.event","params":{}})),
            Some(FrameKind::Notification)
        );
        assert_eq!(classify_frame(&json!({"result":{}})), None);
    }
}