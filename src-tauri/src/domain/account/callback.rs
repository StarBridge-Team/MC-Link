//! 回环回调监听：接收账号中心跳回来的 `token`。
//!
//! 账号中心只接受 `http(s)://` 开头的回调地址（其它协议直接被 400 拒掉），
//! 所以桌面端要按 RFC 8252 在本机开一个临时端口等浏览器跳回来。
//!
//! # 安全约束（改动前先读）
//!
//! - 只绑定 `127.0.0.1`，不是 `0.0.0.0`：局域网里的其它机器碰不到这个端口。
//! - `state` 每次登录随机生成，**回调里的 state 不匹配就丢弃**。否则本机任意进程
//!   只要往这个端口发一个带 token 的请求，就能让客户端"登录成功"成别人的账号
//!   （`state` 先比、token 后读，伪造的回调连 token 都不会被解析）。
//! - 有了 token 就等于拿到该账号的完整控制权（账号中心的授权页是这么写的），
//!   所以这里只把 token 交给调用方：**不打印、不回传前端、不拼进任何页面**。
//! - 回调页面都是静态文案：不回显用户名/邮箱，省掉一次 HTML 转义的机会。

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::core::error::{AppError, AppResult};

use super::oauth::{query_value, CALLBACK_PATH, LOGIN_TIMEOUT};

/// 轮询 accept 的间隔（监听器是非阻塞的）。
const POLL_INTERVAL: Duration = Duration::from_millis(120);
/// 单个回调请求的读取上限，挡住"一直发数据不结束"的连接。
const MAX_REQUEST_BYTES: usize = 8 * 1024;
/// 单个连接的读超时：浏览器早把请求发完了，读不到就是异常连接。
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

/// 一次授权的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallbackOutcome {
    /// 用户同意授权，带回访问令牌。
    Token { token: String },
    /// 用户点了「取消」（回调里是 `error=access_denied`）。
    Denied,
}

/// 回环回调监听器。
pub struct Callback {
    listener: TcpListener,
    state: String,
    cancel: Arc<AtomicBool>,
}

impl Callback {
    /// 在 `127.0.0.1` 的随机空闲端口上开始监听。
    pub fn bind(state: String, cancel: Arc<AtomicBool>) -> AppResult<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| {
            AppError::new(
                "login-unavailable",
                format!("无法在本机回环地址上监听回调端口：{}", e),
            )
        })?;
        // 非阻塞是为了"边等边看取消标志与超时"，而不是卡死在 accept 上。
        listener.set_nonblocking(true).map_err(|e| {
            AppError::new(
                "login-unavailable",
                format!("无法把回调监听设为非阻塞：{}", e),
            )
        })?;
        Ok(Self {
            listener,
            state,
            cancel,
        })
    }

    /// 实际监听地址（端口由系统分配）。
    pub fn local_addr(&self) -> AppResult<SocketAddr> {
        self.listener.local_addr().map_err(|e| {
            AppError::new("login-unavailable", format!("读取回环监听地址失败：{}", e))
        })
    }

    /// 传给账号中心的回调地址。必须与监听地址完全一致（协议、主机、端口、路径）。
    pub fn redirect_uri(&self) -> AppResult<String> {
        Ok(format!(
            "http://127.0.0.1:{}{}",
            self.local_addr()?.port(),
            CALLBACK_PATH
        ))
    }

    /// 等待回调，直到成功、用户取消、超时或本端取消。
    pub fn wait(self) -> AppResult<CallbackOutcome> {
        self.wait_for(LOGIN_TIMEOUT)
    }

    /// 同 [`Self::wait`]，但可指定超时（测试用，避免真的等三分钟）。
    pub fn wait_for(self, timeout: Duration) -> AppResult<CallbackOutcome> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(AppError::new("login-cancelled", "登录已取消"));
            }
            if Instant::now() >= deadline {
                return Err(AppError::new("login-timeout", "等待浏览器授权超时"));
            }

            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(outcome) = serve(stream, &self.state) {
                        return Ok(outcome);
                    }
                    // 无关请求（favicon、state 不对）：已经回过状态码，继续等真正的回调。
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(e) => {
                    return Err(AppError::new(
                        "login-unavailable",
                        format!("回调监听失败：{}", e),
                    ))
                }
            }
        }
    }
}

/// 处理一个回调连接；返回 `Some` 表示这次授权有结论了。
fn serve(mut stream: TcpStream, expected_state: &str) -> Option<CallbackOutcome> {
    let _ = stream.set_read_timeout(Some(CONNECTION_TIMEOUT));
    let request = read_request(&mut stream)?;

    let target = match request_target(&request) {
        Some(target) => target,
        None => {
            respond(&mut stream, 400, "Bad Request", PAGE_INVALID);
            return None;
        }
    };

    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    if path != CALLBACK_PATH {
        respond(&mut stream, 404, "Not Found", PAGE_INVALID);
        return None;
    }

    let state = query_value(query, "state").unwrap_or_default();
    if state != expected_state {
        respond(&mut stream, 400, "Bad Request", PAGE_STATE_MISMATCH);
        return None;
    }

    if let Some(token) = query_value(query, "token") {
        if !token.is_empty() {
            respond(&mut stream, 200, "OK", PAGE_OK);
            return Some(CallbackOutcome::Token { token });
        }
    }
    if query_value(query, "error").is_some() {
        respond(&mut stream, 200, "OK", PAGE_DENIED);
        return Some(CallbackOutcome::Denied);
    }

    respond(&mut stream, 400, "Bad Request", PAGE_INVALID);
    None
}

