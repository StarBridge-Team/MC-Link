//! Node LTS 运行时的定位、安装与校验。
//!
//! # 与 Bun 运行时的关系
//!
//! `plugin::runtime` 是**旧 Node 轨道（Bun）**；本模块只服务 `engine=host`。
//! 两者共用 [`crate::downloader::verified`]（多镜像、SHA256 强制、断点续传），
//! 核心里不出现第二套下载实现。
//!
//! # 版本目录
//!
//! `config.toml` 只锁定**主版本**（如 `24`），落盘为
//! `<root>/Runtime/node/24/`。这样补丁版本升级不需要改配置；实际安装版本写在
//! 目录内的 `node.json`，诊断界面据此展示。
//!
//! # 原子替换与 `.prev`
//!
//! 解压到 `<major>.tmp-<rand>`，找到真正的 `node(.exe)` 后整目录 rename 到目标；
//! 目标已存在时先改名为 `<major>.prev`，失败则恢复。Windows 上正在运行的
//! `node.exe` 会阻止 rename —— 调用方必须先停 Host（`NodeHost::shutdown`）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::asset_server::{assets_server_url, join};
use crate::portable::RootLayout;

mod archive;

use self::archive::{archive_file_name, extract_archive, find_node_exe, package_root};

/// 开发/测试用的 Node 覆盖变量。
pub const DEV_OVERRIDE_ENV: &str = "MC_LINK_NODE";

/// 运行时状态文件名。
const STATE_FILE: &str = "node.json";

/// 下载缓存目录名。
const DOWNLOAD_DIR: &str = ".download";

/// 可执行文件名。
pub fn node_file_name() -> &'static str {
    if cfg!(windows) {
        "node.exe"
    } else {
        "node"
    }
}

/// 主版本对应的安装目录。
pub fn node_dir(layout: &RootLayout, major: &str) -> PathBuf {
    layout.node_runtime_dir().join(major.trim())
}

/// 可执行文件路径（Windows 平铺，Unix 在 `bin/`）。
pub fn node_exe(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join(node_file_name())
    } else {
        dir.join("bin").join(node_file_name())
    }
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_FILE)
}

/// 资源服务器上的 Node 运行时清单。
///
/// 与 Bun 的清单同形状；`urls` 指向官方 Node LTS 压缩包（Windows zip / Unix tar.gz）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRuntimeManifest {
    pub version: String,
    pub urls: Vec<String>,
    pub sha256: String,
    #[serde(default)]
    pub size: Option<u64>,
}

/// 安装记录。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeRuntimeState {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub installed_at: i64,
}

/// 面向界面的 Node 运行时状态。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRuntimeStatus {
    pub installed: bool,
    pub version: Option<String>,
    pub path: Option<String>,
    /// `config.toml` 锁定的主版本。
    pub pinned_version: String,
    /// `installed` / `dev-override` / `missing`。
    pub source: &'static str,
}

/// 读取安装记录（缺失/损坏返回 `None`）。
pub fn installed_state(dir: &Path) -> Option<NodeRuntimeState> {
    crate::persist::load_json::<NodeRuntimeState>(&state_path(dir))
        .ok()
        .map(|loaded| loaded.value)
        .filter(|state| !state.version.trim().is_empty())
}

/// 开发覆盖：`MC_LINK_NODE` 指向真实文件时才生效。
pub fn dev_override() -> Option<PathBuf> {
    let raw = std::env::var(DEV_OVERRIDE_ENV).ok()?;
    let path = PathBuf::from(raw.trim());
    path.is_file().then_some(path)
}

/// 解析出可用的 Node 可执行文件。
pub fn resolve(layout: &RootLayout, major: &str) -> Result<PathBuf, String> {
    if let Some(path) = dev_override() {
        return Ok(path);
    }
    let dir = node_dir(layout, major);
    let exe = node_exe(&dir);
    if exe.is_file() {
        return Ok(exe);
    }
    Err(format!(
        "Node Host 运行时未安装（期望 {}，主版本 {}）。请在「设置 → 插件」里安装运行时，\
         或设置 {} 指向本机 node",
        exe.display(),
        major,
        DEV_OVERRIDE_ENV
    ))
}

