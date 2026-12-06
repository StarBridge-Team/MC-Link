//! Host 进程退出监视、崩溃重启与心跳。
//!
//! 这些是 `NodeHost` 的后台生命周期动作；放在 `supervisor` 的子模块里，既能访问
//! 私有状态，又不把主文件撑过行数上限。

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::process::Child;

use crate::node_host::model::HostEvent;
use crate::node_host::rpc::HostConn;

use super::{NodeHost, HEARTBEAT_INTERVAL, RESTART_DELAY};

impl NodeHost {
    pub(super) fn watch_exit(self: &Arc<Self>, mut child: Child, conn: Arc<HostConn>) {
        let host = self.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let code = status.ok().and_then(|s| s.code());
            let current = host
                .conn
                .read()
                .ok()
                .and_then(|c| c.clone())
                .map(|c| Arc::ptr_eq(&c, &conn))
                .unwrap_or(false);
            if current {
                *host.conn.write().unwrap_or_else(|e| e.into_inner()) = None;
            }
            host.pid.store(0, Ordering::SeqCst);
            let _ = host.events.send(HostEvent::Exited { code });
            // 只有"当前连接"退出才重启：手动 restart 时旧进程的 watcher 也会
            // 走到这里，若此时新 Host 已起来，再调度一次会拉起第二个 Host。
            if host.shutdown.load(Ordering::SeqCst) || !current {
                return;
            }
            host.schedule_restart();
        });
    }

    pub(super) fn schedule_restart(self: &Arc<Self>) {
        if self.shutdown.load(Ordering::SeqCst) {
            return;
        }
        if self.restarts.load(Ordering::SeqCst) >= self.config.max_restarts {
            self.set_error(&format!(
                "Node Host 连续崩溃 {} 次，已达重启上限（config.toml [node_host] max_restarts）",
                self.config.max_restarts
            ));
            return;
        }
        if self.restarting.swap(true, Ordering::SeqCst) {
            return;
        }
        let host = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(RESTART_DELAY).await;
            host.restarting.store(false, Ordering::SeqCst);
            if host.shutdown.load(Ordering::SeqCst) {
                return;
            }
            host.restarts.fetch_add(1, Ordering::SeqCst);
            if let Err(e) = host.start().await {
                host.set_error(&format!("Node Host 自动重启失败: {}", e.message));
            }
        });
    }

    pub(super) fn spawn_heartbeat(self: &Arc<Self>, conn: Arc<HostConn>) {
        let host = self.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(HEARTBEAT_INTERVAL).await;
                if !conn.is_alive() || host.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if conn
                    .call("host.ping", Value::Null, Duration::from_secs(5))
                    .await
                    .is_err()
                {
                    host.set_error("Node Host 心跳失败");
                    break;
                }
            }
        });
    }
}