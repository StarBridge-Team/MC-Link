# MC Link — 开发约束

> 本文件是**硬约束**，不是介绍文档。**目标态架构见 `docs/ARCHITECTURE.md`**，
> 历史决策与"为什么这么做"见 `project_memory.md`，插件系统见 `插件系统设计.md`。
>
> 历史教训：本文件此前放的是那份 2485 行的 Element Plus 手册，于是每次 AI 辅助都把它当项目约束读取，
> 在错误前提上工作。**不要把参考资料塞进这里。**（该手册已随 Element Plus 一起删除。）

## 1. 这是什么

Tauri 2 + Vue 3 + TypeScript 桌面客户端（`src/` + `src-tauri/`），外加一个自建资源服务器
（`assets-server/`，分发字体、图标与更新包）。

- 本仓库**不含任何联机服务端**（`central-server`、`mc-link-relay`、`mc-link-common` 已移除，见归档 tag）
- 联机能力**经插件系统实现**：两个内置适配器（陶瓦协议 / 通用 EasyTier）+ 检测/耦合插件，
  它们共用 `engine/easytier` 这一套内置引擎。`wgp-core` **不是**本仓库依赖，
  也不要为了"恢复联机"把它加回来（WGP 尚未开发完成，因此没有为它留空壳模块）
- **MC Link 不负责启动游戏**：只扫描、只建链路、只做周边工具
- 0.6.x 是史诗级重构（多房间 / 多窗口 / 组件系统 / 插件市场），结构按批次演进，见
  `docs/ARCHITECTURE.md` 第 8 节。**不要把当前目录形状当成约定**

## 2. 常用命令

| 命令 | 用途 |
|---|---|
| `pnpm dev:fe` | 本地开发（vite + 资源服务器并行）；`pnpm tauri dev` 也走它 |
| `pnpm build` | 类型检查（vue-tsc）+ 前端构建 —— **提交前跑它** |
| `pnpm tauri dev` | 启动完整桌面应用 |
| `pnpm build:release` | 发布：自增版本 → 构建 → 重命名 → 生成更新包与清单 → 上传资源 |
| `pnpm sync:assets` | 只同步/上传资源与更新包 |
| `node scripts/check-arch.mjs` | 架构守卫（CI 也跑） |

## 3. 硬约束（提交前必须满足）

1. **IPC 只写在 `src/lib/api/**`**（0.6.x 起迁移到 `src/ipc/client.ts`，迁移期两者都算合规出口）。
   其它任何位置出现 `invoke(` 都会被守卫拦下——命令改名时散落的调用不会有编译错误，只在运行时炸。
2. **前端本地存储只经 `src/lib/persist.ts`**。不得直接 `localStorage.*`；
   `KEYS` 里的 key 字符串**禁止改名**（会让老用户的设置变成孤儿，表现为"设置丢了"）。
3. **Rust 侧用户数据只经 `crate::persist`**（原子写入 + 损坏隔离）。
   不得 `std::fs::write` 直接写设置类文件；**禁止**"解析失败就用默认值覆盖原文件"。
4. **`commands/*` 只做参数校验与转交**，业务逻辑放 `mgr/` 与 `domain/`。
5. **单文件上限：前端 400 行 / 后端 500 行**（守卫会 warn）。超了就拆，不要"下次再说"。
6. **一次提交只做一件事**，并且**只 `git add` 自己改的文件**：
   本仓库可能被多方/多个 AI 同时编辑，`git add -A` 会把别人正在写的文件卷进你的提交。
   提交后用 `git show --name-only HEAD` 核对清单。
7. **事件必须带标识**：房间相关事件一律带 `sessionId` + 单调 `rev`（进度/日志用 `seq`）。
   新增无标识的全局广播事件会被拒；`rev` 与状态在同一把锁内推进。
8. **权威状态在 Rust**。前端（Pinia）只是投影，每个窗口一份。不得让两个窗口各自持有
   同一份"权威"状态；跨窗口同步只走事件 + 快照。
