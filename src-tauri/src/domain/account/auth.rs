//! 在线账号会话（棱镜 Prism 账号中心）。
//!
//! `Setting/account-auth.yml` 的**唯一**读写方。与 `Setting/account.yml`（离线玩家名 +
//! 离线 UUID）是两份互相独立的数据：登录不改玩家名，改名不影响在线会话。
//!
//! # 令牌为什么要落盘
//!
//! 账号中心回调里带回的 `token` 就是该账号的访问令牌，会话期间的所有在线能力
//! （皮肤、后续的在线服务）都要用它。因此它必须跨重启保留。
//!
//! 代价写在明处：令牌是**明文**存在用户数据目录里（`persist` 的原子写入，
//! Unix 上额外收紧成 `0600`）。加密没有意义——密钥只能放在同一台机器的同一目录，
//! 拿到文件的攻击者同样拿得到密钥；真正该做的是"不把它发给前端、不写日志、退出即删"。
//! 想再进一步就得接系统凭据库（Windows DPAPI / macOS Keychain / libsecret），
//! 那是独立的一件事，不在本次范围内。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::core::error::{AppError, AppResult};
use crate::persist;

use super::callback::{Callback, CallbackOutcome};
use super::now_ms;
use super::oauth;

/// 在线会话文件（放在 `Setting/` 下，与 `account.yml` 并列）。
pub const AUTH_FILE: &str = "account-auth.yml";

/// 超过这个时间还没有结论的登录记录按"已放弃"处理。
///
/// 命令的 future 可能因为窗口被关闭而被丢弃，`finish()` 就没人调用了；没有这条，
/// 下一次登录会永远撞上「已有一次登录正在进行」。
const STALE_AFTER: Duration = Duration::from_secs(oauth::LOGIN_TIMEOUT.as_secs() + 30);

/// `Setting/account-auth.yml` 的磁盘结构。
///
/// 与 `account.yml` 一样用 `flatten` 收下未知键：这个文件将来加字段时，
/// 旧版本读到不认识的内容也**不能**把它们写丢。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthFile {
    pub token: String,
    pub username: String,
    pub email: String,
    pub uuid: String,
    /// 最近一次登录成功的时间（epoch ms）。
    pub logged_in_at: u64,
    /// 令牌来自哪个账号站点。将来若支持多个站点，这里决定令牌该发给谁。
    pub site: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_yaml::Value>,
}

/// 前端契约（camelCase）。**不含令牌**：令牌不出后端。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSession {
    pub username: String,
    pub email: Option<String>,
    pub uuid: Option<String>,
    pub logged_in_at: u64,
    pub site: String,
}

impl AccountSession {
    fn from_file(file: &AuthFile) -> Self {
        Self {
            username: file.username.trim().to_string(),
            email: non_empty(&file.email),
            uuid: non_empty(&file.uuid),
            logged_in_at: file.logged_in_at,
            site: if file.site.trim().is_empty() {
                oauth::SITE.to_string()
            } else {
                file.site.trim().to_string()
            },
        }
    }
}

/// 一次进行中的授权：给命令层拿去开浏览器并等待回调。
pub struct PendingLogin {
    /// 授权页地址（含本次随机的 `state` 与真实回调地址）。
    pub url: String,
    callback: Callback,
}

impl PendingLogin {
    /// 阻塞等待回调结论。只应在阻塞线程上调用（命令层用 `spawn_blocking`）。
    pub fn wait(self) -> AppResult<CallbackOutcome> {
        self.callback.wait()
    }
}

struct ActiveLogin {
    cancel: Arc<AtomicBool>,
    started: Instant,
}

/// 在线账号服务：会话读写 + 一次只允许一个进行中的授权。
pub struct AuthService {
    data_dir: PathBuf,
    /// 专用锁：与 `AppMgr::write_lock` 分开，避免登录落盘被设置页的批量保存堵住。
    /// 前提是 `account-auth.yml` 只由本服务写。
    file_lock: Mutex<()>,
    active: Mutex<Option<ActiveLogin>>,
}

