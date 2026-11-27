//! 账号。
//!
//! 这里有两份**互不影响**的数据：
//!
//! 1. 离线身份（`Setting/account.yml`）：玩家名 + 按 Minecraft 离线模式算法生成的 UUID。
//!    同一个名字永远得到同一个 UUID，改名即换身份——服务端可以先用 UUID 认人，
//!    再把在线账号绑定上去，不必迁移历史数据。
//! 2. 在线账号（`Setting/account-auth.yml`）：棱镜 Prism 账号中心的访问令牌与会话。
//!    登录**不修改**玩家名，改名也**不打断**在线会话。
//!
//! 两者都不允许经 `save_setting` 整段改写。

pub mod auth;
pub mod callback;
pub mod model;
pub mod oauth;
pub mod service;
pub mod uuid;

pub use auth::{AccountSession, AuthService};
pub use callback::CallbackOutcome;
pub use model::OfflineAccount;
pub use service::AccountService;

/// 当前时间（epoch 毫秒）。0 表示取不到系统时间，读方应按"没有记录"处理。
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