/// 只读到请求头结束（`\r\n\r\n`）为止：回调参数都在请求行里。
fn read_request(stream: &mut TcpStream) -> Option<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n")
                    || buffer.len() > MAX_REQUEST_BYTES
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if buffer.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

fn request_target(request: &str) -> Option<&str> {
    let line = request.lines().next()?;
    let mut parts = line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    parts.next()
}

fn respond(stream: &mut TcpStream, status: u16, reason: &str, page: &str) {
    let response = format!(
        "HTTP/1.1 {} {}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\n\
         Connection: close\r\n\
         \r\n{}",
        status,
        reason,
        page.as_bytes().len(),
        page
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

// 回调页面都是**静态**文案：不插值任何用户数据，也就不需要在这里考虑 HTML 转义。
const PAGE_OK: &str = "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>登录成功</title><body style=\"font-family:system-ui,sans-serif;padding:40px;text-align:center\"><h1>登录成功</h1><p>可以关闭这个页面，回到 MC Link 继续。</p></body></html>";
const PAGE_DENIED: &str = "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>已取消</title><body style=\"font-family:system-ui,sans-serif;padding:40px;text-align:center\"><h1>已取消授权</h1><p>可以关闭这个页面，回到 MC Link 继续。</p></body></html>";
const PAGE_INVALID: &str = "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>请求无效</title><body style=\"font-family:system-ui,sans-serif;padding:40px;text-align:center\"><h1>请求无效</h1><p>这个地址不是登录回调，或者参数不完整。</p></body></html>";
const PAGE_STATE_MISMATCH: &str = "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\"><title>请求无效</title><body style=\"font-family:system-ui,sans-serif;padding:40px;text-align:center\"><h1>请求无效</h1><p>这次回调与当前登录不匹配，已忽略。请回到 MC Link 重新发起登录。</p></body></html>";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_returns_token_for_matching_state() {
        let callback = Callback::bind("good-state".into(), Arc::new(AtomicBool::new(false)))
            .expect("应能监听回环端口");
        let addr = callback.local_addr().expect("应有本地地址");
        assert_eq!(addr.ip().to_string(), "127.0.0.1");
        assert!(callback.redirect_uri().unwrap().ends_with("/callback"));

        let handle = std::thread::spawn(move || callback.wait_for(Duration::from_secs(10)));
        send(addr, "GET /callback?token=tok-1&username=alice&state=good-state HTTP/1.1");

        match handle.join().expect("线程不应恐慌").expect("应收到结论") {
            CallbackOutcome::Token { token } => assert_eq!(token, "tok-1"),
            other => panic!("期望 Token，实际 {:?}", other),
        }
    }

    #[test]
    fn loopback_ignores_mismatched_state() {
        let callback = Callback::bind("right".into(), Arc::new(AtomicBool::new(false)))
            .expect("应能监听回环端口");
        let addr = callback.local_addr().expect("应有本地地址");
        let handle = std::thread::spawn(move || callback.wait_for(Duration::from_millis(800)));

        send(addr, "GET /callback?token=evil&state=wrong HTTP/1.1");

        // 伪造的回调不能给出 Token：只允许"超时"或"主动取消"两种结局。
        let error = handle
            .join()
            .expect("线程不应恐慌")
            .expect_err("state 不匹配时不应登录成功");
        assert!(
            error.code == "login-timeout" || error.code == "login-cancelled",
            "错误码应为超时/取消，实际 {}",
            error.code
        );
    }

    #[test]
    fn loopback_reports_denied() {
        let callback = Callback::bind("s".into(), Arc::new(AtomicBool::new(false)))
            .expect("应能监听回环端口");
        let addr = callback.local_addr().expect("应有本地地址");
        let handle = std::thread::spawn(move || callback.wait_for(Duration::from_secs(10)));

        send(addr, "GET /callback?error=access_denied&state=s HTTP/1.1");

        assert_eq!(
            handle.join().expect("线程不应恐慌").expect("应收到结论"),
            CallbackOutcome::Denied
        );
    }

    #[test]
    fn cancel_flag_stops_waiting() {
        let cancel = Arc::new(AtomicBool::new(false));
        let callback = Callback::bind("s".into(), cancel.clone()).expect("应能监听回环端口");
        cancel.store(true, Ordering::SeqCst);
        let error = callback
            .wait_for(Duration::from_secs(5))
            .expect_err("取消后应立即返回");
        assert_eq!(error.code, "login-cancelled");
    }

    #[test]
    fn rejects_other_paths_without_login() {
        let callback = Callback::bind("s".into(), Arc::new(AtomicBool::new(false)))
            .expect("应能监听回环端口");
        let addr = callback.local_addr().expect("应有本地地址");
        let handle = std::thread::spawn(move || callback.wait_for(Duration::from_millis(600)));

        send(addr, "GET /favicon.ico HTTP/1.1");
        send(addr, "POST /callback?token=t&state=s HTTP/1.1");

        assert!(handle.join().expect("线程不应恐慌").is_err());
    }

    fn send(addr: SocketAddr, request_line: &str) {
        let mut stream = TcpStream::connect(addr).expect("应能连上回环端口");
        let request = format!(
            "{}\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            request_line
        );
        stream.write_all(request.as_bytes()).expect("应能写入请求");
        stream.flush().ok();
        // 读走响应，避免服务端写入时撞上 RST。
        let mut sink = [0u8; 256];
        let _ = stream.read(&mut sink);
    }
}
