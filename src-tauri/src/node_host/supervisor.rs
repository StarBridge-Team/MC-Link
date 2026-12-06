//! Node Host 监督器：拉起、握手、心跳、崩溃重启、退出清场。
//!
//! # 生命周期
//!
//! Host 是**按需**拉起的：只有真正要跑 `engine=host` 插件时才启动，避免没有
//! Node 插件的用户白背一个常驻进程。进程崩溃后自动重启（最多
//! `config.toml` 的 `max_restarts` 次），并把仍在 `active` 集合里的 worker
//! 重新拉起；下一次调用感知不到"上次的进程没了"。
//!
//! # 退出为什么必须杀进程树
//!
//! Host 下面还挂着每个插件的 worker（`child_process.fork`）。只对 Host 发
//! `host.shutdown` 时它能优雅退出；但如果它已经僵死，就必须按 **pid 树**强杀，
//! 否则 Windows 上会留下 `node.exe`（表现为"应用退了，插件还在跑"）。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use crate::config::app_config::NodeHostConfig;
use crate::node_host::model::{HostDescriptor, HostEvent, NodeHostStatus};
use crate::node_host::rpc::HostConn;
use crate::node_host::runtime;
use crate::plugin::protocol::{error_code, ErrorInfo};
use crate::portable::RootLayout;

mod lifecycle;
mod plugins;
mod process;

/// 协议版本（与 `node-host/host.cjs` 的 `PROTOCOL_VERSION` 对齐）。
pub const PROTOCOL_VERSION: u16 = 1;

/// Host 脚本文件名。
pub const HOST_SCRIPT: &str = "host.cjs";

/// 心跳间隔。
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// 崩溃后重启的延迟（验收要求 2 秒内恢复，留一半余量）。
const RESTART_DELAY: Duration = Duration::from_millis(500);

/// 正常退出时等待 Host 收尾的时间。
const SHUT_DOWN_WAIT: Duration = Duration::from_secs(2);

/// Host 监督器。
pub struct NodeHost {
    layout: RootLayout,
    config: NodeHostConfig,
    host_script: PathBuf,
    events: mpsc::UnboundedSender<HostEvent>,
    conn: RwLock<Option<Arc<HostConn>>>,
    start_lock: tokio::sync::Mutex<()>,
    descriptors: RwLock<Vec<HostDescriptor>>,
    active: RwLock<HashSet<String>>,
    /// 每枚插件最近一秒的调用计数（Rust 侧的限流兜底）。
    rate: std::sync::Mutex<HashMap<String, (std::time::Instant, u32)>>,
    shutdown: AtomicBool,
    restarting: AtomicBool,
    restarts: AtomicU32,
    last_error: RwLock<Option<String>>,
    node_version: RwLock<Option<String>>,
    protocol: AtomicU32,
    pid: AtomicU32,
}

impl NodeHost {
    pub fn new(
        layout: RootLayout,
        config: NodeHostConfig,
        host_script: PathBuf,
        events: mpsc::UnboundedSender<HostEvent>,
    ) -> Arc<Self> {
        Arc::new(Self {
            layout,
            config,
            host_script,
            events,
            conn: RwLock::new(None),
            start_lock: tokio::sync::Mutex::new(()),
            descriptors: RwLock::new(Vec::new()),
            active: RwLock::new(HashSet::new()),
            rate: std::sync::Mutex::new(HashMap::new()),
            shutdown: AtomicBool::new(false),
            restarting: AtomicBool::new(false),
            restarts: AtomicU32::new(0),
            last_error: RwLock::new(None),
            node_version: RwLock::new(None),
            protocol: AtomicU32::new(0),
            pid: AtomicU32::new(0),
        })
    }

    pub fn is_running(&self) -> bool {
        self.conn
            .read()
            .ok()
            .and_then(|c| c.as_ref().map(|c| c.is_alive()))
            .unwrap_or(false)
    }

    pub fn is_plugin_active(&self, plugin_id: &str) -> bool {
        self.active
            .read()
            .map(|a| a.contains(plugin_id))
            .unwrap_or(false)
    }