9. **窗口显隐不做动画**（`window/animation.rs` 只做瞬时 `show` / `hide`）。
   `AnimateWindow` 已实测移除：它同步阻塞消息泵，在透明 WebView 窗口上会让内容空白、
   主窗口最小化/关闭与托盘全部失效。要加动画，先证明它不阻塞消息泵。
   **DOM 内部**过渡（页面切换、悬浮组件进出场）仍用 CSS。
   不得为动画改变窗口形态（无边框 + 透明 + 现有材质保持不变）。
10. **一房间一窗口**，label = `room-<sessionId>`。label 是窗口身份唯一权威，路由参数只是镜像。
    不做"主窗口内房间 Tab"。
11. **创建窗口的命令必须是 `async fn`**。`WebviewWindowBuilder::build()` 内部要
    `run_on_main_thread` 并**阻塞等待**；同步命令本身就在主线程上，于是"主线程等主线程"
    → 死锁（窗口建不出来、整个应用失去响应）。同理，任何需要等待主线程的操作
    （窗口创建、阻塞式系统调用）都不得写在同步命令里。
12. **新窗口要么进 capability，要么只用自定义命令**。`plugin:*` 类调用
    （`getCurrentWindow().close()` / `startDragging()` / `listen()`）按**窗口 label** 校验 ACL，
    不在 capability 里的窗口调用会**静默失败**——不报错、也不生效，表现为"按钮点了没反应"
    "标题栏拖不动""列表永远是空的"。房间窗口与小组件窗口的 ACL 在
    `src-tauri/capabilities/extra-windows.json`；拖动与关闭改用自定义命令
    （`drag_window` / `close_self_window` / `hide_self_window`），不依赖 ACL。
    自定义命令不受 ACL 限制（见 `project_memory.md`）。

## 4. 命名规范

- **Tauri 命令**：`<域>_<动词>`，snake_case。0.6.x 新命令去掉 `_command` 后缀
  （如 `room_start_host`）；历史命令保留原名，改名**只改 `src/lib/api` 一处**。
- **Tauri 事件**：`mclink://<域>/<动作>`（如 `mclink://room/state`）。
  历史事件名（`app-log` / `download-progress` / `update-progress` / `tray-resize` / `deep-link`）
  是**现存契约**，改名必须前后端同改，不要单独动一侧。
- **窗口 label**：`main` / `room-<sessionId>` / `widget-tray` / `widget-<kind>-<id>`。
- **文件/组件**：组件 PascalCase；**禁止拼音命名**（历史上出现过 `GaojiConnect.vue`）；
  实现代码不放进 `pages/` 之类语义模糊的目录。
- **Rust 模块**：按职责命名，避免 `utils.rs` 这类万能文件。

## 5. 自动更新（动它之前必读）

两条落地路径，不是一套：

| 场景 | 谁落地 | 读哪份清单 |
|---|---|---|
| Windows **便携版** | 自研（`update/install.rs`，替换 exe） | `latest.json` |
| Windows **安装版** / Linux | 官方插件 `tauri-plugin-updater` | `tauri.json` |

> 落地前必须先按顺序收掉子进程（`PluginManager::stop_for_exit`）：引擎/房间 → 外部
> 插件进程 → Node Host → 网关。安装版 NSIS 会覆盖整个安装目录，`node.exe` 还活着就是
> "文件被占用"。**顺序写在一处**，不要在命令里另写一套。

- **能不能自更新，先看构建渠道**（`src-tauri/src/build_channel.rs`）：
  只有发布流程产出的 `official` 构建允许自动更新；`dev` 连检查都不发起；
  `self-built` 只给手动下载链接。**debug 优先于标记**。
- **发布必须走 `scripts/tauri-build.mjs`**（即 `pnpm build:release`）。
  裸跑 `pnpm tauri build` 得到的产物会被判为 `self-built`，**不会报错，只是永远更新不了**。
- 官方插件路径以 `plugins.updater.pubkey` 为开关；未配置时不注册插件，安装版回退自研路径。
- 下载走 `downloader/verified.rs`（唯一实现）：多镜像、体积上限、空闲超时、
  SHA256 强制校验、分片并行与断点续传（需服务端支持 Range，见 `assets-server/src/server.rs`）。
- **GitHub 代理池**是唯一代理来源：内置 3 个 + 资源服务器下发（按天缓存），
  下载前并发测速择优、失败降级。不要在别处再写一份代理列表。

## 6. 不要做的事

