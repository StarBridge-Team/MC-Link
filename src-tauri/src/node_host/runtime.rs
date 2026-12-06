//! Node LTS 运行时的定位、安装与校验。
//!
//! # 与旧 Node 轨道的关系
//!
//! 这里曾是两套 Node 运行期之一：`plugin::runtime` 管旧的共享 Bun 轨道，本模块只
//! 服务 `engine=host`。B14 删掉了 Bun 轨道，现在 Node 插件**只有**这一套运行时；
//! 下载仍复用 [`crate::downloader::verified`]（多镜像、SHA256 强制、断点续传），
//! 核心里不出现第二套下载实现。
//!
//! # 版本目录
//!
//! `config.toml` 只锁定**主版本**（如 `24`），落盘为
//! `<root>/Runtime/node/24/`。这样补丁版本升级不需要改配置；实际安装版本写在
//! 目录内的 `node.json`，诊断界面据此展示。
//!
//! # 原子替换与 `.prev` 回滚
//!
//! 解压到 `<major>.tmp-<rand>`，找到真正的 `node(.exe)` 后整目录 rename 到目标；
//! 目标已存在时先改名为 `<major>.prev`。这中间有**两个**可能失败的窗口，都必须能退回去：
//!
//! | 失败点 | 现场 | 处理 |
//! |---|---|---|
//! | 旧目录已移到 `.prev`，新目录还没就位 | 目标不存在 | 把 `.prev` 改回目标，返回错误 |
//! | 新目录已就位，安装记录还没写 | 新旧都在 | 删掉新目录、把 `.prev` 改回目标 |
//! | 进程在两次 rename 之间被杀（停电/崩溃） | 目标不存在、`.prev` 在 | 下次 [`resolve`] 时自动恢复 |
//!
//! 最后一条是**没有机会执行回滚代码**的情况，因此恢复逻辑放在解析路径上：
//! 只要"目标缺失而 `.prev` 存在"，就说明上次安装没走完，直接把它改回来。
//!
//! Windows 上正在运行的 `node.exe` 会阻止 rename —— 调用方必须先停 Host
//! （`NodeHost::shutdown`）。
//!
//! # 故障注入
//!
//! 上面两个窗口在生产里很难造出来。`MC_LINK_NODE_INSTALL_FAULT` 可以让安装流程在
//! 指定点**故意失败**，用来在真机上演练回滚（B13 验收）：取值 `after-backup` /
//! `after-swap`。正常使用不应设置它——设了就是"装一次失败一次"。
//!
//! # 清单来源：自家资源服务器优先，官方源兜底
//!
//! 清单本来只在资源服务器上（`runtime/node/<os>/manifest.json`）。但资源服务器未备案、
//! 或只是暂时不可达时，"装不上运行时"会让**所有** `engine=host` 插件直接不可用。
//! 因此拉清单失败时改从 `nodejs.org/dist` 的 `SHASUMS256.txt` 现取版本与哈希：
//! 官方清单就是 Node 的正式分发渠道，哈希仍由 `download_verified` 强制校验，安全性不变。
//! 顺序固定为"自家 → 官方"，不要反过来（自家能下发国内镜像，失败率更低）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::portable::RootLayout;

mod archive;
mod manifest;

pub use manifest::{fetch_manifest, validate_manifest, NodeRuntimeManifest};

use self::archive::{archive_file_name, extract_archive, find_node_exe, package_root};

/// 开发/测试用的 Node 覆盖变量。
pub const DEV_OVERRIDE_ENV: &str = "MC_LINK_NODE";

/// 安装故障注入变量（见模块文档；生产环境不应设置）。
pub const FAULT_ENV: &str = "MC_LINK_NODE_INSTALL_FAULT";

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

/// 上一代运行时的备份目录（`<major>.prev`，与 `<major>/` 同级）。
pub fn prev_dir(layout: &RootLayout, major: &str) -> PathBuf {
    let major = major.trim();
    layout.node_runtime_dir().join(format!("{major}.prev"))
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_FILE)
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
    // 上一次安装如果停在"两次 rename 之间"，这里把它接回来（见模块文档）
    recover_previous(&dir, &prev_dir(layout, major));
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
    recover_previous(&dir, &prev_dir(layout, major));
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
    records
        .iter()
        .any(|record| record.enabled && record.trust.is_runnable() && record.manifest.runtime.is_host())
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

    let manifest = fetch_manifest(major).await?;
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
    if let Err(e) = swap_into_place(
        &source_root,
        &dir,
        &prev_dir(layout, major),
        SwapFault::from_env(),
    ) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(&staging);

    let state = NodeRuntimeState {
        version: manifest.version.clone(),
        sha256: manifest.sha256.to_ascii_lowercase(),
        installed_at: now_millis(),
    };
    crate::persist::save_json(&state_path(&dir), &state)?;
    Ok(manifest.version)
}

