//! Rust ↔ Node Host 的 stdio JSON-RPC 客户端。
//!
//! 协议：换行分隔 JSON（NDJSON）、UTF-8 无 BOM、**单帧上限 4 MiB**、请求按 `id`
//! 关联、默认超时由配置决定。`stdout` 只允许协议帧；Host 的日志走 `stderr`
//! （`node-host/host.cjs` 用 pino JSON 行格式），因此这里的读循环遇到非 JSON
//! 行会立刻判定协议损坏，而不是"跳过继续等"。
//!
//! # 为什么读循环独立成任务
//!
//! Host 会主动发通知（事件/日志）与请求（peer/native）。如果读循环绑在某次
//! `call()` 的 future 上，这些消息就会被"当前的调用"吞掉。独立任务 + 按 `id`
//! 投递是唯一不会丢消息的形状。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, Mutex};

use crate::node_host::model::{classify_frame, FrameKind, HostEvent};
use crate::plugin::protocol::{error_code, ErrorInfo};

/// 单帧硬上限（与协议文档一致）。
pub const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

type Pending = Mutex<HashMap<String, oneshot::Sender<Result<Value, ErrorInfo>>>>;

/// 一条到 Host 的连接。
pub struct HostConn {
    write_tx: mpsc::UnboundedSender<Value>,
    pending: Arc<Pending>,
    alive: Arc<AtomicBool>,
    next_id: AtomicU64,
}

impl HostConn {
    /// 接管子进程的 stdin/stdout，启动读、写两个任务。
    pub fn spawn(
        stdout: ChildStdout,
        stdin: ChildStdin,
        events: mpsc::UnboundedSender<HostEvent>,
    ) -> Arc<Self> {
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<Value>();
        let pending: Arc<Pending> = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));

        // 写任务：串行化，保证一帧一行、不交错。
        let write_alive = alive.clone();
        tokio::spawn(async move {
            let mut stdin = stdin;
            while let Some(frame) = write_rx.recv().await {
                let mut line = match serde_json::to_vec(&frame) {
                    Ok(line) => line,
                    Err(e) => {
                        tracing::warn!(target: "node_host", "序列化协议帧失败: {e}");
                        continue;
                    }
                };
                if line.len() > MAX_FRAME_BYTES {
                    tracing::warn!(
                        target: "node_host",
                        "拒绝写出超限帧（{} 字节，上限 {}）",
                        line.len(),
                        MAX_FRAME_BYTES
                    );
                    continue;
                }
                line.push(b'\n');
                if let Err(e) = stdin.write_all(&line).await {
                    tracing::warn!(target: "node_host", "写入 Host stdin 失败: {e}");
                    break;
                }
                if let Err(e) = stdin.flush().await {
                    tracing::warn!(target: "node_host", "刷新 Host stdin 失败: {e}");
                    break;
                }
            }
            write_alive.store(false, Ordering::SeqCst);
        });

        // 读任务：逐行解析；响应按 id 投递，通知/请求转成 HostEvent。
        let read_pending = pending.clone();
        let read_alive = alive.clone();
        let conn_events = events.clone();
        let read_write_tx = write_tx.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            loop {
                line.clear();
                match reader.read_until(b'\n', &mut line).await {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) => {
                        let _ = conn_events.send(HostEvent::Fault {
                            reason: format!("读取 Host stdout 失败: {e}"),
                        });
                        break;
                    }
                }
                if line.len() > MAX_FRAME_BYTES {
                    let _ = conn_events.send(HostEvent::Fault {
                        reason: format!(
                            "Host 协议帧超限（{} 字节，上限 {}）",
                            line.len(),
                            MAX_FRAME_BYTES
                        ),
                    });
                    break;
                }
                let text = String::from_utf8_lossy(&line);
                let text = text.trim();
                if text.is_empty() {
                    continue;
                }
                let value: Value = match serde_json::from_str(text) {
                    Ok(value) => value,
                    Err(e) => {
                        let _ = conn_events.send(HostEvent::Fault {
                            reason: format!("Host stdout 出现非协议内容: {e}"),
                        });
                        break;
                    }
                };

                match classify_frame(&value) {
                    Some(FrameKind::Response) => {
                        let id = value["id"].as_str().unwrap_or_default().to_string();
                        let sender = read_pending.lock().await.remove(&id);
                        let Some(sender) = sender else {
                            tracing::warn!(target: "node_host", "收到未知 id 的响应: {id}");
                            continue;
                        };
                        let result = if let Some(error) = value.get("error") {
                            Err(parse_error(error))
                        } else {
                            Ok(value.get("result").cloned().unwrap_or(Value::Null))
                        };
                        let _ = sender.send(result);
                    }
                    Some(FrameKind::Notification) => {
                        forward_notification(&conn_events, &value);
                    }
                    Some(FrameKind::Request) => {
                        let id = value["id"].as_str().unwrap_or_default().to_string();
                        let method = value["method"].as_str().unwrap_or_default().to_string();
                        let params = value.get("params").cloned().unwrap_or(Value::Null);
                        let (reply_tx, reply_rx) = oneshot::channel();
                        if conn_events
                            .send(HostEvent::Request {
                                method,
                                params,
                                reply: reply_tx,
                            })
                            .is_err()
                        {
                            break;
                        }
                        // 回复写回 stdin；不在这里 await，避免一个慢请求堵住读循环。
                        let write_tx = read_write_tx.clone();
                        tokio::spawn(async move {
                            let frame = match reply_rx.await {
                                Ok(Ok(result)) => json!({ "id": id, "result": result }),
                                Ok(Err(error)) => json!({ "id": id, "error": error_json(&error) }),
                                Err(_) => json!({
                                    "id": id,
                                    "error": error_json(&ErrorInfo::new(
                                        error_code::UNAVAILABLE,
                                        "Host 请求的接收方已关闭",
                                    )),
                                }),
                            };
                            let _ = write_tx.send(frame);
                        });
                    }
                    None => {
                        let _ = conn_events.send(HostEvent::Fault {
                            reason: "Host 发来既无 id 也无 method 的帧".to_string(),
                        });
                        break;
                    }
                }
            }

            read_alive.store(false, Ordering::SeqCst);
            let mut map = read_pending.lock().await;
            for (_, sender) in map.drain() {
                let _ = sender.send(Err(ErrorInfo::new(
                    error_code::UNAVAILABLE,
                    "Node Host 已断开",
                )));
            }
        });

        Arc::new(Self {
            write_tx,
            pending,
            alive,
            next_id: AtomicU64::new(1),
        })
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// 发一次请求并等待响应。
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ErrorInfo> {
        if !self.is_alive() {
            return Err(ErrorInfo::new(error_code::UNAVAILABLE, "Node Host 已断开"));
        }
        let id = format!("r{}", self.next_id.fetch_add(1, Ordering::SeqCst));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.clone(), tx);
        let frame = json!({ "id": id, "method": method, "params": params });
        if self.write_tx.send(frame).is_err() {
            self.pending.lock().await.remove(&id);
            return Err(ErrorInfo::new(error_code::UNAVAILABLE, "Node Host stdin 已关闭"));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(ErrorInfo::new(
                error_code::INTERNAL,
                "Node Host 响应通道异常",
            )),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(ErrorInfo::new(
                    error_code::TIMEOUT,
                    format!("Node Host 调用超时（{} ms）: {method}", timeout.as_millis()),
                ))
            }
        }
    }

    /// 单向通知（不等待响应）。
    pub fn notify(&self, method: &str, params: Value) -> Result<(), ErrorInfo> {
        if !self.is_alive() {
            return Err(ErrorInfo::new(error_code::UNAVAILABLE, "Node Host 已断开"));
        }
        self.write_tx
            .send(json!({ "method": method, "params": params }))
            .map_err(|_| ErrorInfo::new(error_code::UNAVAILABLE, "Node Host stdin 已关闭"))
    }
}

