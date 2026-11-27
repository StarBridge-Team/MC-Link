//! 后端运行配置（`<root>/config.toml`）。
//!
//! # 与用户设置的分工
//!
//! `Setting/*.yml` 是**用户设置**：主题、背景、语言、联机参数，由前端 `settings`
//! 注册表驱动，字段变更要配套界面与 i18n。`config.toml` 是**核心运行参数**：
//! 日志级别、Node Host 开关与超时、网关并发上限。它不该出现在设置界面里，
//! 用户通常也不需要碰它。
//!
//! # 损坏处理
//!
//! 走 [`crate::persist`] 的统一约定：文件缺失 → 默认值；解析失败 → 把原文件隔离为
//! `.corrupt-<时间戳>` 后使用默认值，**绝不覆盖**。字段值再做一次夹取，防止手写的
//! 极端值（0 并发、1 小时超时）把运行期拖死。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::persist::Loaded;
use crate::portable::RootLayout;

/// 当前配置结构版本。
pub const CONFIG_VERSION: u32 = 1;

/// 后端运行配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// 结构版本。高于 [`CONFIG_VERSION`] 时拒绝使用（见 [`load`]）。
    pub version: u32,
    pub logging: LoggingConfig,
    pub node_host: NodeHostConfig,
    pub gateway: GatewayConfig,
}

/// 日志配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// `trace` / `debug` / `info` / `warn` / `error`。
    pub level: String,
    /// 是否同时写 `<root>/Logs/mclink.log`。
    pub file: bool,
}

/// Node Host 配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodeHostConfig {
    /// 是否启用 Host。B11 起默认开启；`engine=host` 插件仍按需拉起 Host 进程，
/// 没有这类插件时不会常驻。设为 `false` 是排障用的总开关。
    pub enabled: bool,
    /// 锁定的 Node 主版本（如 `"24"`）。Host 运行时按它选择 `Runtime/node/<version>`。
    pub node_version: String,
    /// 进程崩溃后的最大重启次数（10 分钟窗口内）。
    pub max_restarts: u32,
    /// 单次 RPC 默认超时（毫秒）。
    pub request_timeout_ms: u64,
}

/// 插件网关配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GatewayConfig {
    /// 同时处理的入站连接上限。
    pub max_inflight: usize,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            logging: LoggingConfig::default(),
            node_host: NodeHostConfig::default(),
            gateway: GatewayConfig::default(),
        }
    }
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            file: true,
        }
    }
}

impl Default for NodeHostConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            node_version: "24".to_string(),
            max_restarts: 5,
            request_timeout_ms: 30_000,
        }
    }
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self { max_inflight: 32 }
    }
}

impl AppConfig {
    /// 夹取到核心允许的范围。返回是否有字段被改写（便于日志留痕）。
    pub fn normalize(&mut self) -> bool {
        let mut changed = false;

        if self.version == 0 {
            self.version = CONFIG_VERSION;
            changed = true;
        }

        let level = self.logging.level.trim().to_ascii_lowercase();
        let normalized_level = match level.as_str() {
            "trace" | "debug" | "info" | "warn" | "error" => level,
            _ => {
                changed = true;
                "info".to_string()
            }
        };
        if self.logging.level != normalized_level {
            self.logging.level = normalized_level;
            changed = true;
        }

        let node_version = self.node_host.node_version.trim();
        if node_version.is_empty() {
            self.node_host.node_version = "24".to_string();
            changed = true;
        } else if node_version != self.node_host.node_version {
            self.node_host.node_version = node_version.to_string();
            changed = true;
        }

        let max_restarts = self.node_host.max_restarts.clamp(0, 20);
        if max_restarts != self.node_host.max_restarts {
            self.node_host.max_restarts = max_restarts;
            changed = true;
        }

        let timeout = self.node_host.request_timeout_ms.clamp(1_000, 300_000);
        if timeout != self.node_host.request_timeout_ms {
            self.node_host.request_timeout_ms = timeout;
            changed = true;
        }

        let max_inflight = self.gateway.max_inflight.clamp(1, 256);
        if max_inflight != self.gateway.max_inflight {
            self.gateway.max_inflight = max_inflight;
            changed = true;
        }

        changed
    }
}

/// 配置文件路径。
pub fn path(layout: &RootLayout) -> PathBuf {
    layout.config_file()
}