/// 当前状态（不发网络请求）。
pub fn status(layout: &RootLayout, major: &str) -> NodeRuntimeStatus {
    if let Some(path) = dev_override() {
        return NodeRuntimeStatus {
            installed: true,
            version: None,
            path: Some(path.to_string_lossy().to_string()),
            pinned_version: major.to_string(),
            source: "dev-override",
        };
    }
    let dir = node_dir(layout, major);
    let exe = node_exe(&dir);
    let state = installed_state(&dir);
    match (exe.is_file(), state) {
        (true, Some(state)) => NodeRuntimeStatus {
            installed: true,
            version: Some(state.version),
            path: Some(exe.to_string_lossy().to_string()),
            pinned_version: major.to_string(),
            source: "installed",
        },
        (true, None) => NodeRuntimeStatus {
            installed: true,
            version: None,
            path: Some(exe.to_string_lossy().to_string()),
            pinned_version: major.to_string(),
            source: "installed",
        },
        _ => NodeRuntimeStatus {
            installed: false,
            version: None,
            path: None,
            pinned_version: major.to_string(),
            source: "missing",
        },
    }
}

/// 是否有**已启用**的 host 引擎 Node 插件（决定要不要预热运行时）。
pub fn needed_by_enabled_plugins(records: &[crate::plugin::registry::PluginRecord]) -> bool {
    records.iter().any(|record| {
        record.enabled
            && record.trust.is_runnable()
            && record.manifest.runtime.kind == crate::plugin::manifest::RuntimeKind::Node
            && record.manifest.runtime.engine == crate::plugin::manifest::RuntimeEngine::Host
    })
}

fn manifest_url() -> String {
    let os = std::env::consts::OS;
    join(
        &assets_server_url(Path::new("")),
        &format!("runtime/node/{os}/manifest.json"),
    )
}

/// 拉取运行时可下载清单。
pub async fn fetch_manifest() -> Result<NodeRuntimeManifest, String> {
    let url = manifest_url();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))?;
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("拉取 Node 运行时清单失败（{url}）: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Node 运行时清单返回 {}（{url}）", resp.status()));
    }
    let manifest: NodeRuntimeManifest = resp
        .json()
        .await
        .map_err(|e| format!("解析 Node 运行时清单失败: {e}"))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

/// 清单完整性校验（纯函数）。
pub fn validate_manifest(manifest: &NodeRuntimeManifest) -> Result<(), String> {
    if manifest.version.trim().is_empty() {
        return Err("Node 运行时清单缺少 version".to_string());
    }
    if manifest.sha256.trim().len() != 64 || !manifest.sha256.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err("Node 运行时清单的 sha256 必须是 64 位十六进制".to_string());
    }
    if manifest.urls.iter().all(|u| u.trim().is_empty()) {
        return Err("Node 运行时清单没有可用的下载地址".to_string());
    }
    Ok(())
}

/// 安装（或复用）Node 运行时，返回实际安装的版本。
pub async fn ensure(layout: &RootLayout, major: &str) -> Result<String, String> {
    let lock = ensure_lock();
    let _guard = lock.lock().await;
    ensure_locked(layout, major).await
}