/// 把 Host 的错误对象转成核心的 [`ErrorInfo`]。
fn parse_error(value: &Value) -> ErrorInfo {
    let code = value
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or(error_code::INTERNAL);
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Node Host 返回未知错误");
    let data = value.get("data").cloned().filter(|v| !v.is_null());
    ErrorInfo {
        code: code.to_string(),
        message: message.to_string(),
        data,
    }
}

fn error_json(error: &ErrorInfo) -> Value {
    json!({ "code": error.code, "message": error.message, "data": error.data })
}

fn forward_notification(events: &mpsc::UnboundedSender<HostEvent>, value: &Value) {
    let method = value["method"].as_str().unwrap_or_default();
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let event = match method {
        "plugin.event" => HostEvent::Event {
            plugin_id: string_field(&params, "pluginId"),
            topic: string_field(&params, "topic"),
            data: params.get("data").cloned().unwrap_or(Value::Null),
        },
        "plugin.log" => HostEvent::Log {
            plugin_id: string_field(&params, "pluginId"),
            level: string_field(&params, "level"),
            message: string_field(&params, "message"),
            data: params.get("data").cloned().unwrap_or(Value::Null),
        },
        "plugin.state" => HostEvent::State {
            plugin_id: string_field(&params, "pluginId"),
            state: string_field(&params, "state"),
            error: params
                .get("error")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        other => {
            tracing::debug!(target: "node_host", "忽略未知 Host 通知: {other}");
            return;
        }
    };
    let _ = events.send(event);
}

fn string_field(params: &Value, key: &str) -> String {
    params
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_objects_roundtrip() {
        let error = parse_error(&json!({
            "code": "forbidden",
            "message": "缺少权限",
            "data": { "permission": "net_udp" }
        }));
        assert_eq!(error.code, "forbidden");
        assert_eq!(error.message, "缺少权限");
        assert_eq!(error.data.unwrap()["permission"], "net_udp");
    }

    #[test]
    fn error_without_code_falls_back_to_internal() {
        let error = parse_error(&json!({ "message": "boom" }));
        assert_eq!(error.code, error_code::INTERNAL);
    }
}