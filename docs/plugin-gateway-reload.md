# 插件网关重构（Node Host）

> 状态：已评审，B9 起实施
> 决策记录：[ADR 0001：插件网关重构](adr/0001-plugin-gateway-reload.md)
> 现状参考：[插件系统设计.md](../插件系统设计.md)、[ARCHITECTURE.md](ARCHITECTURE.md)

本文是"插件网关重构"的目标与批次文档。它取代早先那份转义 Markdown 草案，并明确了
**采纳 / 不采纳**的边界：保留 Rust 的权威状态与现有原生插件网关，新增 Node Host 只
承载 Node 轨道。

## 1. 为什么要重构

现有 Node 轨道（`runtime.kind = "node"`）由核心逐插件拉起 Bun，每个插件各开一条回环
WebSocket，共用一套 PSK/AES 会话协议。它能工作，但带来三个长期问题：

1. **运行时与生命周期分散**：每个 Node 插件都是独立进程，核心要逐个拉起、等握手、
   记账、杀进程；插件崩溃/僵死只能按"会话断开"处理。
2. **没有统一沙箱**：Node 插件拿到的是完整的 `fs`/`net`/`child_process`，核心的权限
   模型是"调度级"的，代理层没有统一落点。
3. **日志与诊断割裂**：插件自己的 stdout/stderr 无人收集；核心只能看到协议消息。

Node Host 把这三件事收拢到一个核心监督的子进程：Host 负责 Node 插件的 worker 生命周期、
方法分发、peer 中转、沙箱代理与日志；Rust 继续做信任、权限、房间状态与原生能力。

## 2. 目标架构

```text
Vue WebView
 └─ Tauri IPC（唯一出口，不变）
      └─ Rust commands → mgr → domain（room/account/settings/update/assets）

Rust core
 ├─ plugin
 │   ├─ Provider::Builtin  → 进程内（内置适配器/检测器/耦合器）
 │   ├─ Provider::Remote   → 现有回环 WS 网关（原生 process 轨道，不变）
 │   └─ Provider::Host     → 新增：node_host 客户端（Node 轨道）
 ├─ node_host
 │   ├─ runtime      Node LTS 定位/安装/校验/`.prev` 回滚
 │   ├─ supervisor   拉起/心跳/崩溃重启/退出杀进程树
 │   └─ rpc          NDJSON JSON-RPC 客户端
 ├─ logging           tracing → stderr（+ Logs/mclink.log）
 └─ portable          标记判定 + RootLayout

Node Host（Node LTS 子进程；TS 打包为 Tauri resource）
 ├─ rpc               stdout 只走协议帧；pino → stderr
 ├─ plugin manager    只接收 Rust 下发的描述符；校验 hostRange/入口
 ├─ worker            每个 Node 插件一个 fork；Node Permission Model + CJS 钩子 + fs/net 代理
 ├─ peer hub          Node↔Node 本地中转；跨轨道经 Rust
 └─ widget provider   仍返回声明式 JSON → Host → Rust 校验 → 前端命令
```

### 权威边界

| 事项 | 谁决定 |
|---|---|
| 清单加载、验签、信任等级、生效权限 | Rust |
| 路由候选、回退链、房间/会话状态 | Rust |
| Host 进程生命周期、Node 运行时 | Rust |
| Node 插件 worker 生命周期、方法分发、peer 中转 | Host |
| 代理层权限执行（fs/net/child_process） | Host |
| 原生能力（启动游戏等） | Rust（Host 转发，Rust 二次校验） |

**双重检查**：Rust 调 Host 前按 `required_for(kind, method)` 校验；Host 在 `plugin.invoke`
入口按描述符再校验；Host 执行 `native.*` 前由 Rust 再校验。信任与权限没有"下放"给 Host。

## 3. 文档决策的处置