- 不要用 `git add -A` / `git commit -a`（见约束 6）
- 不要把私钥、token 提交进仓库（历史上有过：`.tauri/updater.key`，已移出索引但**必须轮换**）
- 不要在 `commands/*` 里写网络/文件/线程逻辑
- 不要新增第二个下载实现、第二个 IPC 出口、第二套样式 token 来源
- 不要在适配器里自己 `spawn` 联机内核：进程/下载/CLI 管理只在 `engine/` 一处
  （适配器只描述房间语义，否则"查对端""加端口转发"会在多处各写一遍）
- 不要为窗口显隐写 CSS 动画，也不要为了动画改窗口装饰/透明/材质
- 不要把临时产物（归档包、类型检查输出）留在仓库里
- 不要在 `tauri.conf.json` 把 `assetProtocol.scope` 放成全盘 `**`
- 不要保留与代码矛盾的文档：改代码的同一次提交里改掉或删掉它

## 7. 当前状态（2026-10-24）

0.6.x 按批次推进，**完成到哪一步以 `docs/ARCHITECTURE.md` 第 8 节为准**，不要按本节的记忆做假设。

- **B0–B7 已完成**：
  - B0–B4：`core/` + `bridge/`、`domain/room` 多会话、房间窗口（`room.html`）、
    Pinia（`stores/rooms.ts`）+ 唯一事件桥（`ipc/bridge.ts`）
  - B5：离线账号（`domain/account`，UUID 与 Java 离线模式同值）、代理池（`domain/proxy`，
    内置 3 + 远端按天缓存，已接进更新链路）
  - B6：托盘面板改为 Vue 入口（`widget.html`）+ 预建常驻 + 位置夹取 + 系统窗口动画
    （`window/animation.rs`，Windows `AnimateWindow`，失败退化为瞬时显隐）
  - B7：设置级联（`lib/settings/registry.ts`：原生+服务端分区同表、左树/搜索/优先级去重）、
    设置独立窗口（`settings.html` + `settings_window_open`）、`PluginKind` 扩到 6 类
    （`bridge` / `widget` / `utility`）、插件市场（`plugin/market.rs`：清单+下载+SHA256+解压）、
    HMCL 主题包导入（`hmcl.rs`：宽松提取强调色作种子）、窗口内挂件容器
    （`ui/WidgetLayer.vue`）+ 背景音视频控制面板
- 会话命令为 `room_prepare / room_start_host / room_join / room_leave / room_snapshot /
  room_refresh / room_list`；`connect_*` 只剩扫描与缓存查询
- **B9–B14 已完成**：
  - B9：便携标记 / `RootLayout` / `tracing` / `config.toml`
  - B10：`node_host/`（Node LTS 运行时 + supervisor + stdio NDJSON RPC）+ `src-tauri/node-host/`
  - B11：清单 v2（`manifestVersion` / `engine` / `hostRange` / `sandbox`）、`Provider::Host`、
    worker fork + CJS 钩子 + Node Permission Model、peer 中转、widget 透传
  - B12：`schemas/plugin.schema.json` + `pnpm check:plugin-schema`、`sdk/host`、设置页
    Node Host 诊断（`plugin_node_host_status` / `plugin_node_host_restart`）、文档收口
  - B13：Node 运行时 `.prev` 回滚 + 故障注入（`MC_LINK_NODE_INSTALL_FAULT`）、`hostRange`
    闸门（扫描期禁用 + `plugin_list` 的 `compatible`/`disabledReason`）、Win10 闸门
    （`platform_gate.rs` + `installer/win10-gate.nsh`）、macOS 清理（`compile_error!` 挡住构建）、
    更新前有序停机（`PluginManager::stop_for_exit`）
  - B14：删除 Bun 轨道（`plugin/runtime.rs`、`engine=bun`、`plugin_runtime_*` 命令、
    `sdk/node`）、根目录唯一来源收口、守卫新增"根目录拼接 / Bun 残留"两条规则
- 其它待做：`widget` 类插件的第三方运行时（当前 host 轨道已能返回声明式视图）、插件市场
  的服务器清单与真实插件包、设置级联的"跨分区字段继承"（当前只到优先级去重）、`zh-TW` 文案
