//! 清单 v2 的运行时引擎与沙箱声明。
//!
//! 从 `manifest.rs` 拆出：这些是**清单结构**的一部分，但校验规则与 v1 字段无关，
//! 单独成模块让主文件保持在行数上限内。

use serde::{Deserialize, Serialize};

/// Node 轨道的执行引擎。
///
/// - [`RuntimeEngine::Bun`]：旧轨道，核心拉起 Bun + 回环 WebSocket（缺省值，旧清单无需改动）；
/// - [`RuntimeEngine::Host`]：Node Host 轨道，核心拉起 Node LTS 子进程，插件以 CJS
///   `apply(ctx)` 形式在隔离 worker 中运行（见 `docs/plugin-gateway-reload.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeEngine {
    #[default]
    Bun,
    Host,
}

impl RuntimeEngine {
    pub fn as_str(&self) -> &'static str {
        match self {
            RuntimeEngine::Bun => "bun",
            RuntimeEngine::Host => "host",
        }
    }
}

/// Host worker 的沙箱声明（`sandbox` 字段）。
///
/// **不是**"插件请求的权限"：权限仍由 `permissions` + 信任度决定。这里只描述
/// worker 的文件系统可见范围、网络模式与是否允许起子进程；Host 与 Rust 两侧都会
/// 按它收紧，声明得再宽也突破不了 `permissions`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SandboxSpec {
    /// 可读根（`pluginData` / `pluginDir` / `gameDirs`）。写永远只允许 `pluginData`。
    pub fs_roots: Vec<String>,
    /// 网络模式。v1 只支持 `declared`（按权限代理）。
    pub network: String,
    /// 是否允许 `child_process`。engine=host v1 **必须为 false**。
    pub allow_child_process: bool,
}

impl Default for SandboxSpec {
    fn default() -> Self {
        Self {
            fs_roots: vec!["pluginData".to_string()],
            network: "declared".to_string(),
            allow_child_process: false,
        }
    }
}

impl SandboxSpec {
    /// 允许的根名。写死在核心里，清单不能借此访问任意路径。
    pub const ROOTS: &'static [&'static str] = &["pluginData", "pluginDir", "gameDirs"];

    pub fn normalize(&mut self) {
        self.fs_roots.iter_mut().for_each(|root| {
            let lower = root.trim().to_ascii_lowercase();
            // 保留清单里的书写形态会让 `plugindata` 之类的大小写变体在
            // 校验期才报错；这里直接归一成规范名，未知根保持原样由校验拒绝。
            *root = Self::ROOTS
                .iter()
                .find(|known| known.eq_ignore_ascii_case(&lower))
                .map(|known| known.to_string())
                .unwrap_or(lower);
        });
        self.fs_roots.sort();
        self.fs_roots.dedup();
        self.network = self.network.trim().to_ascii_lowercase();
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.fs_roots.is_empty() {
            return Err("sandbox.fsRoots 不能为空（至少要有 pluginData）".to_string());
        }
        for root in &self.fs_roots {
            if !Self::ROOTS.contains(&root.as_str()) {
                return Err(format!(
                    "sandbox.fsRoots 含未知根 `{root}`（允许: {}）",
                    Self::ROOTS.join(", ")
                ));
            }
        }
        if !self.fs_roots.iter().any(|r| r == "pluginData") {
            return Err("sandbox.fsRoots 必须包含 pluginData（插件唯一的可写目录）".to_string());
        }
        if self.network != "declared" {
            return Err(format!(
                "sandbox.network 只支持 `declared`（收到 `{}`）",
                self.network
            ));
        }
        if self.allow_child_process {
            return Err(
                "engine=host v1 不允许 sandbox.allowChildProcess=true；请用 ctx.game.launch"
                    .to_string(),
            );
        }
        Ok(())
    }
}