| 决策点 | 草案建议 | 处置 | 说明 |
|---|---|---|---|
| 安装版更新器 | Tauri updater v2 | 采纳（已实现） | 保留官方插件 + 自研兜底 |
| 便携版更新器 | 独立进程 + 目录交换 | 部分采纳 | 单 exe 不做目录交换；保留外部进程，补 `.prev` |
| Windows 安装包 | NSIS | 采纳（已实现） | |
| Linux 包 | deb 优先 | 采纳（已实现） | deb/AppImage/Flatpak |
| Linux 自更新 | 不自更新，仅提示 | 部分采纳 | deb 交给包管理器；AppImage 保留官方插件自更新 |
| Rust↔Node Host | stdio NDJSON JSON-RPC | 采纳 | B10 |
| WebView↔Node Host | 127.0.0.1 WS + token + Origin | **不采纳** | 保持 Tauri IPC 单出口；有实测问题再评估 |
| Node 运行时 | 官方源+镜像+SHA+安全解压+原子+`.prev` | 采纳 | B10 |
| Rust 插件加载 | `libloading` + ABI 门禁 | **不采纳第三方** | 进程内无隔离；原生第三方继续 `process` |
| Rust 插件热更新 | 新目录 + 重启 | 不适用 | 同上前提 |
| Rust 配置 | TOML | 采纳（限定） | 只新增后端 `config.toml`；用户设置仍 JSON |
| 插件 manifest | JSON + JSON Schema | 采纳 | B11 加 schema 与 v2 字段 |
| Rust 日志 | `tracing` + subscriber | 采纳 | B9 |
| Node 日志 | `pino` → stderr | 采纳 | B10 |
| Rust 错误 | `thiserror`/`anyhow` | 采纳（渐进） | 新模块先落地 |
| Node 错误 | 边界转 `{code,message,data}` | 采纳 | 不跨 RPC 抛原始异常 |
| 便携模式 | `portable.flag` + magic + 拒符号链接 | 采纳（兼容旧标记） | B9 |
| 安装版数据根 | `%LOCALAPPDATA%\MCLink` | **不采纳** | 保持 `app_data_dir`，避免老用户数据孤儿 |
| 前端业务路由 | 统一经 Node Host | **不采纳字面含义** | 域命令继续 Rust；Host 只做插件运行时 |
| CLAUDE.md | 直接覆盖仓库根文件 | **不采纳** | 追加后端章节，保留现有硬约束 |

## 4. 平台矩阵

| 平台 | 分发形态 | 便携模式 | 数据根 | Node 插件 | 自更新 |
|---|---|---|---|---|---|
| Windows 10 1809+ 便携版 | 免安装目录 | `portable.flag` / 旧标记 | exe 同目录 | Node Host | 外部进程替换 exe + `.prev` |
| Windows 10 1809+ 安装版 | NSIS | 忽略标记 | Tauri `app_data_dir` | Node Host | Tauri updater v2 |
| Linux 安装版 | deb / AppImage / Flatpak | 不支持 | `app_data_dir` | Node Host | deb 交给包管理器；AppImage 官方插件；Flatpak 恒不自更新 |
| macOS | 不支持 | — | — | — | — |
| Windows 7/8/8.1 | 不支持 | — | — | — | — |

Windows 最低版本：`10.0.17763`。安装器与启动期各做一次检查；低于该版本给出明确错误，
不进入主界面。

## 5. 进程与协议

### 5.1 Rust ↔ Node Host

- 传输：子进程 `stdin`/`stdout`，**换行分隔 JSON**（NDJSON），UTF-8、无 BOM。
- `stdout` 只允许协议帧；Host 的日志用 pino 的 **JSON 行格式** 写 `stderr`，Rust 的日志用
  `tracing` 写 stderr/文件。任何 `console.log` 都会让帧解析失败。
  > 实现说明（B11）：Host 是 Tauri resource 里的单文件脚本，运行时没有 `node_modules`，
  > 因此 `node-host/log.cjs` **零依赖**输出与 pino 相同的字段（`level` 数字、`time`、
  > `pid`、`msg`）。读取端只按 JSON 行解析，后续换真 pino 不需要改 Rust。