    /// 启动（或返回已启动的）Host 进程。
    pub async fn start(self: &Arc<Self>) -> Result<(), ErrorInfo> {
        if !self.config.enabled {
            return Err(ErrorInfo::new(
                error_code::UNAVAILABLE,
                "Node Host 已在 config.toml 中禁用（[node_host] enabled = false）",
            ));
        }
        if self.shutdown.load(Ordering::SeqCst) {
            return Err(ErrorInfo::new(error_code::UNAVAILABLE, "Node Host 正在退出"));
        }
        if self.is_running() {
            return Ok(());
        }

        let _guard = self.start_lock.lock().await;
        if self.is_running() {
            return Ok(());
        }
        if !self.host_script.is_file() {
            let message = format!("Node Host 脚本不存在: {}", self.host_script.display());
            self.set_error(&message);
            return Err(ErrorInfo::new(error_code::UNAVAILABLE, message));
        }

        let node = runtime::resolve(&self.layout, &self.config.node_version).map_err(|e| {
            self.set_error(&e);
            ErrorInfo::new(error_code::UNAVAILABLE, e.to_string())
        })?;
        let mut child = process::spawn_host(&node, &self.host_script).map_err(|e| {
            self.set_error(&e);
            ErrorInfo::new(error_code::UNAVAILABLE, e.to_string())
        })?;
        let pid = child.id().unwrap_or(0);
        self.pid.store(pid, Ordering::SeqCst);

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| ErrorInfo::new(error_code::INTERNAL, "无法取得 Host stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ErrorInfo::new(error_code::INTERNAL, "无法取得 Host stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| ErrorInfo::new(error_code::INTERNAL, "无法取得 Host stderr"))?;

        // Host 的日志走 pino → stderr；这里原样转进 tracing（不碰 stdout）。
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::info!(target: "node_host", "{line}");
            }
        });

        let conn = HostConn::spawn(stdout, stdin, self.events.clone());
        let hello = conn
            .call(
                "host.hello",
                json!({
                    "protocol": PROTOCOL_VERSION,
                    "appVersion": env!("CARGO_PKG_VERSION"),
                }),
                Duration::from_millis(self.config.request_timeout_ms),
            )
            .await;
        let hello = match hello {
            Ok(hello) => hello,
            Err(e) => {
                let _ = conn.notify("host.shutdown", Value::Null);
                process::kill_tree(pid);
                self.set_error(&e.message);
                return Err(ErrorInfo::new(
                    e.code.as_str(),
                    format!("Node Host 握手失败: {}", e.message),
                ));
            }
        };
        let protocol = hello.get("protocol").and_then(Value::as_u64).unwrap_or(0);
        if protocol != PROTOCOL_VERSION as u64 {
            let message = format!(
                "Node Host 协议不兼容：Host 报 {}, 核心要 {}",
                protocol, PROTOCOL_VERSION
            );
            let _ = conn.notify("host.shutdown", Value::Null);
            process::kill_tree(pid);
            self.set_error(&message);
            return Err(ErrorInfo::new(error_code::NOT_SUPPORTED, message));
        }

        *self
            .node_version
            .write()
            .unwrap_or_else(|e| e.into_inner()) = hello
            .get("node")
            .and_then(Value::as_str)
            .map(str::to_string);
        self.protocol.store(protocol as u32, Ordering::SeqCst);
        *self.last_error.write().unwrap_or_else(|e| e.into_inner()) = None;
        *self.conn.write().unwrap_or_else(|e| e.into_inner()) = Some(conn.clone());

        self.watch_exit(child, conn.clone());
        self.apply_sync(&conn).await;
        self.spawn_heartbeat(conn.clone());
        tracing::info!(
            target: "node_host",
            "Node Host 已启动（pid {pid}，node {}）",
            self.node_version
                .read()
                .ok()
                .and_then(|v| v.clone())
                .unwrap_or_else(|| "unknown".to_string())
        );
        Ok(())
    }

    /// 确保 Host 可用并返回连接。
    pub async fn ensure_started(self: &Arc<Self>) -> Result<Arc<HostConn>, ErrorInfo> {
        if let Some(conn) = self.live_conn() {
            return Ok(conn);
        }
        self.start().await?;
        self.live_conn()
            .ok_or_else(|| ErrorInfo::new(error_code::UNAVAILABLE, "Node Host 启动后仍不可用"))
    }

    /// 调用插件方法。
    pub async fn invoke(
        self: &Arc<Self>,
        plugin_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, ErrorInfo> {
        self.check_rate(plugin_id)?;
        let descriptor = self.descriptor(plugin_id).ok_or_else(|| {
            ErrorInfo::new(
                error_code::BAD_REQUEST,
                format!("Host 未收到插件 {plugin_id} 的描述符（请重新加载插件）"),
            )
        })?;
        let timeout = Duration::from_millis(
            descriptor
                .limits
                .rpc_timeout_ms
                .clamp(1_000, self.config.request_timeout_ms.max(1_000)),
        );
        let conn = self.ensure_started().await?;
        let payload = json!({ "pluginId": plugin_id, "method": method, "params": params });
        match conn.call("plugin.invoke", payload, timeout).await {
            Ok(value) => Ok(value),
            Err(e) if e.code == error_code::UNAVAILABLE => {
                // 进程刚好崩了：重启后重试一次。插件方法必须是幂等的（协议契约）。
                self.start().await?;
                let conn = self.ensure_started().await?;
                conn.call(
                    "plugin.invoke",
                    json!({ "pluginId": plugin_id, "method": method, "params": params }),
                    timeout,
                )
                .await
            }
            Err(e) => Err(e),
        }
    }

    /// 重启 Host（诊断命令用）。
    pub async fn restart(self: &Arc<Self>) -> Result<(), ErrorInfo> {
        self.shutdown().await;
        self.shutdown.store(false, Ordering::SeqCst);
        self.restarts.store(0, Ordering::SeqCst);
        self.start().await
    }

    /// 优雅关闭 Host，超时后杀进程树。
    pub async fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(conn) = self.live_conn() {
            let _ = conn
                .call("host.shutdown", Value::Null, SHUT_DOWN_WAIT)
                .await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let pid = self.pid.swap(0, Ordering::SeqCst);
        if pid != 0 {
            process::kill_tree(pid);
        }
        *self.conn.write().unwrap_or_else(|e| e.into_inner()) = None;
        self.active
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// 同步关闭（`RunEvent::Exit` 只能调同步代码）。
    ///
    /// 先发 `host.shutdown` 让 Host 自己收掉 worker，等一小段时间；仍在则按
    /// pid 树强杀（Windows `taskkill /T`）。
    pub fn shutdown_blocking(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(conn) = self.live_conn() {
            let _ = conn.notify("host.shutdown", Value::Null);
        }
        std::thread::sleep(Duration::from_millis(300));
        let pid = self.pid.swap(0, Ordering::SeqCst);
        if pid != 0 {
            process::kill_tree(pid);
        }
        *self.conn.write().unwrap_or_else(|e| e.into_inner()) = None;
        self.active
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn status(&self) -> NodeHostStatus {
        let node_path = runtime::resolve(&self.layout, &self.config.node_version)
            .ok()
            .map(|p| p.to_string_lossy().to_string());
        let mut active: Vec<String> = self
            .active
            .read()
            .map(|a| a.iter().cloned().collect())
            .unwrap_or_default();
        active.sort();
        NodeHostStatus {
            enabled: self.config.enabled,
            running: self.is_running(),
            host_path: self.host_script.to_string_lossy().to_string(),
            node_path,
            node_version: self
                .node_version
                .read()
                .ok()
                .and_then(|v| v.clone()),
            protocol: match self.protocol.load(Ordering::SeqCst) {
                0 => None,
                value => Some(value as u16),
            },
            restarts: self.restarts.load(Ordering::SeqCst),
            last_error: self
                .last_error
                .read()
                .ok()
                .and_then(|e| e.clone()),
            active_plugins: active,
        }
    }

    // ---------------------------------------------------------------- 内部

    fn live_conn(&self) -> Option<Arc<HostConn>> {
        self.conn
            .read()
            .ok()
            .and_then(|c| c.clone())
            .filter(|c| c.is_alive())
    }

    fn set_error(&self, message: &str) {
        *self.last_error.write().unwrap_or_else(|e| e.into_inner()) = Some(message.to_string());
        let _ = self.events.send(HostEvent::Fault {
            reason: message.to_string(),
        });
    }
}

