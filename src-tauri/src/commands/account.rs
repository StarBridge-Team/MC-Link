//! 账号命令：离线玩家名 + 棱镜 Prism 在线账号。
//!
//! 两份数据互不影响（见 `domain::account` 的模块文档）：
//! - `account.yml`：玩家名与离线 UUID，UUID 由后端按离线模式算法生成，
//!   **不接受前端传入**——否则身份标识就成了可以随便改的值；
//! - `account-auth.yml`：在线账号令牌与会话，令牌**不出后端**，前端只拿会话视图。

use std::sync::Arc;
use std::time::Duration;

use tauri::Emitter;

use crate::core::error::{AppError, AppResult};
use crate::core::events::topic;
use crate::domain::account::oauth;
use crate::domain::account::{AccountService, AccountSession, AuthService, CallbackOutcome, OfflineAccount};

/// 账号会话变化事件（登录/退出后广播，让每个窗口的投影都刷新）。
/// 主题定义在 `core::events::topic`：调用点不写裸字符串。

/// 当前离线账号；从未注册过时返回 `null`。
#[tauri::command]
pub(crate) fn account_get(
    accounts: tauri::State<'_, Arc<AccountService>>,
) -> Result<Option<OfflineAccount>, String> {
    accounts.get()
}

/// 注册或改名。同名重复调用是幂等的（UUID 不变）。
#[tauri::command]
pub(crate) fn account_register(
    accounts: tauri::State<'_, Arc<AccountService>>,
    name: String,
) -> Result<OfflineAccount, String> {
    accounts.register(&name)
}

/// 当前在线账号；未登录时为 `null`。只读本地会话，不联网。
#[tauri::command]
pub(crate) fn account_session_get(
    auth: tauri::State<'_, Arc<AuthService>>,
) -> AppResult<Option<AccountSession>> {
    auth.session()
}

/// 发起在线账号授权：开浏览器，并在 `127.0.0.1` 上临时监听回调。
///
/// 这是一个会**长时间等待**的命令（上限三分钟）：前端应当在等待期间显示
/// "等待浏览器完成授权"，并允许用户取消（`account_login_cancel`）。
#[tauri::command]
pub(crate) async fn account_login(
    app: tauri::AppHandle,
    auth: tauri::State<'_, Arc<AuthService>>,
) -> AppResult<AccountSession> {
    let auth = auth.inner().clone();
    let pending = auth.begin()?;

    // 浏览器打不开就等于这次授权不可能完成：立刻释放端口与"进行中"标记，
    // 否则用户下一次点登录只会得到「已有一次登录正在进行」。
    if let Err(e) = tauri_plugin_opener::open_url(&pending.url, None::<&str>) {
        auth.finish();
        return Err(AppError::new(
            "browser-failed",
            format!("无法打开浏览器完成授权：{}", e),
        ));
    }

    // 阻塞监听放到专门的阻塞线程上：命令本身在异步运行时里，不能卡住事件循环。
    let waited = tokio::task::spawn_blocking(move || pending.wait())
        .await
        .map_err(|e| AppError::internal(format!("授权等待任务异常退出：{}", e)))?;
    auth.finish();

    // 令牌包一层 `Zeroizing`：用完即抹，不让它长时间留在堆上。
    let token = match waited? {
        CallbackOutcome::Token { token } => zeroize::Zeroizing::new(token),
        CallbackOutcome::Denied => {
            return Err(AppError::new("login-denied", "你取消了授权"));
        }
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| AppError::internal(format!("创建 HTTP 客户端失败：{}", e)))?;
    let user = oauth::fetch_user(&client, token.as_str()).await?;
    let session = auth.store(token.as_str(), &user)?;

    emit_session(&app, Some(session.clone()));
    Ok(session)
}

/// 取消正在等待的授权。返回是否确实有一次授权在等。
#[tauri::command]
pub(crate) fn account_login_cancel(auth: tauri::State<'_, Arc<AuthService>>) -> bool {
    auth.cancel()
}

/// 退出在线账号：删除本地会话（令牌一并消失）。
#[tauri::command]
pub(crate) fn account_logout(
    app: tauri::AppHandle,
    auth: tauri::State<'_, Arc<AuthService>>,
) -> AppResult<()> {
    auth.logout()?;
    emit_session(&app, None);
    Ok(())
}

fn emit_session(app: &tauri::AppHandle, session: Option<AccountSession>) {
    if let Err(e) = app.emit(topic::ACCOUNT_SESSION, session) {
        eprintln!("[账号] 会话事件发送失败: {}", e);
    }
}
