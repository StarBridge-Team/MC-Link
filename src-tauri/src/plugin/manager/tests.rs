//! 插件管理器的单元测试：注册、路由、启停与上下文广播。

use std::path::PathBuf;

use crate::plugin::permission::TrustLevel;

use super::*;

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!(
        "mclink-mgr-{}",
        crate::plugin::crypto::random_hex(6)
    ))
}

#[test]
fn manager_registers_builtin_adapters() {
    let dir = temp_dir();
    let mgr = PluginManager::new(&dir).unwrap();
    let records = mgr.list();
    assert_eq!(records.len(), 4);
    let ids: Vec<&str> = records.iter().map(|r| r.manifest.id.as_str()).collect();
    assert!(ids.contains(&TERRACOTTA_PLUGIN_ID));
    assert!(ids.contains(&EASYTIER_PLUGIN_ID));
    assert!(ids.contains(&MINECRAFT_DETECTOR_PLUGIN_ID));
    assert!(ids.contains(&MINECRAFT_COUPLER_PLUGIN_ID));
    assert!(records.iter().all(|r| r.source == PluginSource::Builtin));
    let terra = records
        .iter()
        .find(|r| r.manifest.id == TERRACOTTA_PLUGIN_ID)
        .unwrap();
    assert!(terra.permissions.contains(Permission::NetListenLocal));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn routing_prefers_terracotta_over_generic_easytier() {
    let dir = temp_dir();
    let mgr = PluginManager::new(&dir).unwrap();
    let plan = mgr.plan(PluginKind::Adapter, Some("minecraft-java"));
    // 两条内置适配器都覆盖全部游戏；能与上游互通的陶瓦应是首选
    assert_eq!(plan.primary(), Some(TERRACOTTA_PLUGIN_ID));
    assert!(plan.fallbacks().contains(&EASYTIER_PLUGIN_ID));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn game_registry_is_loaded() {
    let dir = temp_dir();
    let mgr = PluginManager::new(&dir).unwrap();
    assert!(mgr.games().iter().any(|g| g.id == "minecraft-java"));
}

#[test]
fn disabled_plugin_is_not_routed() {
    let dir = temp_dir();
    let mgr = PluginManager::new(&dir).unwrap();
    // 写启用状态需要 Plugins 目录存在（注册表文件落在那里）。
    std::fs::create_dir_all(dir.join("Plugins")).unwrap();
    mgr.set_enabled(TERRACOTTA_PLUGIN_ID, false).unwrap();

    // 停用首选后，通用 EasyTier 适配器仍在候选里（回退链），但首选必须变
    let plan = mgr.plan(PluginKind::Adapter, None);
    assert_ne!(plan.primary(), Some(TERRACOTTA_PLUGIN_ID));
    assert_eq!(plan.primary(), Some(EASYTIER_PLUGIN_ID));

    // 两条都停用后才是空计划
    mgr.set_enabled(EASYTIER_PLUGIN_ID, false).unwrap();
    assert!(mgr.plan(PluginKind::Adapter, None).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn broadcast_context_is_safe_without_plugins() {
    let dir = temp_dir();
    let mgr = PluginManager::new(&dir).unwrap();
    mgr.broadcast_context(&crate::plugin::protocol::PluginContext {
        role: "host".to_string(),
        ..Default::default()
    });
    assert!(!mgr.peer_summaries().is_empty());
}

#[test]
fn gateway_is_not_started_until_async_start() {
    let dir = temp_dir();
    let mgr = PluginManager::new(&dir).unwrap();
    let info = mgr.gateway_info();
    assert_eq!(info["running"], serde_json::json!(false));
    // 网关未启动时不应泄露任何地址信息。
    assert!(info.get("endpoint").is_none());
}

#[test]
fn builtin_records_are_all_registered_as_builtin_source() {
    let dir = temp_dir();
    let mgr = PluginManager::new(&dir).unwrap();
    assert!(mgr
        .list()
        .iter()
        .all(|record| record.source == PluginSource::Builtin));
    let _ = std::fs::remove_dir_all(&dir);
}

/// peer 的可调用列表是**三道闸门**的交集：已启用、未被拉黑、生效了 `peer_message`。
///
/// 这条用例把"目标方没声明就收不到消息"钉住——它是权限模型双向闸门的接收侧，
/// 一旦退化，任何插件都能往别的插件里塞消息。
#[test]
fn peer_list_only_exposes_declared_and_granted_plugins() {
    let dir = temp_dir();
    std::fs::create_dir_all(dir.join("Plugins")).unwrap();
    let plugin_dir = dir.join("Plugins").join("dev.example.peer");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.json"),
        serde_json::json!({
            "id": "dev.example.peer",
            "name": "示例对端",
            "version": "1.0.0",
            "kind": "utility",
            "permissions": ["peer_message", "fs_plugin_data"]
        })
        .to_string(),
    )
    .unwrap();

    let mgr = PluginManager::new(&dir).unwrap();

    // 未验签插件默认停用 → 不可见
    assert!(
        mgr.peer_list("dev.a.a").is_empty(),
        "未启用的插件不得出现在可调用列表里"
    );

    mgr.set_enabled("dev.example.peer", true).unwrap();
    // 已启用但用户没授权 peer_message（未验签插件只拿到 MINIMAL）→ 仍不可见
    assert!(
        mgr.peer_list("dev.a.a").is_empty(),
        "未授予 peer_message 的插件不得出现在可调用列表里"
    );

    mgr.set_grants(
        "dev.example.peer",
        Some(vec![Permission::PeerMessage, Permission::FsPluginData]),
    )
    .unwrap();
    let list = mgr.peer_list("dev.a.a");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].plugin_id, "dev.example.peer");
    assert_eq!(list[0].version, "1.0.0");
    assert!(!list[0].alive, "没有握过手，alive 必须是 false");

    // 自己不会出现在自己的列表里
    assert!(mgr.peer_list("dev.example.peer").is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 目标方闸门：**没拿到 `peer_message` 的插件，核心直接拒绝中转**。
///
/// 这是"双向闸门"的接收侧。少了它，任何持有 `peer_message` 的插件都能往
/// 任意插件里塞消息（哪怕对方从没声明要参与互调）。
#[tokio::test]
async fn relay_rejects_target_without_peer_message() {
    let dir = temp_dir();
    std::fs::create_dir_all(dir.join("Plugins")).unwrap();
    let plugin_dir = dir.join("Plugins").join("dev.example.peer");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.json"),
        serde_json::json!({
            "id": "dev.example.peer",
            "name": "示例对端",
            "version": "1.0.0",
            "kind": "utility",
            "permissions": ["peer_message"]
        })
        .to_string(),
    )
    .unwrap();

    let mgr = PluginManager::new(&dir).unwrap();
    mgr.set_enabled("dev.example.peer", true).unwrap();

    // 已启用，但未授权 peer_message（未验签插件只拿到 MINIMAL）
    let request = crate::plugin::peer::CallRequest {
        to: "dev.example.peer".into(),
        method: "room.list".into(),
        params: serde_json::Value::Null,
        depth: 0,
        launch: false,
        timeout_ms: 1_000,
    };
    let err = super::peer_hub::relay_call(&mgr.inner, "dev.a.a", &request)
        .await
        .unwrap_err();
    assert_eq!(
        err.code,
        crate::plugin::protocol::error_code::FORBIDDEN.to_string()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 更新前的有序停机是**幂等**的，且停机后不再拉起任何插件进程。
///
/// 这条用例锁的是"更新失败后还能继续用"与"退出时不会有新进程冒出来"两件事：
/// `stop_for_exit` 会被 `install_update_command` 与 `RunEvent::Exit` 各调一次。
#[tokio::test]
async fn stop_for_exit_is_idempotent_and_blocks_new_launches() {
    let dir = temp_dir();
    std::fs::create_dir_all(dir.join("Plugins")).unwrap();
    let plugin_dir = dir.join("Plugins").join("dev.example.late");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::write(
        plugin_dir.join("plugin.json"),
        serde_json::json!({
            "id": "dev.example.late",
            "name": "退出后才来的插件",
            "version": "1.0.0",
            "kind": "utility",
            "permissions": ["fs_plugin_data"],
            "runtime": { "kind": "process", "entry": "bin/never-exists.exe" }
        })
        .to_string(),
    )
    .unwrap();

    let mgr = PluginManager::new(&dir).unwrap();
    mgr.set_enabled("dev.example.late", true).unwrap();

    mgr.stop_for_exit().await;
    // 再调一次不能 panic（`launch_lock` 可重入地拿一次，已 drain 的表现在是空的）
    mgr.stop_for_exit().await;

    let err = match mgr.provider("dev.example.late").await {
        Ok(_) => panic!("停机后不得再拉起插件"),
        Err(e) => e,
    };
    assert_eq!(
        err.code,
        crate::plugin::protocol::error_code::UNAVAILABLE.to_string(),
        "停机后不得再拉起插件: {err:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 把插件目录打成 `.mclink-plugin`，与 `pnpm pack:plugin --no-sign` **同形态**：
/// 目录内带 `integrity.txt`（每行 `<sha256><两个空格><相对路径>`）但没有 `integrity.sig`。
///
/// 这个形态是安装器最容易出错的一处（"清单在、签名不在"）：测试必须覆盖它，
/// 否则"官方打包工具产出的调试包装不上"不会被发现。
fn pack_unsigned(source: &std::path::Path, target: &std::path::Path) {
    fn copy_tree(root: &std::path::Path, current: &std::path::Path, dest: &std::path::Path) {
        for entry in std::fs::read_dir(current).unwrap().flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap();
            let out = dest.join(rel);
            if path.is_dir() {
                std::fs::create_dir_all(&out).unwrap();
                copy_tree(root, &path, dest);
            } else if path.is_file() {
                std::fs::copy(&path, &out).unwrap();
            }
        }
    }
    fn collect_files(
        root: &std::path::Path,
        current: &std::path::Path,
        out: &mut Vec<String>,
    ) {
        for entry in std::fs::read_dir(current).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_files(root, &path, out);
            } else if path.is_file() {
                out.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }

    use sha2::{Digest, Sha256};

    let stage = target.with_extension("stage");
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).unwrap();
    copy_tree(source, source, &stage);

    let mut files = Vec::new();
    collect_files(&stage, &stage, &mut files);
    files.sort();
    let mut list = String::new();
    for rel in &files {
        let bytes = std::fs::read(stage.join(rel)).unwrap();
        list.push_str(&format!("{:x}  {rel}\n", Sha256::digest(&bytes)));
    }
    std::fs::write(stage.join("integrity.txt"), list).unwrap();
    files.push("integrity.txt".to_string());
    files.sort();

    let mut builder = tar::Builder::new(Vec::new());
    for rel in &files {
        builder.append_path_with_name(stage.join(rel), rel).unwrap();
    }
    let raw = builder.into_inner().unwrap();

    let file = std::fs::File::create(target).unwrap();
    let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    std::io::copy(&mut raw.as_slice(), &mut encoder).unwrap();
    encoder.finish().unwrap();
    let _ = std::fs::remove_dir_all(&stage);
}

/// 端到端：安装未签名包 → 注册表可见且已启用 → 能生成 Host 描述符 → 卸载干净。
///
/// 这是"插件网关/Node Host 对用户真的可用"的最小闭环：缺任何一环，
/// 用户装完看到的就是"列表里没有 / 打开了但连不上"。
#[test]
fn installed_unsigned_package_is_runnable_and_host_ready() {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("sdk")
        .join("host")
        .join("examples")
        .join("echo-adapter");
    let package = dir.join("echo.mclink-plugin");
    pack_unsigned(&source, &package);

    let mgr = PluginManager::new(&dir).unwrap();
    let installed = mgr.install_package(&package, true).unwrap();
    assert_eq!(installed.id, "dev.mclink.example.host-echo");
    assert_eq!(installed.trust, TrustLevel::Unsigned);

    // 未签名安装本身就是用户的显式动作，安装器会顺带启用它。
    let record = mgr.get(&installed.id).expect("安装后必须出现在注册表里");
    assert!(record.enabled, "安装后应已启用");
    assert!(record.manifest.runtime.is_host(), "示例应走 Node Host");
    assert!(record.incompatibility().is_none(), "hostRange 应兼容当前核心");

    // Host 描述符能生成：Node Host 才真的能接管这枚插件。
    let descriptor =
        crate::node_host::HostDescriptor::from_record(&record, &dir, Vec::new()).unwrap();
    assert_eq!(descriptor.id, installed.id);
    assert!(descriptor.entry.ends_with("main.cjs"), "{}", descriptor.entry);

    // 卸载只删安装目录；数据目录保留（下次装回来还能用）。
    mgr.uninstall(&installed.id, false).unwrap();
    assert!(mgr.get(&installed.id).is_none(), "卸载后注册表应移除");
    assert!(!dir.join("Plugins").join(&installed.id).exists());
    assert!(dir.join("PluginData").join(&installed.id).is_dir());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 未签名包在用户明确确认前必须被拒绝——这是安装器唯一的准入闸门。
#[test]
fn unsigned_package_is_rejected_without_explicit_confirmation() {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("sdk")
        .join("host")
        .join("examples")
        .join("echo-adapter");
    let package = dir.join("echo.mclink-plugin");
    pack_unsigned(&source, &package);

    let mgr = PluginManager::new(&dir).unwrap();
    let err = mgr.install_package(&package, false).unwrap_err();
    assert!(err.contains("未签名"), "{err}");
    assert!(
        mgr.get("dev.mclink.example.host-echo").is_none(),
        "拒绝安装后不得留下注册表条目"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
