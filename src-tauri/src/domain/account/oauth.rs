//! 棱镜 Prism 账号中心的 OAuth 客户端（公开客户端 `friend-site`）。
//!
//! # 流程
//!
//! 1. 在本机回环地址上临时监听一个端口，得到一个 `redirect_uri`（见 [`super::callback`]）；
//! 2. 用系统浏览器打开 `…/oauth/authorize?client_id=…&redirect_uri=…&state=…`；
//! 3. 用户在账号中心同意后，浏览器被跳回
//!    `http://127.0.0.1:<port>/callback?token=…&username=…&state=…`；
//! 4. 拿到 `token` 后向 `…/api/oauth/userinfo` 查一次用户信息，**以服务端的用户名为准**。
//!
//! # 为什么是回环 HTTP，而不是 `mclink://` 深链
//!
//! 账号中心的授权端点只接受 `http(s)://` 开头的回调地址，其它协议直接被拒
//! （400「回调地址必须以 http:// 或 https:// 开头」）。因此桌面端只能按
//! RFC 8252 的做法走回环监听，深链在这里用不上。
//!
//! # 令牌
//!
//! 回调里的 `token` 就是该账号的访问令牌（有了它等于拿到账号的完整控制权）。
//! 本模块只负责"取回来"，落盘与生命周期由 [`super::auth`] 负责，**不打印、不回传前端**。

use std::time::Duration;

use serde::Serialize;

use crate::core::error::{AppError, AppResult};

/// 账号中心站点（授权页与用户信息接口都在这里）。
pub const SITE: &str = "https://account-mclink.cc.cd";
/// 账号中心给本客户端分配的公开客户端标识。
pub const CLIENT_ID: &str = "friend-site";
/// 回调路径。`redirect_uri` 必须与监听地址逐字符一致，这里只在一处定义。
pub const CALLBACK_PATH: &str = "/callback";
/// 等用户完成授权的上限：超时后释放端口，让用户可以重试。
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(180);

/// 账号服务返回的登录者信息。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountUser {
    pub username: String,
    pub email: Option<String>,
    pub uuid: Option<String>,
}

/// 授权页地址。查询参数逐个编码：`redirect_uri` 里的 `:`、`/` 都必须转义。
pub fn authorize_url(redirect_uri: &str, state: &str) -> String {
    format!(
        "{}/oauth/authorize?client_id={}&redirect_uri={}&state={}",
        SITE,
        percent_encode(CLIENT_ID),
        percent_encode(redirect_uri),
        percent_encode(state)
    )
}

/// 查询用户信息。`token` 就是授权回调带回来的访问令牌。
pub async fn fetch_user(client: &reqwest::Client, token: &str) -> AppResult<AccountUser> {
    let response = client
        .get(format!("{}/api/oauth/userinfo", SITE))
        .query(&[("access_token", token)])
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| AppError::new("auth-network", format!("无法连接账号服务：{}", e)))?;

    let status = response.status();
    let body = response.text().await.unwrap_or_default();

    // 账号中心用 401 + `{"status":"fail","error":"invalid_token"}` 表示令牌无效；
    // 403 也按同一种情况处理（被拒的是"这次授权"，不是网络）。
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(AppError::new(
            "token-rejected",
            "账号服务拒绝了这次授权（令牌无效或已过期）",
        ));
    }
    if !status.is_success() {
        return Err(AppError::new(
            "auth-network",
            format!("账号服务返回 {}", status.as_u16()),
        ));
    }

    let value: serde_json::Value = serde_json::from_str(&body)
        .map_err(|_| AppError::new("oauth-failed", "账号服务返回了无法解析的响应"))?;
    parse_user(&value)
}

