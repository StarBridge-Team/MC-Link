//! 插件供给：准入表刷新、外部插件进程拉起与握手等待。
//!
//! 这些方法都挂在 [`PluginManager`] 上，但实现细节与调度无关，因此单独成文件。
//! 作为 `manager` 的子模块，这里可以直接访问 `Inner` 的私有字段，无需为了拆分
//! 而把内部状态改成 `pub(crate)`。

use std::sync::Arc;
use std::time::Duration;

use crate::config::app_config;
use crate::node_host::{self, HostDescriptor, NodeHost};
use crate::plugin::capability::{HostProvider, Provider};
use crate::plugin::gateway::AuthEntry;
use crate::plugin::launcher;
use crate::plugin::manifest::{RuntimeEngine, RuntimeKind};
use crate::plugin::protocol::{error_code, ErrorInfo};
use crate::plugin::registry::{PluginRecord, PluginSource};
use crate::plugin::runtime;
use crate::portable::RootLayout;

use super::PluginManager;

/// 编译期证明：某个 future 可以跨线程（Tauri 的异步命令要求）。
fn require_send<F: std::future::Future + Send>(future: F) -> F {
    future
}

/// 外部插件从进程启动到完成握手的等待上限。
const PLUGIN_READY_TIMEOUT: Duration = Duration::from_secs(20);

/// 等待握手的轮询间隔。
const READY_POLL_INTERVAL: Duration = Duration::from_millis(200);

impl PluginManager {
    /// 依据注册表重建网关准入表。
    ///
    /// 只为"外部 + 已启用 + 未被拉黑"的插件建立准入项：这些条件之外插件即使连上
    /// 网关也会被 `gateway::handle_connection` 判定为未知插件而拒绝。
    pub(super) fn refresh_auth(&self) -> Result<(), String> {
        let records: Vec<PluginRecord> = self
            .inner
            .registry
            .read()
            .map_err(|_| "插件注册表锁不可用".to_string())?
            .list()
            .into_iter()
            .cloned()
            .collect();

        let mut table = std::collections::HashMap::new();
        for record in records {
            if record.source != PluginSource::External
                || !record.enabled
                || !record.trust.is_runnable()
            {
                continue;
            }
            let psk = record.ensure_secret(&self.inner.data_dir)?;
            // 夹取到核心允许的范围：清单是插件自述的，不夹取等于把限流开关交给它
            let limits = record.manifest.limits.clamped();
            table.insert(
                record.manifest.id.clone(),
                AuthEntry {
                    plugin_id: record.manifest.id.clone(),
                    psk,
                    permissions: record.permissions.clone(),
                    max_auth_failures: limits.max_auth_failures,
                    limits,
                },
            );
        }
        *self
            .inner
            .auth
            .write()
            .map_err(|_| "插件准入表锁不可用".to_string())? = table;
        Ok(())
    }