- 已知缺口（B11 边界）：`native.game.launch` 在 engine=host v1 返回 `not_supported`；
  `sandbox.fsRoots` 的 `gameDirs` 暂无安装目录来源；检测类/耦合类插件只有接口与路由，
  无内置实现

## 8. 插件网关重构（B9–B14，2026-11-27 起）

> 目标与批次见 `docs/plugin-gateway-reload.md`，决策见 `docs/adr/0001-plugin-gateway-reload.md`。
> 本节的约束优先于旧文档中与它冲突的 Node Host/Rust 插件描述。

1. **Node Host 只接管 Node 轨道**（`runtime.engine = "host"`）。`builtin` 与原生
   `process` 插件继续走现有路径；不得把房间/设置/更新/账号权威搬到 Node。
2. **信任与权限的权威在 Rust**。Host 只接收 Rust 下发的描述符，并在代理层做第二次
   检查；不得让 Host 自行判定验签、信任等级或用户授权。
3. **stdout 只走协议帧**。Rust 日志用 `tracing` 写 stderr/文件；Host 日志用 pino 的
   JSON 行格式写 stderr（`node-host/log.cjs` 为零依赖实现）。新增模块禁止
   `println!`/`eprintln!`（`scripts/check-arch.mjs` 已拦）。
4. **Rust ↔ Host 协议**：stdio、换行分隔 JSON、UTF-8 无 BOM；帧上限 4 MiB；请求按 `id`
   关联并带超时。协议破坏性变更必须升版本并同步 `docs/plugin-gateway-reload.md`。
5. **不新增第二个前端 IPC 出口**。插件 widget 仍走声明式视图 + 现有 Tauri 命令；
   `plugin-event` 按 `pluginId` 区分来源。房间事件继续带 `sessionId` + `rev`。
6. **不做第三方 Rust `libloading` 插件**。原生第三方插件必须进程隔离；官方内置能力
   直接编译在核心里，不为了"插件化"引入无隔离的 FFI 入口。
7. **根目录只有一个来源**：`portable::RootLayout` 与 `portable::inspect`。不得在新代码里
   自行 `join("Plugins")` / `join("Runtime")`；便携标记只认 `MCLINK-PORTABLE-V1`，
   旧标记仅兼容，且必须是普通文件（拒绝符号链接）。
8. **`config.toml` 只放后端运行参数**（日志、Node Host、网关并发）；用户设置继续走
   `Setting/*.yml` 与 `persist` 契约。配置损坏必须隔离原文件后使用默认值，不得覆盖。
9. **Node 运行时只有一套**：官方 Node LTS + SHA256 + 安全解压 + 原子替换 + `.prev`
   回滚（含崩溃恢复）。**Bun 轨道已删除**：清单 `engine` 只接受 `"host"`，`kind=node`
   必须显式声明它；`plugin_runtime_*` 命令与 `sdk/node` 已移除,不得复活
   （`scripts/check-arch.mjs` 会拦）。清单 `hostRange` 不兼容时在扫描期就禁用插件
   并给出原因，不得崩溃。
   **清单来源固定为"自家资源服务器 → 官方源"**：资源服务器 `runtime/node/<os>/manifest.json`
   拉不到时，从 `nodejs.org/dist/latest-v<major>.x/SHASUMS256.txt` 现取版本与哈希
   （`node_host/runtime/manifest.rs`）。不要改成只依赖资源服务器——它未备案时会让所有
   `engine=host` 插件直接不可用；也不要把版本/哈希写死（补丁版本一涨就失效）。
   插件页的「安装插件包」是市场之外的本地入口（`@tauri-apps/plugin-dialog` 选文件 →
   `plugin_install_file`），未签名包必须由用户二次确认（`confirmAction`）。
10. **数据根不迁移**：便携 = exe 同目录；安装版 = Tauri `app_data_dir`。不得把安装版
    写到 Program Files，也不得为了"对齐文档"把老用户数据搬去 `%LOCALAPPDATA%`。
11. **平台矩阵只有 Windows 10 1809+ 与 Linux**：`platform_gate.rs` 在启动期挡掉更低
    版本（安装器侧 `installer/win10-gate.nsh` 同样挡一次），macOS 由 `compile_error!`
    挡住构建。**不要**为了"顺手兼容"加回 macOS 分支：那些分支从未被验证过。