- 帧上限 4 MiB；请求/响应按 `id` 关联；默认超时 30 s；并发上限 128。
- 协议版本不匹配：Host 以退出码 2 退出；Rust 报 `host-incompatible`，不重试。

方法：

| 方向 | 方法 | 说明 |
|---|---|---|
| Rust → Host | `host.hello` / `host.ping` / `host.shutdown` | 握手、心跳、退出 |
| Rust → Host | `plugins.sync` | 下发插件描述符（id/version/dir/entry/权限/limits/trust） |
| Rust → Host | `plugins.start` / `plugins.stop` | 启动/停止单个 worker |
| Rust → Host | `plugin.invoke` | 调能力方法，返回结果或 `{code,message,data}` |
| Rust → Host | `plugin.context`（通知） | 下发房间/游戏/peers 上下文 |
| Host → Rust | `plugin.event` / `plugin.log`（通知） | 转成现有 `plugin-event` |
| Host → Rust | `peer.call` | 跨轨道 peer 调用（Rust 负责到原生插件） |
| Host → Rust | `native.game.launch` | 经 `proc_spawn_game` 权限与游戏画像校验后拉起游戏 |

### 5.2 Host ↔ Node 插件 worker

- 每个插件一个 `child_process.fork`，**不用 `worker_threads` 承载不可信插件**。
- worker 启动参数：`--permission`、`--no-addons`、拒绝默认 `child_process`；`fs` 读写
  白名单按权限下发。
- CJS `Module._load` 钩子拦截 `fs`/`net`/`child_process` 等；`engine=host` v1 只支持
  CJS 入口（`.cjs` 或非 `"type":"module"` 的 `.js`）。ESM 更难以可靠拦截，延后。
- 生命周期：`PENDING → ACTIVE → DISPOSED`；`apply(ctx, config)` 返回的清理函数在
  `stop`/崩溃/超时时被调用；所有注册必须是可逆 effect。
- `net` 代理按权限放行：`net_connect_local` 允许回环/私有；`net_connect_any` 允许公网；
  一律拒绝链路本地与云元数据地址；DNS 解析后再校验 IP，防重绑定。
  **不是**一刀切拒绝私有网段——MC 的局域网联机本来就要连回环/私有地址。
- `child_process` 默认拒绝；`coupler.launch` 走 `ctx.game.launch` → Host → Rust。

### 5.3 前端

不新增 WebView↔Host 通道。Node 插件的 widget 仍返回声明式节点树，经 Host → Rust
（`widget::validate_view`）→ 现有 `widget_mount`/`widget_action` 命令。插件事件仍由
Rust `plugin-event` 广播，按 `pluginId` 区分来源；房间事件继续带 `sessionId` + `rev`。

## 6. 插件清单 v2

```json
{
  "manifestVersion": 2,
  "id": "dev.example.foo",
  "name": "Foo",
  "version": "1.0.0",
  "kind": "adapter",
  "runtime": { "kind": "node", "engine": "host", "entry": "dist/main.cjs" },
  "hostRange": ">=0.6.0 <0.7.0",
  "permissions": ["net_connect_any", "net_udp"],
  "limits": { "max_rpc_per_sec": 32, "rpc_timeout_ms": 30000 },
  "sandbox": { "fsRoots": ["pluginData"], "network": "declared", "allowChildProcess": false }
}
```

- `manifestVersion` 缺省 1。`runtime.engine` **只有 `host` 一个取值**（B14 起）：
  `kind = node` 的清单必须显式声明 `"engine": "host"`，否则校验期直接拒绝；
  写成 `"bun"` 会在**反序列化期**报错并提示改用 `host` + CJS 入口。
- `hostRange` 只对 `host` 必填；Rust 用应用版本 + 内置 `version_range` 校验，
  不兼容则在**扫描期禁用插件并给出原因**（`plugin_list` 的 `compatible` /
  `disabledReason`），不崩溃、也不在拉起时才报错。
- 旧 `process` 清单的 `entry`/`args`/`env` 语义不变；`engine` 对它们没有意义。
- schema 在 `schemas/plugin.schema.json`；运行时仍以 Rust 校验为准，schema 服务作者/CI。