/// 读取配置。
///
/// - 文件不存在：返回默认值，`recovered == false`；
/// - 解析失败：隔离原文件并使用默认值（由 `persist::load_toml` 完成）；
/// - `version` 高于当前支持：返回错误（调用方应使用默认值并提示用户升级，**不要**回写文件）。
pub fn load(layout: &RootLayout) -> Result<Loaded<AppConfig>, String> {
    let mut loaded = crate::persist::load_toml::<AppConfig>(&path(layout))?;

    if loaded.value.version > CONFIG_VERSION {
        return Err(format!(
            "配置文件 {} 的结构版本为 {}，高于当前客户端支持的 {}；\
             已保留原文件并改用默认配置（请升级 MC Link 或手动修正）",
            path(layout).display(),
            loaded.value.version,
            CONFIG_VERSION
        ));
    }

    loaded.value.normalize();
    Ok(loaded)
}

/// 保存配置（原子写入）。
///
/// 当前没有设置界面写入它；B10 的 Host 开关与 B12 的诊断界面会用到。
#[allow(dead_code)]
pub fn save(layout: &RootLayout, config: &AppConfig) -> Result<(), String> {
    let mut config = config.clone();
    config.version = CONFIG_VERSION;
    config.normalize();
    crate::persist::save_toml(&path(layout), &config)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "mclink-config-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn layout(root: &PathBuf) -> RootLayout {
        RootLayout::new(root)
    }

    #[test]
    fn missing_file_yields_defaults_without_writing() {
        let root = temp_root("missing");
        let loaded = load(&layout(&root)).unwrap();
        assert_eq!(loaded.value, AppConfig::default());
        assert!(!loaded.recovered);
        assert!(
            !path(&layout(&root)).exists(),
            "读取缺失配置不得顺手创建文件"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn round_trip_preserves_values() {
        let root = temp_root("roundtrip");
        let mut config = AppConfig::default();
        config.logging.level = "debug".to_string();
        config.logging.file = false;
        config.node_host.enabled = true;
        config.node_host.node_version = "24".to_string();
        config.gateway.max_inflight = 64;
        save(&layout(&root), &config).unwrap();

        let loaded = load(&layout(&root)).unwrap();
        assert_eq!(loaded.value, config);
        assert!(!loaded.recovered);
        let text = std::fs::read_to_string(path(&layout(&root))).unwrap();
        assert!(text.contains("version = 1"), "{text}");
        assert!(text.contains("[node_host]"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_file_is_quarantined_and_defaults_used() {
        let root = temp_root("corrupt");
        let file = path(&layout(&root));
        std::fs::write(&file, "version = [not toml").unwrap();

        let loaded = load(&layout(&root)).unwrap();
        assert!(loaded.recovered, "损坏配置应报告 recovered");
        assert_eq!(loaded.value, AppConfig::default());
        assert!(loaded.backup.is_some(), "应产生隔离备份");
        assert!(!file.exists(), "损坏原文件应已被隔离改名");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn future_version_is_rejected_without_overwrite() {
        let root = temp_root("future");
        let file = path(&layout(&root));
        std::fs::write(&file, "version = 99\n").unwrap();
        let err = load(&layout(&root)).unwrap_err();
        assert!(err.contains("高于当前客户端支持"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "version = 99\n",
            "拒绝时必须保留原文件"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn normalize_clamps_extreme_values() {
        let mut config = AppConfig {
            version: 0,
            ..AppConfig::default()
        };
        config.logging.level = "LOUD".to_string();
        config.node_host.node_version = "   ".to_string();
        config.node_host.max_restarts = 999;
        config.node_host.request_timeout_ms = 10;
        config.gateway.max_inflight = 0;

        assert!(config.normalize());
        assert_eq!(config.version, CONFIG_VERSION);
        assert_eq!(config.logging.level, "info");
        assert_eq!(config.node_host.node_version, "24");
        assert_eq!(config.node_host.max_restarts, 20);
        assert_eq!(config.node_host.request_timeout_ms, 1_000);
        assert_eq!(config.gateway.max_inflight, 1);
    }

    #[test]
    fn load_normalizes_values() {
        let root = temp_root("normalize");
        let file = path(&layout(&root));
        std::fs::write(
            &file,
            "version = 1\n[logging]\nlevel = \"VERBOSE\"\n[node_host]\nmax_restarts = 100\n",
        )
        .unwrap();

        let loaded = load(&layout(&root)).unwrap();
        assert_eq!(loaded.value.logging.level, "info");
        assert_eq!(loaded.value.node_host.max_restarts, 20);
        let _ = std::fs::remove_dir_all(&root);
    }
}
