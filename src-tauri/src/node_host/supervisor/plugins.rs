//! Host 的插件描述符同步、worker 启停与上下文/事件推送。
//!
//! 这些方法都挂在 [`NodeHost`] 上，但与进程生命周期是两条线；放子模块既能访问
//! 私有状态，也让 `supervisor.rs` 保持在行数上限内。

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::node_host::model::HostDescriptor;
use crate::node_host::rpc::HostConn;
use crate::plugin::protocol::{error_code, ErrorInfo};

use super::NodeHost;

impl NodeHost {
    /// 同步插件描述符（Rust 是信任/权限的唯一权威）。
    pub async fn sync(&self, descriptors: Vec<HostDescriptor>) {
        *self.descriptors.write().unwrap_or_else(|e| e.into_inner()) = descriptors;
        if let Some(conn) = self.live_conn() {
            self.apply_sync(&conn).await;
        }
    }

    /// 启动单个 worker。
    pub async fn start_plugin(self: &Arc<Self>, plugin_id: &str) -> Result<(), ErrorInfo> {
        let conn = self.ensure_started().await?;
        let timeout = Duration::from_millis(self.config.request_timeout_ms);
        conn.call("plugins.start", json!({ "id": plugin_id }), timeout)
            .await
            .map_err(|e| {
                self.set_error(&e.message);
                e
            })?;
        self.active
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(plugin_id.to_string());
        Ok(())
    }

    /// 停止单个 worker（同步版：供 `Provider::close` / 停用插件使用）。
    pub fn stop_plugin_now(&self, plugin_id: &str, reason: &str) {
        self.active
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin_id);
        if let Some(conn) = self.live_conn() {
            let _ = conn.notify("plugins.stop", json!({ "id": plugin_id, "reason": reason }));
        }
    }

    /// 停掉全部 worker（权限/信任变化后调用：重连时按新描述符重新拉起）。
    pub fn stop_all_now(&self, reason: &str) {
        self.active
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        if let Some(conn) = self.live_conn() {
            let _ = conn.notify("plugins.stopAll", json!({ "reason": reason }));
        }
    }

    /// 更新 Host 下发给所有 worker 的上下文。
    pub fn update_context(&self, context: Value) {
        if let Some(conn) = self.live_conn() {
            let _ = conn.notify("plugin.context", json!({ "context": context }));
        }
    }

    /// 把一次 peer 事件推给某个 Host worker（跨轨道广播的接收侧）。
    pub fn notify_peer_event(&self, plugin_id: &str, from: &str, topic: &str, data: Value) {
        if let Some(conn) = self.live_conn() {
            let _ = conn.notify(
                "plugin.peer.event",
                json!({
                    "pluginId": plugin_id,
                    "from": from,
                    "topic": topic,
                    "data": data,
                    "depth": 1,
                }),
            );
        }
    }

    pub(super) fn descriptor(&self, plugin_id: &str) -> Option<HostDescriptor> {
        self.descriptors
            .read()
            .ok()
            .and_then(|list| list.iter().find(|d| d.id == plugin_id).cloned())
    }

    pub(super) fn check_rate(&self, plugin_id: &str) -> Result<(), ErrorInfo> {
        let max = self
            .descriptor(plugin_id)
            .map(|d| d.limits.max_rpc_per_sec)
            .unwrap_or(32)
            .max(1);
        let mut map = self.rate.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        let entry = map.entry(plugin_id.to_string()).or_insert((now, 0));
        if now.duration_since(entry.0) >= Duration::from_secs(1) {
            *entry = (now, 0);
        }
        entry.1 += 1;
        if entry.1 > max {
            return Err(ErrorInfo::new(
                error_code::RATE_LIMITED,
                format!("插件 {plugin_id} 超过每秒 {max} 次调用上限"),
            ));
        }
        Ok(())
    }

    /// 把一次 `peer.call` 交给 Host 的 worker peer 处理器。
    ///
    /// 与 `invoke` 分开：peer 走 `peer_message` 权限，不走能力方法映射；
    /// `plugin.invoke` 的入口会按 kind 查 `required_for`，把它当成能力方法会误拒。
    pub async fn invoke_peer(
        self: &Arc<Self>,
        plugin_id: &str,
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
        conn.call(
            "plugin.peer.call",
            json!({ "pluginId": plugin_id, "params": params }),
            timeout,
        )
        .await
    }

    pub(super) async fn apply_sync(&self, conn: &HostConn) {
        let descriptors = self
            .descriptors
            .read()
            .map(|d| d.clone())
            .unwrap_or_default();
        let timeout = Duration::from_millis(self.config.request_timeout_ms);
        if let Err(e) = conn
            .call("plugins.sync", json!({ "plugins": descriptors }), timeout)
            .await
        {
            self.set_error(&format!("同步插件描述符失败: {}", e.message));
            return;
        }
        let active: Vec<String> = self
            .active
            .read()
            .map(|a| a.iter().cloned().collect())
            .unwrap_or_default();
        for id in active {
            if let Err(e) = conn.call("plugins.start", json!({ "id": id }), timeout).await {
                self.active
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                self.set_error(&format!("重启插件 worker 失败（{id}）: {}", e.message));
            }
        }
    }
}