## 7. 运行配置（`config.toml`）

```toml
version = 1
[logging]
level = "info"
file = true
[node_host]
enabled = true
node_version = "24"
max_restarts = 5
request_timeout_ms = 30000
[gateway]
max_inflight = 32
```

用户设置（`Setting/*.yml`）与前端 `persist` 契约不变。

## 8. 数据布局

```text
<root>/                         # 便携=exe 同目录；安装版=Tauri app_data_dir
├─ Runtime/
│   ├─ easytier/                # 内置联机引擎产物
│   └─ node/<主版本>/           # Node Host 运行时（node.json 记版本）
│       ├─ .download/           # 下载缓存
│       └─ ../<主版本>.prev/    # 安装失败/崩溃时的回滚备份
├─ Plugins/<id>/plugin.json ... # 保持扁平布局
├─ PluginData/<id>/             # 插件可写数据
├─ Logs/mclink.log              # tracing 文件输出
├─ config.toml                  # 后端运行配置
└─ Setting/ ...                 # 用户设置（JSON/YAML，不变）
```

> B14 删除了 `Runtime/bun(.exe)` 与 `Runtime/bun.json`：Node 插件只有 Node Host 一套
> 运行时。老用户的 `Runtime/bun.exe` 不会被主动删除（不碰用户目录），但核心不再读它。

便携标记：`portable.flag`，内容固定 `MCLINK-PORTABLE-V1`，必须是普通文件（拒绝符号
链接）。旧 `data/`、`portable.txt`、`portable` 继续识别并给迁移提示。

Node 运行时由资源服务器下发清单 `runtime/node/<os>/manifest.json`
（`version` / `urls` / `sha256` / `size`），压缩包只接受 `.zip` 或 `.tar.gz`
（Windows 官方 zip；Linux 打包时转成 tar.gz）。**清单拉不到时回退到官方源**
（`nodejs.org/dist/latest-v<major>.x/SHASUMS256.txt`，现取版本与哈希，下载仍强制
SHA256；国内镜像 `registry.npmmirror.com/-/binary/node`）：资源服务器未备案期间，
这是 `engine=host` 插件仍然可用的唯一路径。安装到
`Runtime/node/<主版本>/`：解压到 `<主版本>.tmp-<rand>` → 旧目录改名 `<主版本>.prev` →
新目录就位 → 成功则删 `.prev`。两个失败窗口都会自动回滚；进程在两次 rename 之间被
强杀时，下次解析路径发现"目标缺失而 `.prev` 存在"会自动接回来。
演练用 `MC_LINK_NODE_INSTALL_FAULT=after-backup|after-swap` 强制失败。

## 9. 批次与验收

| 批次 | 内容 | 验收 |
|---|---|---|
| B9 | 便携标记/RootLayout、`tracing`、`config.toml`、ADR/守卫 | `cargo test --lib portable` / `app_config` / `logging`；`check-arch` 绿 |
| B10 | Node LTS 运行时、Host 骨架、supervisor/RPC | POC：冷启动 < 500 ms、ping p95 < 20 ms、崩溃 2 s 内重启、退出无残留 |
| B11 | Node 插件迁入 Host（manifest v2、沙箱、peer、widget） | 端到端 echo 插件；沙箱拒绝；`process` 轨道回归 |
| B12 | 契约/SDK/界面/文档 | `pnpm build`；schema 校验；旧页面 smoke |
| B13 | `.prev`、hostRange、Win10 闸门、macOS 清理、更新停止顺序 | 故障注入 + 便携更新一次 |
| B14 | 删除 Bun/旧 Node 兼容层，收紧守卫 | 全量测试 + 打包 smoke + 真实更新 |

B10 是 Go/No-Go：未达标则停止 B11，只保留 B9/B13 的加固。

### 9.1 实施状态（2026-11-28）

