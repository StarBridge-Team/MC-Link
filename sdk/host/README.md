# MC Link Node Host 插件 SDK（engine=host）

这是 `engine=host` 轨道的**类型与契约**说明。它没有运行期库：插件由 Node Host
的 worker 加载，`ctx` 由 Host 注入。插件只需要一个 CJS 入口，导出 `apply(ctx, config)`。

> 旧轨道（`runtime.engine = "bun"`）继续使用[Node SDK](../node/README.md)，走回环
> WebSocket + PSK。两条轨道可以在同一台机器、同一份插件目录里并存（B11 双轨兼容）。

## 最小清单

```json
{
  "manifestVersion": 2,
  "id": "dev.example.foo",
  "name": "Foo",
  "version": "1.0.0",
  "kind": "adapter",
  "games": ["*"],
  "hostRange": ">=0.6.0 <0.7.0",
  "permissions": ["net_listen_local", "net_connect_any", "peer_message"],
  "runtime": { "kind": "node", "engine": "host", "entry": "dist/main.cjs" },
  "sandbox": {
    "fsRoots": ["pluginData", "pluginDir"],
    "network": "declared",
    "allowChildProcess": false
  },
  "limits": { "max_rpc_per_sec": 32, "rpc_timeout_ms": 30000 }
}
```

`engine=host` 的硬性约束（清单校验会拒绝）：

- `manifestVersion` 必须为 `2`；
- `runtime.kind` 必须是 `node`，入口必须是 **CJS**（`.cjs` 或 `.js`，不支持 `.mjs`）；
- 必须声明 `hostRange`，核心按应用版本匹配；不兼容时禁用并提示；
- `sandbox.fsRoots` 必须包含 `pluginData`，只能是 `pluginData` / `pluginDir` / `gameDirs`；
- `sandbox.network` 只支持 `declared`；
- `sandbox.allowChildProcess` 必须为 `false`（v1 不开放子进程）。

## 入口

```js
// main.cjs
"use strict";

module.exports = {
  async apply(ctx, config) {
    ctx.log("info", "已加载", { limits: config.limits });

    ctx.handle("adapter.init", async (params, call) => {
      return { ready: true };
    });

    ctx.handle("adapter.status", () => ({ phase: "idle" }));

    ctx.onPeer("room.directory", async (params, call) => {
      return { rooms: [] };
    });

    return () => {
      // 停止 worker / Host 退出时调用；所有注册都应当能在这里撤销。
    };
  },
};
```

`apply` 返回的清理函数会在 `plugins.stop`、worker 崩溃、Host 退出时被调用。
生命周期为 `PENDING → ACTIVE → DISPOSED`。

## `ctx`

| 成员 | 说明 |
|---|---|
| `ctx.pluginId` / `ctx.dataDir` / `ctx.permissions` | 本次运行的静态信息 |
| `ctx.context` | 最近一次核心下发的房间/游戏/peers 快照 |
| `ctx.handle(method, fn)` | 注册能力方法，被 `plugin.invoke` 命中 |
| `ctx.onPeer(method, fn)` | 注册 peer 方法，被 `core.peer.call` 命中 |
| `ctx.emit(topic, data)` | 向前端推事件（`plugin-event`） |
| `ctx.log(level, message, extra)` | 结构化日志（写进核心日志，不占 stdout） |
| `ctx.peerList()` / `ctx.peerCall()` / `ctx.peerPublish()` | 插件间通信，由 Rust 判定权限 |
| `ctx.game.launch()` | 经 Rust 校验后拉起游戏（v1 返回 `not_supported`） |
| `ctx.onContext` / `onEvent` / `onPeerEvent` / `onShutdown` | 订阅 |
| `ctx.PluginError` | `throw new ctx.PluginError("forbidden", "…")` |

处理器收到的第二个参数 `call` 额外带 `from` / `depth`（peer 来源与嵌套深度）。

## 沙箱与权限

权限仍由 Rust 决定（清单声明 ∩ 信任度上限 ∩ 用户授权）。Host 与 worker 只做
**第二次检查**与代理：

- `fs`：读只允许 `fsRoots` 声明的根 + `PluginData`；写只允许 `PluginData`。
  符号链接会先 `realpath`，指向根外一律拒绝。
- `net`：`net_connect_local` 允许回环/私有地址，`net_connect_any` 允许公网；
  任何情况都拒绝链路本地（`169.254.0.0/16`、`fe80::/10`）与云元数据地址。
- `net_listen_local` 只允许回环监听；监听 `0.0.0.0` 等需要 `net_listen_public`。
- `net_udp` 是 dgram 的开关。
- `child_process`、`http(s)`、`tls`、`worker_threads` 在 v1 **直接拒绝**。
- Node Permission Model（`--permission` + `--allow-fs-read/write`）是外层硬约束。

这不是绝对沙箱：Node 的网络没有内核级约束，`process.binding` 等仍可能绕过代理。
协议文档把它定义为"能力代理"，与 AppContainer 方案区分。

## 限制与错误

`limits.max_rpc_per_sec` / `rpc_timeout_ms` 由 Host 与 Rust 双侧夹取；超限分别返回
`rate_limited` / `timeout`。错误跨进程只传 `{code, message, data}`，不会抛原始
异常对象。错误码与旧轨道一致（`bad_request` / `forbidden` / `not_supported` /
`timeout` / `rate_limited` / `internal` / `unavailable`）。

## 示例

[`examples/echo-adapter`](examples/echo-adapter/) 覆盖方法分发、沙箱拒绝探针、
事件/日志与 `peerList`。Rust 侧的端到端回归在
`src-tauri/src/node_host/tests.rs`，独立冒烟脚本在
`src-tauri/node-host/test/smoke.cjs`。