    /// 取网关地址与一次性启动令牌。
    pub(super) fn gateway_endpoint(&self) -> Result<(String, String), ErrorInfo> {
        let gateway = self
            .inner
            .gateway
            .read()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| ErrorInfo::new(error_code::UNAVAILABLE, "插件网关尚未启动"))?;
        Ok((gateway.endpoint(), gateway.token().to_string()))
    }

    /// 拉起外部插件进程。
    ///
    /// `engine=host` 走 Node Host（worker fork），不再经过回环网关；其余轨道保持
    /// 既有语义（`process` 直接执行、`node` 用 Bun + WebSocket）。
    pub(super) async fn launch_external(&self, record: &PluginRecord) -> Result<(), ErrorInfo> {
        if record.manifest.runtime.engine == RuntimeEngine::Host {
            return self.launch_host(record).await;
        }
        let (endpoint, token) = self.gateway_endpoint()?;
        // Node 轨道要先确认解释器就位：缺失时**在线安装**（复用 downloader/verified），
        // 而不是直接失败让用户去猜。
        if record.manifest.runtime.kind == RuntimeKind::Node {
            self.ensure_node_runtime().await?;
        }
        // PSK 与准入表同源（同一个 `ensure_secret`），否则插件算出的 proof
        // 与核心期望值不一致，握手必然失败。
        let psk = record
            .ensure_secret(&self.inner.data_dir)
            .map_err(|e| ErrorInfo::new(error_code::INTERNAL, e))?;
        let (child, session) = launcher::spawn(record, &endpoint, &token, &psk, &self.inner.data_dir)
            .map_err(|e| ErrorInfo::new(error_code::INTERNAL, e))?;
        let pid = child.id();

        // 同一插件若已有进程，先收掉旧的。正常情况下不会走到（`provider` 已串行化），
        // 但"先 kill 再存"的顺序能保证表里永远只有一个句柄，不会漏掉孤儿。
        self.reap_child(record.id(), "重复拉起");
        if let Ok(mut children) = self.inner.children.write() {
            children.insert(record.id().to_string(), child);
        }

        println!(
            "[插件] 已启动 {} (pid {}), 会话文件 {}",
            record.id(),
            pid,
            session.display()
        );
        Ok(())
    }

    /// 拉起 `engine=host` 插件：确保 Host 可用、同步描述符、启动 worker。
    async fn launch_host(&self, record: &PluginRecord) -> Result<(), ErrorInfo> {
        let app_version = env!("CARGO_PKG_VERSION");
        match record.manifest.host_compatible(app_version) {
            Ok(true) => {}
            Ok(false) => {
                return Err(ErrorInfo::new(
                    error_code::NOT_SUPPORTED,
                    format!(
                        "插件 {} 的 hostRange {:?} 不兼容当前核心 {}",
                        record.id(),
                        record.manifest.host_range,
                        app_version
                    ),
                ))
            }
            Err(e) => return Err(ErrorInfo::new(error_code::BAD_REQUEST, e)),
        }

        let host = self.ensure_node_host().await?;
        self.sync_host_descriptors(&host).await;
        host.start_plugin(record.id()).await?;
        let provider = Provider::Host(Arc::new(HostProvider::new(
            record.id().to_string(),
            record.kind(),
            record.permissions.clone(),
            host,
        )));
        if let Ok(mut providers) = self.inner.providers.write() {
            providers.insert(record.id().to_string(), provider);
        }
        tracing::info!(target: "plugin", "已启动 Host 插件 worker: {}", record.id());
        Ok(())
    }

    /// 确保 Node Host 已启动（按需：没有 host 插件时不会拉起）。
    pub(super) async fn ensure_node_host(&self) -> Result<Arc<NodeHost>, ErrorInfo> {
        if let Some(host) = self.inner.host.read().ok().and_then(|h| h.clone()) {
            return Ok(host);
        }
        if self.inner.shutdown.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ErrorInfo::new(
                error_code::UNAVAILABLE,
                "核心正在退出，不再启动 Node Host",
            ));
        }

        let _guard = self.inner.host_start_lock.lock().await;
        if let Some(host) = self.inner.host.read().ok().and_then(|h| h.clone()) {
            return Ok(host);
        }

        let config = self.node_host_config();
        if !config.enabled {
            return Err(ErrorInfo::new(
                error_code::UNAVAILABLE,
                "Node Host 已在 config.toml 中禁用（[node_host] enabled = false）",
            ));
        }
        let layout = RootLayout::new(&self.inner.data_dir);
        if node_host::runtime::resolve(&layout, &config.node_version).is_err() {
            require_send(node_host::runtime::ensure(&layout, &config.node_version))
                .await
                .map_err(|e| ErrorInfo::new(error_code::UNAVAILABLE, e))?;
        }

        let script = self.node_host_script();
        if !script.is_file() {
            return Err(ErrorInfo::new(
                error_code::UNAVAILABLE,
                format!("Node Host 脚本缺失: {}", script.display()),
            ));
        }

        let events_tx = self.inner.host_events_tx.clone();
        self.spawn_host_consumer();
        let host = NodeHost::new(layout, config, script, events_tx);

        require_send(host.start()).await?;
        require_send(self.sync_host_descriptors(&host)).await;
        if let Ok(mut slot) = self.inner.host.write() {
            *slot = Some(host.clone());
        }
        Ok(host)
    }

    /// Node Host 的对外状态（未启动时也能回答，界面用于展示开关/运行时）。
    pub fn node_host_status(&self) -> crate::node_host::NodeHostStatus {
        if let Some(host) = self.inner.host.read().ok().and_then(|h| h.clone()) {
            return host.status();
        }
        let config = self.node_host_config();
        let layout = RootLayout::new(&self.inner.data_dir);
        let node_path = node_host::runtime::resolve(&layout, &config.node_version)
            .ok()
            .map(|p| p.to_string_lossy().to_string());
        crate::node_host::NodeHostStatus {
            enabled: config.enabled,
            running: false,
            host_path: self.node_host_script().to_string_lossy().to_string(),
            node_path,
            node_version: None,
            protocol: None,
            restarts: 0,
            last_error: None,
            active_plugins: Vec::new(),
        }
    }

    /// 重启 Node Host（诊断界面用）；未启动时会直接拉起。
    pub async fn restart_node_host(
        &self,
    ) -> Result<crate::node_host::NodeHostStatus, ErrorInfo> {
        let host = self.ensure_node_host().await?;
        host.restart().await?;
        Ok(host.status())
    }

    /// 把当前 host 插件的描述符下发给 Host（Rust 是权限权威）。
    pub(super) async fn sync_host_descriptors(&self, host: &NodeHost) {
        let mut descriptors = Vec::new();
        for record in self.list() {
            if record.source != PluginSource::External
                || !record.enabled
                || !record.trust.is_runnable()
                || record.manifest.runtime.engine != RuntimeEngine::Host
            {
                continue;
            }
            if !record
                .manifest
                .host_compatible(env!("CARGO_PKG_VERSION"))
                .unwrap_or(false)
            {
                continue;
            }
            match HostDescriptor::from_record(&record, &self.inner.data_dir, Vec::new()) {
                Ok(descriptor) => descriptors.push(descriptor),
                Err(e) => tracing::warn!(target: "plugin", "生成 Host 描述符失败（{}）: {e}", record.id()),
            }
        }
        host.sync(descriptors).await;
    }

    fn node_host_config(&self) -> crate::config::app_config::NodeHostConfig {
        app_config::load(&RootLayout::new(&self.inner.data_dir))
            .map(|loaded| loaded.value.node_host)
            .unwrap_or_default()
    }

    fn node_host_script(&self) -> std::path::PathBuf {
        if let Ok(raw) = std::env::var("MCLINK_NODE_HOST") {
            let path = std::path::PathBuf::from(raw.trim());
            if path.is_file() {
                return path;
            }
        }
        let dev = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("node-host")
            .join("host.cjs");
        if dev.is_file() {
            return dev;
        }
        if let Some(app) = self.inner.app.read().ok().and_then(|a| a.clone()) {
            use tauri::Manager;
            if let Ok(path) = app.path().resolve(
                format!("node-host/{}", node_host::HOST_SCRIPT),
                tauri::path::BaseDirectory::Resource,
            ) {
                return path;
            }
        }
        dev
    }

    /// 确保共享 Node 运行时可用（缺失时在线安装）。
    ///
    /// # 为什么在这里触发
    ///
    /// 运行时有 90 MB 级，"应用一启动就下载"会让没有 Node 插件的用户白等一次网络；
    /// "等用户点安装"又会让插件在首次使用时莫名其妙地失败。折中是**按需**：
    /// 真正要拉起 Node 插件时才下载（本函数），外加启动时的一次**后台预热**
    /// （[`PluginManager::prefetch_node_runtime`]），这样两种路径用户都不用等第二次。
    ///
    /// 失败语义：抛 `unavailable`，消息里带"去设置里安装运行时"的指引；
    /// 界面据此展示可操作提示，而不是"插件加载失败"。
    pub(super) async fn ensure_node_runtime(&self) -> Result<(), ErrorInfo> {
        let data_dir = &self.inner.data_dir;
        if runtime::resolve(data_dir).is_ok() {
            return Ok(());
        }

        self.emit_runtime("downloading", None, None);
        match runtime::ensure(data_dir).await {
            Ok(version) => {
                self.emit_runtime("ready", Some(version), None);
                Ok(())
            }
            Err(e) => {
                self.emit_runtime("failed", None, Some(e.clone()));
                Err(ErrorInfo::new(error_code::UNAVAILABLE, e))
            }
        }
    }

    /// 启动时的后台预热：**只**在"确有已启用的 Node 插件且运行时缺失"时发生。
    ///
    /// 不阻塞启动：下载在独立任务里跑，失败只留日志（下次按需拉起时会再试）。
    pub(super) fn prefetch_node_runtime(self: &Arc<Self>) {
        let records = self.list();
        let bun_missing = runtime::resolve(&self.inner.data_dir).is_err()
            && runtime::needed_by_enabled_plugins(&records);
        if bun_missing {
            let weak = Arc::downgrade(self);
            tauri::async_runtime::spawn(async move {
                let Some(manager) = weak.upgrade() else { return };
                tracing::info!(target: "plugin", "检测到已启用的 Node 插件，开始后台安装共享 Bun 运行时");
                if let Err(e) = manager.ensure_node_runtime().await {
                    tracing::warn!(target: "plugin", "Bun 运行时后台安装失败（首次使用时仍会重试）: {}", e.message);
                }
            });
        }

        let config = self.node_host_config();
        if !config.enabled {
            return;
        }
        let layout = RootLayout::new(&self.inner.data_dir);
        if node_host::runtime::resolve(&layout, &config.node_version).is_ok()
            || !node_host::runtime::needed_by_enabled_plugins(&records)
        {
            return;
        }
        let weak = Arc::downgrade(self);
        tauri::async_runtime::spawn(async move {
            let Some(manager) = weak.upgrade() else { return };
            tracing::info!(target: "plugin", "检测到 engine=host 插件，开始后台安装 Node LTS 运行时");
            if let Err(e) = node_host::runtime::ensure(
                &RootLayout::new(&manager.inner.data_dir),
                &manager.node_host_config().node_version,
            )
            .await
            {
                tracing::warn!(target: "plugin", "Node LTS 运行时后台安装失败（首次使用时仍会重试）: {e}");
            }
        });
    }

    /// 广播运行时状态（`plugin-event { type: "runtime" }`）。
    fn emit_runtime(&self, state: &str, version: Option<String>, message: Option<String>) {
        self.emit(serde_json::json!({
            "type": "runtime",
            "state": state,
            "version": version,
            "message": message,
        }));
    }

    /// 结束并回收指定插件的进程（若存在）。
    ///
    /// 三处都需要它：握手超时、插件被停用/拉黑、核心退出。少了它会分别表现为
    /// "握手失败的进程永远挂着"、"停用了插件却还在跑"、"退出后进程残留 / Unix 僵尸"。
    pub(super) fn reap_child(&self, plugin_id: &str, why: &str) {
        let child = self
            .inner
            .children
            .write()
            .ok()
            .and_then(|mut map| map.remove(plugin_id));
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
            println!("[插件] 已结束 {} 的进程（{}）", plugin_id, why);
        }
    }

    /// 等待插件完成握手并注册为可用提供者。
    pub(super) async fn wait_ready(&self, plugin_id: &str) -> Result<Provider, ErrorInfo> {
        let deadline = tokio::time::Instant::now() + PLUGIN_READY_TIMEOUT;
        loop {
            if let Some(provider) = self.cached_provider(plugin_id) {
                return Ok(provider);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(ErrorInfo::new(
                    error_code::TIMEOUT,
                    format!(
                        "等待插件 {} 握手超时（{} 秒）",
                        plugin_id,
                        PLUGIN_READY_TIMEOUT.as_secs()
                    ),
                ));
            }
            tokio::time::sleep(READY_POLL_INTERVAL).await;
        }
    }
}