| 批次 | 状态 | 落地 |
|---|---|---|
| B9 | 完成 | `portable` / `bootstrap` / `logging` / `config.toml` |
| B10 | 完成 | `src-tauri/src/node_host`（runtime/supervisor/rpc）+ `src-tauri/node-host`；`node_host::tests` 覆盖冷启动/崩溃重启/退出清场。**ping p95 尚未在目标机采样** |
| B11 | 完成 | 清单 v2、`Provider::Host`、worker fork + CJS 钩子沙箱、peer 中转、widget 透传 |
| B12 | 完成 | `schemas/plugin.schema.json`、`scripts/check-plugin-schema.mjs`、`sdk/host`、设置页 Node Host 诊断、`插件系统设计.md` / 开发者指南 / 开发规范 |
| B13 | 完成 | `.prev` 回滚 + 崩溃恢复 + 故障注入（`SwapFault`，5 个单测覆盖成功/两个失败点/无旧版/崩溃现场）；`hostRange` 闸门（`PluginRecord::incompatibility`，扫描期禁用 + `plugin_list` 的 `compatible`/`disabledReason`）；Win10 闸门（`platform_gate.rs` + `installer/win10-gate.nsh`）；macOS 清理（`compile_error!`、vibrancy 分支、`macos-app` 资产、EasyTier macOS 产物全删）；更新前有序停机（`PluginManager::stop_for_exit`，async + 幂等） |
| B14 | 完成 | 删除 `plugin/runtime.rs`（Bun 运行时）、`plugin_runtime_*` 命令、`launcher` 的 Bun 分支、`RuntimeEngine::Bun`、`sdk/node` 与 `node_e2e`；`runtime.engine` 改为必填且只接受 `host`（`bun`/缺失都在清单校验期报错）；根目录拼接收口到 `RootLayout`；守卫新增"根目录拼接 / Bun 残留 / node_host 日志"三条规则 |

已知边界：

- 本地插件包安装已接到插件页（「安装插件包」→ `plugin_install_file`，未签名需二次确认）；
  市场安装仍依赖资源服务器 `plugins/market.json`，未备案期间只能走本地包。
- Node 运行时清单已加官方源兜底（见 §8），但 `ping p95` 仍待在目标机采样。
- `native.game.launch` 在 engine=host v1 返回 `not_supported`，耦合类插件继续走
  `process` 轨道；开放它需要先把"游戏画像 → 可执行文件"的校验补齐。
- `sandbox.fsRoots` 里的 `gameDirs` 目前解析为空数组：扫描结果（`LocalGameFound`）
  只有进程名，没有安装目录。
- Host 的 peer 中转：Node↔Node 若目标在本 Host 已启动则本地投递；跨轨道与广播经
  Rust 中枢（`skipHost` 避免重复投递）。
- B13 的"便携更新一次"属于**真机验收项**：本机只能验证到"停机顺序与 `.prev` 回滚"，
  实际替换 exe / NSIS 覆盖安装需要在发布机按 `pnpm build:release` 跑一次。

## 10. 明确不做

- 不把房间/设置/更新/账号权威搬到 Node；
- 不新增 WebView↔Host WS；
- 不做第三方 Rust `libloading` 插件；
- 不迁移 `%LOCALAPPDATA%` 数据根；
- 不支持 macOS / Windows 7/8/8.1；
- 不让插件注入任意 HTML/JS；
- 不在 `engine=host` v1 支持 ESM 入口。

## 11. 与其它文档的分工

| 文档 | 负责 |
|---|---|
| 本文 | 重构目标、边界、批次、协议/配置契约 |
| [ADR 0001](adr/0001-plugin-gateway-reload.md) | 为什么采纳/拒绝这些决策 |
| [插件系统设计.md](../插件系统设计.md) | 现有控制面协议、密码学、权限、路由；B11 后补 Node Host 章节 |
| [docs/plugin-developer-guide.md](plugin-developer-guide.md) | 插件作者手册；B12 补 `engine=host` |
| [插件开发规范.md](../插件开发规范.md) | 语言/体积/构建约束；B12 补 CJS 与 hostRange |
| [CLAUDE.md](../CLAUDE.md) | 硬约束；B9 追加后端/网关章节，不覆盖原文 |