impl AuthService {
    pub fn new(data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            data_dir,
            file_lock: Mutex::new(()),
            active: Mutex::new(None),
        })
    }

    fn path(&self) -> AppResult<PathBuf> {
        Ok(crate::datadir::setting_dir(&self.data_dir)?.join(AUTH_FILE))
    }

    /// 当前在线会话；没登录过（或已退出）时为 `None`。
    ///
    /// 只读本地缓存，**不联网校验**：启动路径上一个网络请求换来的是"断网时设置页卡住"。
    /// 令牌被账号中心吊销时，下一次真正使用它的在线功能会拿到 401，届时再清理。
    pub fn session(&self) -> AppResult<Option<AccountSession>> {
        let file: AuthFile = persist::load_yaml(&self.path()?)?.value;
        if file.token.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(AccountSession::from_file(&file)))
    }

    /// 开始一次授权：开好回环监听、生成 `state`、返回授权页地址。
    pub fn begin(&self) -> AppResult<PendingLogin> {
        let mut active = self
            .active
            .lock()
            .map_err(|_| AppError::internal("授权状态锁不可用"))?;

        if let Some(current) = active.as_ref() {
            if current.started.elapsed() < STALE_AFTER {
                return Err(AppError::new(
                    "login-busy",
                    "已有一次登录正在等待浏览器授权，请先完成或取消它",
                ));
            }
            active.take();
        }

        let state = random_state();
        let cancel = Arc::new(AtomicBool::new(false));
        let callback = Callback::bind(state.clone(), cancel.clone())?;
        let redirect_uri = callback.redirect_uri()?;
        let url = oauth::authorize_url(&redirect_uri, &state);

        *active = Some(ActiveLogin {
            cancel,
            started: Instant::now(),
        });
        Ok(PendingLogin { url, callback })
    }

    /// 请求取消进行中的授权；返回是否确实有一次授权在等。
    pub fn cancel(&self) -> bool {
        let Ok(active) = self.active.lock() else {
            return false;
        };
        match active.as_ref() {
            Some(current) => {
                current.cancel.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// 结束一次授权（成功、失败、取消都要调）。
    pub fn finish(&self) {
        if let Ok(mut active) = self.active.lock() {
            *active = None;
        }
    }

    /// 落盘一次成功登录。`user` 来自账号服务，是用户名的唯一权威。
    pub fn store(&self, token: &str, user: &oauth::AccountUser) -> AppResult<AccountSession> {
        let token = token.trim();
        if token.is_empty() {
            return Err(AppError::new("oauth-failed", "账号服务返回了空令牌"));
        }

        let _guard = self
            .file_lock
            .lock()
            .map_err(|_| AppError::internal("账号文件锁不可用"))?;
        let path = self.path()?;

        // 先读再改：把旧版本留下的未知键原样带回去。
        let mut file: AuthFile = persist::load_yaml(&path)?.value;
        file.token = token.to_string();
        file.username = user.username.clone();
        file.email = user.email.clone().unwrap_or_default();
        file.uuid = user.uuid.clone().unwrap_or_default();
        file.logged_in_at = now_ms();
        file.site = oauth::SITE.to_string();

        persist::save_yaml(&path, &file).map_err(AppError::internal)?;
        restrict_permissions(&path);

        Ok(AccountSession::from_file(&file))
    }

    /// 退出登录：删掉会话文件（令牌一并消失，不做"留空壳"）。
    pub fn logout(&self) -> AppResult<()> {
        let _guard = self
            .file_lock
            .lock()
            .map_err(|_| AppError::internal("账号文件锁不可用"))?;
        persist::remove(&self.path()?).map_err(AppError::internal)
    }
}

/// 每次登录一个 128 位随机值，作为 `state`。
///
/// 不复用账号 UUID 之类的既有标识：`state` 的用途是"证明这次回调是本次登录的结果"，
/// 必须是不可预测且一次性的。
fn random_state() -> String {
    let mut buffer = [0u8; 16];
    OsRng.fill_bytes(&mut buffer);
    hex::encode(buffer)
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Unix 上把会话文件收紧成仅本人可读写。
///
/// Windows 的数据目录本身就在用户配置目录下（继承用户 ACL），没有等价的简单做法；
/// 失败只记日志：登录已经成功，不该因为权限位没设上就把它判成失败。
fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            eprintln!(
                "[账号] 无法把 {} 设为仅本人可读（{}），令牌可能被同机其他用户读取",
                path.display(),
                e
            );
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_service() -> (Arc<AuthService>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("mclink-auth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        (AuthService::new(dir.clone()), dir)
    }

    fn user(name: &str) -> oauth::AccountUser {
        oauth::AccountUser {
            username: name.to_string(),
            email: Some("a@b.c".to_string()),
            uuid: Some("u-1".to_string()),
        }
    }

    #[test]
    fn store_then_session_round_trips() {
        let (svc, dir) = temp_service();
        assert!(svc.session().unwrap().is_none());

        let session = svc.store("tok-123", &user("alice")).unwrap();
        assert_eq!(session.username, "alice");
        assert_eq!(session.email.as_deref(), Some("a@b.c"));
        assert_eq!(session.site, oauth::SITE);

        let loaded = svc.session().unwrap().expect("应读回会话");
        assert_eq!(loaded.username, "alice");
        assert!(loaded.logged_in_at > 0, "登录时间应被记录");

        // 令牌在盘上、但不在前端契约里。
        let text = std::fs::read_to_string(dir.join("Setting").join(AUTH_FILE)).unwrap();
        assert!(text.contains("tok-123"));
        let json = serde_json::to_string(&loaded).unwrap();
        assert!(!json.contains("tok-123"), "会话对象不能把令牌带给前端");

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn logout_removes_file() {
        let (svc, dir) = temp_service();
        svc.store("tok", &user("alice")).unwrap();
        svc.logout().unwrap();
        assert!(svc.session().unwrap().is_none());
        assert!(!dir.join("Setting").join(AUTH_FILE).exists());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn store_keeps_unknown_keys() {
        let (svc, dir) = temp_service();
        svc.store("tok", &user("alice")).unwrap();
        let path = dir.join("Setting").join(AUTH_FILE);
        let mut file: AuthFile = crate::persist::load_yaml(&path).unwrap().value;
        file.extra
            .insert("future_field".into(), serde_yaml::Value::from("keep me"));
        crate::persist::save_yaml(&path, &file).unwrap();

        svc.store("tok-2", &user("bob")).unwrap();
        let saved: AuthFile = crate::persist::load_yaml(&path).unwrap().value;
        assert_eq!(saved.username, "bob");
        assert!(saved.extra.contains_key("future_field"), "未知键必须保留");

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn begin_then_finish_allows_retry() {
        let (svc, dir) = temp_service();
        let pending = svc.begin().unwrap();
        assert!(pending.url.contains("client_id=friend-site"));
        assert!(pending.url.contains("state="));
        assert!(
            svc.begin().is_err(),
            "同时只允许一次授权，否则两次登录会抢同一个 state"
        );

        svc.finish();
        let again = svc.begin().expect("结束后应能重新发起");
        assert_ne!(again.url, pending.url, "state 每次都应是新的");

        svc.cancel();
        svc.finish();
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn begin_uses_loopback_callback() {
        let (svc, dir) = temp_service();
        let pending = svc.begin().unwrap();
        assert!(
            pending
                .url
                .contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"),
            "回调必须是本机回环地址且已编码：{}",
            pending.url
        );
        svc.finish();
        std::fs::remove_dir_all(dir).ok();
    }
}
