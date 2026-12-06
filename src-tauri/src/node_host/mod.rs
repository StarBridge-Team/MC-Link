//! Node Host：Node 轨道的统一运行时。
//!
//! 只承载 `runtime.engine = "host"` 的 Node 插件；内置插件与原生 `process`
//! 插件继续走既有路径。Rust 仍是信任与权限的唯一权威，Host 只接收描述符并在
//! 代理层做第二次检查。
//!
//! ```text
//! plugin/manifest (v2) ──> PluginManager ──> NodeHost（supervisor）
//!                                             ├─ rpc      stdio NDJSON
//!                                             ├─ runtime  Node LTS 安装/校验
//!                                             └─ Host 子进程 ──> worker(fork)
//! ```

pub mod model;
pub mod rpc;
pub mod runtime;
pub mod supervisor;

pub use model::{HostDescriptor, HostEvent, NodeHostStatus};
pub use supervisor::{NodeHost, HOST_SCRIPT};

#[cfg(test)]
mod tests;