/// 解析用户信息响应。
///
/// 约定是 `{"user": {"username": …}}`；顶层直接给 `username` 的写法也认，
/// 因为这是"多认一种、少炸一次"的地方——字段缺失时宁可报错，也不要编一个空名字。
fn parse_user(value: &serde_json::Value) -> AppResult<AccountUser> {
    // 有的接口用 200 + 失败信封表示拒绝，这里也认，免得把它当成"缺字段"。
    if value.get("status").and_then(|v| v.as_str()) == Some("fail") {
        let reason = value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        return Err(AppError::new(
            "token-rejected",
            format!("账号服务拒绝了这次授权（{}）", reason),
        ));
    }

    let user = value.get("user").unwrap_or(value);
    let username = user
        .get("username")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if username.is_empty() {
        return Err(AppError::new("oauth-failed", "账号服务没有返回用户名"));
    }

    Ok(AccountUser {
        username,
        email: text_field(user, "email"),
        uuid: text_field(user, "uuid").or_else(|| text_field(user, "id")),
    })
}

fn text_field(value: &serde_json::Value, key: &str) -> Option<String> {
    let text = value.get(key)?.as_str()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// RFC 3986 的百分号编码（非保留字符原样保留，其余按 UTF-8 字节转义）。
///
/// 不引 `url` 之类的依赖：协议里只有三个参数要编码，规则也就这么几行，
/// 多一个依赖换不来什么。
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
    out
}

/// 百分号解码（`+` 按表单惯例解成空格）。
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => match (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                (Some(high), Some(low)) => {
                    out.push((high << 4) | low);
                    i += 3;
                }
                // 非法的转义序列按原样保留：伪造的回调不该因为解码失败就"看起来成功"。
                _ => {
                    out.push(bytes[i]);
                    i += 1;
                }
            },
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 取查询参数（同名参数取第一个）。值一律先解码。
pub fn query_value(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| pair.split_once('=').or(Some((pair, ""))))
        .find(|(name, _)| percent_decode(name) == key)
        .map(|(_, value)| percent_decode(value))
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_redirect_uri_and_state() {
        let redirect = "http://127.0.0.1:51234/callback";
        assert_eq!(
            percent_encode(redirect),
            "http%3A%2F%2F127.0.0.1%3A51234%2Fcallback"
        );

        let url = authorize_url(redirect, "abc123");
        assert!(url.starts_with("https://account-mclink.cc.cd/oauth/authorize?"));
        assert!(url.contains("client_id=friend-site"));
        assert!(url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A51234%2Fcallback"));
        assert!(url.ends_with("&state=abc123"));
    }

    #[test]
    fn percent_encoding_round_trips_non_ascii() {
        let raw = "昵称 a+b&x=y";
        let encoded = percent_encode(raw);
        assert!(!encoded.contains(' '));
        assert!(!encoded.contains('&'));
        assert_eq!(percent_decode(&encoded), raw);
        assert_eq!(percent_decode("a+b"), "a b");
    }

    #[test]
    fn reads_query_values() {
        let query = "token=t%2B1&username=alice&state=s1";
        assert_eq!(query_value(query, "token").as_deref(), Some("t+1"));
        assert_eq!(query_value(query, "username").as_deref(), Some("alice"));
        assert_eq!(query_value(query, "missing"), None);
        assert_eq!(query_value("flag", "flag").as_deref(), Some(""));
    }

    #[test]
    fn parses_user_payload() {
        let user = parse_user(&serde_json::json!({
            "user": { "username": "alice", "email": "a@b.c", "uuid": "u-1" }
        }))
        .expect("应解析成功");
        assert_eq!(user.username, "alice");
        assert_eq!(user.email.as_deref(), Some("a@b.c"));
        assert_eq!(user.uuid.as_deref(), Some("u-1"));

        assert!(parse_user(&serde_json::json!({ "user": { "email": "a@b.c" } })).is_err());
        assert!(parse_user(&serde_json::json!({ "user": { "username": "  " } })).is_err());
    }

    #[test]
    fn failure_envelope_is_token_rejected() {
        let error = parse_user(&serde_json::json!({
            "status": "fail",
            "error": "invalid_token"
        }))
        .expect_err("失败信封应报错");
        assert_eq!(error.code, "token-rejected");
    }
}