fn ensure_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn ensure_locked(layout: &RootLayout, major: &str) -> Result<String, String> {
    let dir = node_dir(layout, major);
    if let (true, Some(state)) = (node_exe(&dir).is_file(), installed_state(&dir)) {
        return Ok(state.version);
    }

    let manifest = fetch_manifest().await?;
    let archive_name = archive_file_name(&manifest)?;
    let download_dir = layout.node_runtime_dir().join(DOWNLOAD_DIR);
    std::fs::create_dir_all(&download_dir)
        .map_err(|e| format!("创建 Node 下载目录失败: {e}"))?;

    let client = reqwest::Client::new();
    let remote = crate::downloader::verified::RemoteFile {
        file: &archive_name,
        urls: &manifest.urls,
        sha256: &manifest.sha256,
        size: manifest.size,
    };
    crate::downloader::verified::download_verified(&download_dir, &client, &remote, |_, _| {})
        .await?;
    let archive = download_dir.join(&archive_name);

    let staging = layout
        .node_runtime_dir()
        .join(format!("{}.tmp-{}", major, crate::plugin::crypto::random_hex(4)));
    if staging.exists() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    std::fs::create_dir_all(&staging).map_err(|e| format!("创建 Node 解压目录失败: {e}"))?;
    let extract = extract_archive(&archive, &staging);
    if let Err(e) = extract {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }

    let Some(exe) = find_node_exe(&staging) else {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!(
            "Node 压缩包内未找到 {}（{}）",
            node_file_name(),
            archive.display()
        ));
    };
    let source_root = package_root(&exe, &staging);

    // 目标已存在时先移到 `.prev`：rename 是原子的，失败时还能恢复。
    let prev = dir
        .parent()
        .map(|p| p.join(format!("{}.prev", major)))
        .unwrap_or_else(|| dir.with_extension("prev"));
    if prev.exists() {
        let _ = std::fs::remove_dir_all(&prev);
    }
    let had_previous = dir.exists();
    if had_previous {
        std::fs::rename(&dir, &prev).map_err(|e| {
            let _ = std::fs::remove_dir_all(&staging);
            format!("备份旧 Node 运行时失败（{}）: {e}", dir.display())
        })?;
    }
    if let Err(e) = std::fs::rename(&source_root, &dir) {
        if had_previous {
            let _ = std::fs::rename(&prev, &dir);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("安装 Node 运行时失败（{}）: {e}", dir.display()));
    }
    let _ = std::fs::remove_dir_all(&staging);
    if prev.exists() {
        let _ = std::fs::remove_dir_all(&prev);
    }

    let state = NodeRuntimeState {
        version: manifest.version.clone(),
        sha256: manifest.sha256.to_ascii_lowercase(),
        installed_at: now_millis(),
    };
    crate::persist::save_json(&state_path(&dir), &state)?;
    Ok(manifest.version)
}

/// 从清单里选出压缩包文件名（按扩展名）。
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_layout() -> RootLayout {
        let root = std::env::temp_dir().join(format!(
            "mclink-node-runtime-{}",
            crate::plugin::crypto::random_hex(6)
        ));
        std::fs::create_dir_all(&root).unwrap();
        RootLayout::new(root)
    }

    #[test]
    fn missing_runtime_is_actionable() {
        std::env::remove_var(DEV_OVERRIDE_ENV);
        let layout = temp_layout();
        let err = resolve(&layout, "24").unwrap_err();
        assert!(err.contains("未安装"), "{err}");
        assert_eq!(status(&layout, "24").source, "missing");
        let _ = std::fs::remove_dir_all(&layout.root);
    }

    #[test]
    fn installed_layout_is_detected() {
        std::env::remove_var(DEV_OVERRIDE_ENV);
        let layout = temp_layout();
        let dir = node_dir(&layout, "24");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(node_exe(&dir), b"fake").unwrap();
        std::fs::write(
            state_path(&dir),
            serde_json::json!({ "version": "24.11.1", "sha256": "ab", "installed_at": 1 })
                .to_string(),
        )
        .unwrap();
        assert!(resolve(&layout, "24").unwrap().is_file());
        assert_eq!(status(&layout, "24").version.as_deref(), Some("24.11.1"));
        let _ = std::fs::remove_dir_all(&layout.root);
    }

    #[test]
    fn manifest_requires_sha256_and_archive_url() {
        let manifest = NodeRuntimeManifest {
            version: "24.11.1".into(),
            urls: vec!["https://example.invalid/node-v24.11.1-win-x64.zip".into()],
            sha256: "ab".repeat(32),
            size: Some(1),
        };
        validate_manifest(&manifest).unwrap();
        assert_eq!(archive_file_name(&manifest).unwrap(), "node.zip");

        let no_hash = NodeRuntimeManifest {
            sha256: "xyz".into(),
            ..manifest.clone()
        };
        assert!(validate_manifest(&no_hash).is_err());

        let no_archive = NodeRuntimeManifest {
            urls: vec!["https://example.invalid/node.tar.xz".into()],
            ..manifest
        };
        assert!(archive_file_name(&no_archive).is_err());
    }
}