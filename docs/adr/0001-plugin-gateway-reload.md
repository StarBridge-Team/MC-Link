# ADR 0001：插件网关重构——Node Host 只接管 Node 轨道

- 状态：已接受（B9 起实施）
- 日期：2026-11-27
- 相关文档：[plugin-gateway-reload.md](../plugin-gateway-reload.md)、[ARCHITECTURE.md](../ARCHITECTURE.md)、[插件系统设计.md](../../插件系统设计.md)、[CLAUDE.md](../../CLAUDE.md)

## 背景

现有插件子系统（`src-tauri/src/plugin/`，约 1.3 万行）已经具备一套完整的安全网关：

- 只监听 `127.0.0.1` 的 WebSocket 网关 + 一次性启动令牌；
- PSK 双向证明、HKDF 方向隔离密钥、AES-256-GCM 信封、64 位重放窗口；
- 核心侧权限判定、限流、帧上限、心跳失联、peer 信道；
- 插件进程由核心拉起，Bun 作为 Node 轨道的共享运行时；
- 目录级验签（minisign）、安装器、市场、widget 声明式视图。

[plugin-gateway-reload.md](../plugin-gateway-reload.md) 提出了一套不同的目标架构：
Rust 宿主 + Node Host（stdio JSON-RPC）+ Node 插件（fork/worker + 沙箱）+ Rust
`libloading` 插件 + WebView↔Node WebSocket + 目录交换更新 + 数据根迁移。该文档是
一份决策草案，不是现状描述；其中多项与现有硬约束、既有安全投入或产品矩阵冲突。

## 决策

### 采纳

1. **新增 Node Host，只承载 `runtime.engine = "host"` 的 Node 插件**。Rust 与 Host
   之间用 stdio、换行分隔的 JSON-RPC；Host 以 Node LTS 运行，插件按 worker fork 隔离。
2. **Rust 仍是信任与权限的唯一权威**：清单、验签、生效权限、路由、房间状态都在 Rust。
   Host 只接收 Rust 下发的描述符，并在代理层做第二次检查。
3. **Node 插件不再走回环 WS/PSK**：Host↔worker 用 `fork` IPC/MessagePort；这消除了
   Node 轨道的网络攻击面。原生 `process` 插件继续使用现有网关。
4. **Node 运行时**：官方 Node LTS + 镜像回退 + SHA256 + 安全解压 + 原子替换 + `.prev`
   回滚；现有 Bun 轨道保留一个发布周期做兼容迁移。
5. **基础加固**：`portable.flag`（magic + 拒符号链接，兼容旧标记）、统一 `RootLayout`、
   `tracing`（stderr + 可选文件）、后端 `config.toml`（TOML）、`thiserror`/`anyhow`。
6. **更新加固**：外部 updater 进程保留；落地前停止 Host 与插件；Node 运行时 `.prev`；
   更新后校验 `hostRange`。
7. **平台矩阵**：Windows 10 1809+（便携 + NSIS）、Linux deb/AppImage/Flatpak；删除
   macOS 代码与承诺；deb 交给包管理器，AppImage 保留官方插件自更新。

### 不采纳

1. **Host 接管全部插件与业务路由**：现有网关已通过安全审计与测试，全量重写会重写
   安全关键代码；原生插件需要进程隔离，Host 不是它们的隔离边界。
2. **WebView↔Node Host WebSocket**：前端已有唯一 Tauri IPC 出口；新增 WS 会成为第二个
   出口，破坏架构守卫。插件事件当前低频且 Rust 已节流。只有在实测 `emit` 内存/吞吐
   成为问题时，另开 ADR 评估。
3. **第三方 Rust `libloading` 插件**：进程内加载没有隔离，与本文件"不可信插件必须
   进程隔离"矛盾，且当前没有消费方（内置适配器已编译在核心里）。若将来需要官方原生
   插件，放独立 helper 进程。
4. **数据根迁移到 `%LOCALAPPDATA%\MCLink`**：现状已不写 Program Files；迁移会让老用户
   的设置/插件/账号变孤儿。保留 Tauri `app_data_dir`，只加 `portable.flag` 加固。
5. **覆盖仓库 `CLAUDE.md`**：现有文件含 IPC、持久化、窗口、事件、单文件上限等硬约束。
   后端/网关条款以追加章节的形式进入，不替换。

## 后果

### 正面

- Node 插件获得统一 supervisor、隔离 worker、可观测日志与明确的权限代理。
- Rust 不再解析 Node 插件的业务 payload；Host 负责方法分发与 peer 中转。
- 现有原生插件、内置适配器、房间/窗口/更新链路不需要一起重写。
- 运行时体积下降（Node LTS 约 30 MB，Bun 约 94 MB），且 Node Permission Model 提供
  比 `require` 文本拦截更硬的 fs/child_process 约束。

### 负面 / 代价

- 多一层进程与 JSON-RPC：本地 IPC 开销、Host 冷启动、插件启动多一次 fork。
- 需要维护两套 Node 运行期（迁移期 Bun 与 Host）；B14 才能删除旧轨道。
- Node 权限模型对网络没有原生约束，net 代理仍是"能力代理"而非硬沙箱；AppContainer
  方向留待后续。
- Host、worker、Node 运行时都需要新的故障注入与打包 smoke 测试。

## 替代方案

| 方案 | 不选的原因 |
|---|---|
| 保持现有 Bun/WS Node 轨道，不做 Host | 每个 Node 插件一条 WS + 一份运行时监督；沙箱、日志、生命周期分散在插件侧 |
| 全量按草案重写 | 重写安全网关、前端 IPC、原生插件，收益与风险不匹配 |
| 只用 Rust 插件 `libloading` | 无隔离、无消费方，且需要跨 FFI 内存所有权契约 |
| 把 Node Host 做成前端业务路由 | 与"权威状态在 Rust"冲突，所有 Pinia store 需要重写 |

## 落地

按 B9–B14 批次推进，详见 [plugin-gateway-reload.md](../plugin-gateway-reload.md) §5：

| 批次 | 内容 |
|---|---|
| B9 | 便携标记、RootLayout、tracing、config.toml、ADR/守卫 |
| B10 | Node LTS 运行时、Host 骨架、supervisor/RPC、POC |
| B11 | Node 插件轨道迁入 Host（manifest v2、沙箱、peer/widget、双轨兼容） |
| B12 | 契约/SDK/界面/文档 |
| B13 | 更新与平台加固（`.prev`、hostRange、Win10 闸门、macOS 清理） |
| B14 | 删除 Bun/旧 Node 兼容层，收紧守卫，文档收口 |

B10 有明确的 Go/No-Go：冷启动 < 500 ms、`host.ping` p95 < 20 ms、崩溃 2 s 内重启、
退出无残留。未达标则停止 B11，只保留 B9 与 B13 的加固。