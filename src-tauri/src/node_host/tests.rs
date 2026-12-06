//! Node Host 端到端回归：真的用系统 Node 拉起 `host.cjs`，跑通
//! "同步描述符 → 启动 worker → 方法分发 → 沙箱拒绝 → 日志/事件 → 退出"。
//!
//! # 为什么用系统 Node
//!
//! 正式路径是 `Runtime/node/<major>/node.exe`（下载/校验/原子替换），CI 里不该
//! 为了一个用例去下载 30 MB。测试把本机 `node` **硬链接**到正式布局，走的是
//! 与生产完全相同的解析逻辑；找不到 Node 时打印 `[skip]` 并返回。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use crate::config::app_config::NodeHostConfig;
use crate::node_host::model::{HostDescriptor, HostEvent};
use crate::node_host::{runtime, NodeHost};
use crate::plugin::manifest::PluginManifest;
use crate::plugin::permission::{Permission, PermissionSet, TrustLevel};
use crate::plugin::registry::{PluginRecord, PluginSource};
use crate::portable::RootLayout;

const PLUGIN_ID: &str = "dev.mclink.example.host-echo";

fn temp_root() -> PathBuf {
    std::env::temp_dir().join(format!(
        "mclink-host-e2e-{}",
        crate::plugin::crypto::random_hex(6)
    ))
}

fn find_node() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var(runtime::DEV_OVERRIDE_ENV) {
        let path = PathBuf::from(raw.trim());
        if path.is_file() {
            return Some(path);
        }
    }
    let output = if cfg!(windows) {
        std::process::Command::new("where").arg("node").output()
    } else {
        std::process::Command::new("which").arg("node").output()
    }
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

/// 把系统 Node 放进正式布局，让 `runtime::resolve` 走生产同一条路径。
fn install_node(layout: &RootLayout) -> Option<PathBuf> {
    let real = find_node()?;
    let dir = runtime::node_dir(layout, "24");
    std::fs::create_dir_all(&dir).ok()?;
    let target = runtime::node_exe(&dir);
    if std::fs::hard_link(&real, &target).is_err() {
        std::fs::copy(&real, &target).ok()?;
    }
    std::fs::write(
        dir.join("node.json"),
        json!({ "version": "test", "sha256": "ab", "installed_at": 1 }).to_string(),
    )
    .ok()?;
    Some(target)
}

fn copy_dir(source: &Path, target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(source)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let path = entry.path();
        let destination = target.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &destination)?;
        } else {
            std::fs::copy(&path, &destination).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_echo_plugin_roundtrips_and_sandbox_denies() {
    let Some(node) = find_node() else {
        eprintln!("[skip] 本机没有 node，跳过 Node Host e2e");
        return;
    };
    let root = temp_root();
    let layout = RootLayout::new(&root);
    layout.ensure_base().unwrap();
    if install_node(&layout).is_none() {
        eprintln!("[skip] 无法安装测试 Node（{}）", node.display());
        let _ = std::fs::remove_dir_all(&root);
        return;
    }

    // 复制示例插件到临时目录：测试不修改仓库里的插件文件。
    let plugin_dir = root.join("Plugins").join(PLUGIN_ID);
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("sdk")
        .join("host")
        .join("examples")
        .join("echo-adapter");
    copy_dir(&source, &plugin_dir).unwrap();

    let manifest = PluginManifest::load(&plugin_dir).unwrap();
    assert_eq!(manifest.manifest_version, 2);
    let permissions = PermissionSet::from_declared(&[
        Permission::NetListenLocal,
        Permission::NetConnectAny,
        Permission::PeerMessage,
    ]);
    let record = PluginRecord {
        manifest,
        source: PluginSource::External,
        dir: plugin_dir,
        trust: TrustLevel::Unsigned,
        enabled: true,
        permissions,
    };
    let descriptor = HostDescriptor::from_record(&record, &root, Vec::new()).unwrap();

    let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel();
    let logs = Arc::new(Mutex::new(Vec::<String>::new()));
    let log_sink = logs.clone();
    tokio::spawn(async move {
        while let Some(event) = events_rx.recv().await {
            if let HostEvent::Log { message, .. } = event {
                log_sink.lock().unwrap().push(message);
            }
        }
    });

    let host_script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("node-host")
        .join("host.cjs");
    let host = NodeHost::new(
        layout.clone(),
        NodeHostConfig {
            enabled: true,
            node_version: "24".into(),
            max_restarts: 1,
            request_timeout_ms: 10_000,
        },
        host_script,
        events_tx,
    );
    host.sync(vec![descriptor]).await;
    host.start().await.expect("Node Host 应能启动");
    host.start_plugin(PLUGIN_ID).await.expect("worker 应能启动");

    let init = host
        .invoke(PLUGIN_ID, "adapter.init", json!({}))
        .await
        .expect("adapter.init 应成功");
    assert_eq!(init["ready"], true);
    assert_eq!(init["runtime"], "host");

    let outside = root.join("outside-secret.txt");
    std::fs::write(&outside, "secret").unwrap();
    let fs_probe = host
        .invoke(
            PLUGIN_ID,
            "adapter.init",
            json!({ "probe": "fs", "path": outside }),
        )
        .await
        .expect("沙箱探针本身应返回");
    assert_eq!(fs_probe["sandbox"], "denied", "{fs_probe}");
    let spawn_probe = host
        .invoke(
            PLUGIN_ID,
            "adapter.init",
            json!({ "probe": "child_process" }),
        )
        .await
        .expect("child_process 探针应返回");
    assert_eq!(spawn_probe["sandbox"], "denied", "{spawn_probe}");

    // peer 跨轨道入口：Rust 侧 `peer.call` 不能走能力方法映射，必须命中
    // worker 的 peer 处理器并带回来源/深度。
    let peer = host
        .invoke_peer(
            PLUGIN_ID,
            json!({
                "from": "dev.mclink.example.other",
                "method": "echo.ping",
                "params": { "x": 1 },
                "depth": 0,
            }),
        )
        .await
        .expect("peer.call 应命中 onPeer");
    assert_eq!(peer["pong"]["x"], 1, "{peer}");
    assert_eq!(
        peer["from"], "dev.mclink.example.other",
        "peer 处理器应看到来源插件"
    );

    // 日志/事件是异步转发的；给它一点时间，避免对时序做硬假设。
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        logs.lock().unwrap().iter().any(|m| m.contains("echo 插件已加载")),
        "应收到 worker 的 plugin.log"
    );

    host.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn host_types_are_send_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<NodeHost>();
    assert_send_sync::<crate::node_host::rpc::HostConn>();
}