/// 安装流程中的故障注入点。
///
/// 只在设置了 [`FAULT_ENV`] 时生效（见模块文档）；默认 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapFault {
    /// 正常流程。
    None,
    /// 旧目录已移到 `.prev`，新目录还没就位 —— 模拟"新目录放不进去"。
    AfterBackup,
    /// 新目录已就位，安装记录还没写 —— 模拟"记录写入前进程被杀"。
    AfterSwap,
}

impl SwapFault {
    /// 从环境变量读取；无法识别的取值按 `None` 处理并留痕，不阻断安装。
    fn from_env() -> Self {
        match std::env::var(FAULT_ENV).ok().as_deref().map(str::trim) {
            Some("after-backup") => Self::AfterBackup,
            Some("after-swap") => Self::AfterSwap,
            Some("") | None => Self::None,
            Some(other) => {
                tracing::warn!(
                    target: "node_host",
                    "忽略未知的 {FAULT_ENV}={other}（可选：after-backup / after-swap）"
                );
                Self::None
            }
        }
    }
}

/// 把解压好的 `source_root` 原子地放到 `dir`，旧目录先备份到 `prev`。
///
/// 详见模块文档的表格：**任何一步失败都必须让 `dir` 回到"旧的那份可用运行时"**，
/// 绝不允许出现"目标目录空了，`.prev` 里躺着唯一一份"的状态——那会让下次启动
/// 直接报"运行时未安装"，而用户手上其实有可用的备份。
fn swap_into_place(
    source_root: &Path,
    dir: &Path,
    prev: &Path,
    fault: SwapFault,
) -> Result<(), String> {
    // 上一次留下的 `.prev` 已经没有价值（目标目录还在，说明上次是成功的路径）
    if prev.exists() {
        let _ = std::fs::remove_dir_all(prev);
    }
    let had_previous = dir.exists();
    if had_previous {
        std::fs::rename(dir, prev).map_err(|e| {
            format!(
                "备份旧 Node 运行时失败（{}）: {e}。旧运行时保持原样，未做任何替换",
                dir.display()
            )
        })?;
    }

    if fault == SwapFault::AfterBackup {
        restore_previous(dir, prev, had_previous);
        return Err(format!(
            "Node 运行时安装被中断（故障注入 {FAULT_ENV}=after-backup），已恢复旧运行时"
        ));
    }

    if let Err(e) = std::fs::rename(source_root, dir) {
        restore_previous(dir, prev, had_previous);
        return Err(format!(
            "安装 Node 运行时失败（{}）: {e}。已恢复旧运行时",
            dir.display()
        ));
    }

    if fault == SwapFault::AfterSwap {
        // 新目录已经就位：把它删掉再恢复旧的，模拟"记录写入前进程被杀"后
        // 下一次启动看到的一致状态。
        let _ = std::fs::remove_dir_all(dir);
        restore_previous(dir, prev, had_previous);
        return Err(format!(
            "Node 运行时安装被中断（故障注入 {FAULT_ENV}=after-swap），已恢复旧运行时"
        ));
    }

    // 成功：备份没有再留着的必要（否则每换代一次就多占一份 100 MB 级目录）
    if prev.exists() {
        let _ = std::fs::remove_dir_all(prev);
    }
    Ok(())
}

/// 把 `.prev` 改回目标目录（只在确实备份过时动作）。
fn restore_previous(dir: &Path, prev: &Path, had_previous: bool) {
    if !had_previous {
        return;
    }
    if dir.exists() {
        // 目标位置上还留着半成品/新目录：先清掉，否则 rename 必失败
        let _ = std::fs::remove_dir_all(dir);
    }
    if prev.exists() {
        if let Err(e) = std::fs::rename(prev, dir) {
            tracing::error!(
                target: "node_host",
                "恢复旧 Node 运行时失败（{} → {}）: {e}；备份保留在原处",
                prev.display(),
                dir.display()
            );
        }
    }
}

/// 崩溃恢复：目标目录缺失而 `.prev` 存在时，把备份改回目标。
///
/// 只有一种情况会走到这里：上次安装在"旧目录已移走、新目录还没就位"之间被强杀。
/// 此时用户手上唯一的运行时在 `.prev` 里，不恢复就等于"运行时凭空消失"。
fn recover_previous(dir: &Path, prev: &Path) {
    if dir.exists() || !prev.exists() {
        return;
    }
    match std::fs::rename(prev, dir) {
        Ok(()) => tracing::warn!(
            target: "node_host",
            "检测到上次 Node 运行时安装未完成，已从 {} 恢复",
            prev.display()
        ),
        Err(e) => tracing::error!(
            target: "node_host",
            "恢复未完成的 Node 运行时安装失败（{} → {}）: {e}",
            prev.display(),
            dir.display()
        ),
    }
}


/// 从清单里选出压缩包文件名（按扩展名）。
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
