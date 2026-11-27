//! Node Host 事件泵：把 Host 上报的事件/日志/状态与跨轨道请求转成核心动作。
//!
//! 与 `inbound.rs`（WebSocket 会话泵）并列：两条轨道的"插件可用/事件"最终都
//! 汇入同一套 `providers` 与 `plugin-event`，前端无需知道插件走哪条轨道。

use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::node_host::HostEvent;
use crate::plugin::capability::Provider;
use crate::plugin::peer::CallRequest;
use crate::plugin::permission::Permission;
use crate::plugin::protocol::{error_code, ErrorInfo};

use super::inbound::emit;
use super::Inner;

pub(super) async fn consume_host_events(
    inner: Arc<Inner>,
    mut rx: mpsc::UnboundedReceiver<HostEvent>,
) {
    while let Some(event) = rx.recv().await {
        match event {
            HostEvent::Event {
                plugin_id,
                topic,
                data,
            } => emit(
                &inner,
                json!({ "type": "event", "pluginId": plugin_id, "topic": topic, "data": data }),
            ),
            HostEvent::Log {
                plugin_id,
                level,
                message,
                data,
            } => emit(
                &inner,
                json!({
                    "type": "event",
                    "pluginId": plugin_id,
                    "topic": "plugin.log",
                    "data": { "level": level, "message": message, "data": data },
                }),
            ),
            HostEvent::State {
                plugin_id,
                state,
                error,
            } => emit(
                &inner,
                json!({ "type": "host-plugin", "pluginId": plugin_id, "state": state, "error": error }),
            ),
            HostEvent::Fault { reason } => {
                emit(&inner, json!({ "type": "host", "state": "fault", "reason": reason }));
            }
            HostEvent::Exited { code } => {
                // Host 退出后所有 Host 提供者都已失效；移除后下一次调用会重建。
                if let Ok(mut providers) = inner.providers.write() {
                    providers.retain(|_, provider| !matches!(provider, Provider::Host(_)));
                }
                emit(&inner, json!({ "type": "host", "state": "exited", "code": code }));
            }
            HostEvent::Request {
                method,
                params,
                reply,
                ..
            } => {
                // 顺序处理：Host → Rust 的请求很少（peer 调用 / native），
                // 串行处理换来的是整个消费 future 可以安全放进 `spawn`。
                let result = handle_request(&inner, &method, params).await;
                let _ = reply.send(result);
            }
        }
    }
}

async fn handle_request(
    inner: &Arc<Inner>,
    method: &str,
    params: Value,
) -> Result<Value, ErrorInfo> {
    match method {
        "peer.call" => {
            let from = params.get("from").and_then(Value::as_str).unwrap_or_default();
            let to = params.get("to").and_then(Value::as_str).unwrap_or_default();
            let target_method = params
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let request = CallRequest {
                to: to.to_string(),
                method: target_method.to_string(),
                params: params.get("params").cloned().unwrap_or(Value::Null),
                depth: params.get("depth").and_then(Value::as_u64).unwrap_or(0) as u32,
                launch: params
                    .get("launch")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                timeout_ms: params
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(10_000),
            };
            // Host 只会在目标不是本 Host 的插件时来这里；peer 中枢会把它转到
            // 原生 process 插件，或在目标未连接时返回 unavailable。
            super::peer_hub::relay_call(inner, from, &request).await
        }
        "peer.list" => {
            let from = params.get("from").and_then(Value::as_str).unwrap_or_default();
            let manager = super::PluginManager { inner: inner.clone() };
            Ok(serde_json::to_value(manager.peer_list(from)).unwrap_or(Value::Array(vec![])))
        }
        "peer.publish" => {
            let from = params.get("from").and_then(Value::as_str).unwrap_or_default();
            let to = params.get("to").and_then(Value::as_str);
            let topic = params
                .get("topic")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let data = params.get("data").cloned().unwrap_or(Value::Null);
            publish_cross_track(inner, from, to, topic, data)
        }
        "native.game.launch" => Err(ErrorInfo::new(
            error_code::NOT_SUPPORTED,
            "engine=host v1 未开放 native.game.launch；耦合类插件请继续使用 process/Bun 轨道",
        )),
        other => Err(ErrorInfo::new(
            error_code::NOT_SUPPORTED,
            format!("Host 请求了核心未实现的方法: {other}"),
        )),
    }
}

/// Host 发起的广播/定向发布：只投给**原生 process** 插件，避免 Host 侧的本地
/// Node↔Node 投递被重复执行。
fn publish_cross_track(
    inner: &Arc<Inner>,
    from: &str,
    to: Option<&str>,
    topic: &str,
    data: Value,
) -> Result<Value, ErrorInfo> {
    let records = inner
        .registry
        .read()
        .map(|r| r.list().into_iter().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let payload = json!({ "from": from, "topic": topic, "data": data });
    let mut delivered = 0;
    if let Ok(providers) = inner.providers.read() {
        for (id, provider) in providers.iter() {
            if id == from {
                continue;
            }
            if let Some(target) = to {
                if id != target {
                    continue;
                }
            }
            let Some(record) = records.iter().find(|r| &r.manifest.id == id) else {
                continue;
            };
            if !record.enabled
                || !record.trust.is_runnable()
                || !record.permissions.contains(Permission::PeerMessage)
            {
                continue;
            }
            if let Provider::Remote(session) = provider {
                if session.notify(crate::plugin::peer::PEER_EVENT, payload.clone()).is_ok() {
                    delivered += 1;
                }
            }
        }
    }
    Ok(json!({ "delivered": delivered }))
}