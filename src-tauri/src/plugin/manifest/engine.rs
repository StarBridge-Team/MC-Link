//! 清单 v2 的运行时引擎与沙箱声明。
//!
//! 从 `manifest.rs` 拆出：这些是**清单结构**的一部分，但校验规则与 v1 字段无关，
//! 单独成模块让主文件保持在行数上限内。
//!
//! # B14：只剩 `host`
//!
//! 旧 Node 轨道（`engine = "bun"`，核心拉起 Bun + 回环 WebSocket）已在 B14 删除。
//! 枚举**保留一个成员**而不是把整个字段删掉，理由有三条：
//!
//! 1. `engine` 是清单的跨版本契约，将来出现第二套引擎时还要用它；
//! 2. 删字段会让老清单里的 `"engine": "bun"` 被 serde **静默忽略**，于是插件
//!    落到默认值上"看起来能加载"——那比报错更难排查；
//! 3. 反序列化期就给出**可操作**的报错（"改成 host + CJS 入口"），
//!    比"未知的运行时形态"更有用。
//!
//! 因此 `bun` 不是"兼容层"，而是**被明确拒绝的取值**。

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};

/// Node 轨道的执行引擎。
///
/// [`RuntimeEngine::Host`]：核心拉起 Node LTS 子进程，插件以 CJS `apply(ctx)` 形式
/// 在隔离 worker 中运行（见 `docs/plugin-gateway-reload.md`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeEngine {
    Host,
}

impl RuntimeEngine {
    pub fn as_str(&self) -> &'static str {
        match self {
            RuntimeEngine::Host => "host",
        }
    }
}

impl<'de> Deserialize<'de> for RuntimeEngine {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "host" => Ok(RuntimeEngine::Host),
            "bun" => Err(de::Error::custom(
                "runtime.engine=\"bun\" 已在 0.6.x 移除（B14）。Node 插件请改成 \
                 runtime.engine=\"host\"，入口用 CJS（.js/.cjs）并实现 apply(ctx)；\
                 参见 docs/plugin-gateway-reload.md 与 sdk/host",
            )),
            other => Err(de::Error::custom(format!(
                "未知的 runtime.engine `{other}`（目前只支持 \"host\"）"
            ))),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_is_the_only_accepted_engine() {
        let host: RuntimeEngine = serde_json::from_str("\"host\"").unwrap();
        assert_eq!(host, RuntimeEngine::Host);
        assert_eq!(host.as_str(), "host");
    }

    /// `bun` 必须**报错**而不是被静默忽略：静默会变成"插件看起来能加载"。
    #[test]
    fn bun_engine_is_rejected_with_actionable_message() {
        let err = serde_json::from_str::<RuntimeEngine>("\"bun\"").unwrap_err();
        let text = err.to_string();
        assert!(text.contains("host"), "报错要给出替代方案: {text}");
        assert!(text.contains("CJS"), "报错要说清入口要求: {text}");

        let unknown = serde_json::from_str::<RuntimeEngine>("\"deno\"").unwrap_err();
        assert!(unknown.to_string().contains("deno"));
    }
}
