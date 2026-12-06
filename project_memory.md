# 项目记忆 - MC Link

> **本文件是带日期的决策日志，不是现状说明。**
> 当前目标态见 `docs/ARCHITECTURE.md`，硬约束见 `CLAUDE.md`。
> 读带"现状 / 待办 / 未接线"字样的旧章节时，先确认它的日期——2026-10-02 前端已整体重写，
> 2026-10-24 起进入 0.6.x 重构，此前描述"未实现"的界面大多已实现。

## 联机核心（2026-09-30 记录；2026-10-03 已被插件系统取代）

> **2026-10-24 更正**：联机能力已通过插件系统恢复，入口是 `plugin/connect.rs` 的
> `connect_*` 命令 + 内置陶瓦适配器插件；联机页（`views/ConnectView.vue` 与
> `views/connect/*`）已重做并接线。`components/connect/` 那四个旧组件**已被删除**。
> 下面这段只描述 2026-09-30 那次拆除，**不要再按它去重接 WGP**。

### 当时的事实：与 WGP Core 的连接已拆除

- 已移除 `wgp-core` 的跨目录 path 依赖及其 Tauri 命令。**项目现在可独立构建，不再需要仓库外的 `mc-link-core`。**
- 当时联机功能不可用，联机页保留作 UI 重构素材（该状态已于 2026-10-03 结束）。
- 历史实现留档在 `legacy-wgp-p2p-v0.4.0` tag（`commands/connect.rs` + `mgr/connection.rs`），
  仅供查阅，**不是重接指引**。


### 另一条独立链路：陶瓦适配器（已并入插件系统）

- 陶瓦联机封装**与 WGP 无关**，不要因为"联机断开"而删除。
- 2026-09-30 起已规范化为**内置适配器插件**：`builtin/terracotta.rs` 是唯一入口，
  `adapter.rs` 退居为该插件的运行载体，`terracotta_client.rs` 已删除。
  `commands/adapter.rs` 的 6 个命令签名不变，内部改为经插件管理器派发。
- 设计说明见仓库根目录 `插件系统设计.md`。

### 进行中的方向（2026-10-24 更新）

- **插件系统后端已落地**（`src-tauri/src/plugin/`）：适配 / 检测 / 耦合三类能力、
  回环 WebSocket 控制面、权限与加密。0.6.x 要扩到 **6 类**（见 `docs/ARCHITECTURE.md`）。
- 检测类与耦合类仍只有接口与路由，**没有内置实现**（这是已知缺口，不是 bug）。
- 下一步是 0.6.x 重构，按 B0–B7 批次推进；**不要按本文件的历史章节去猜现状**。

### 适配器安装的完整性校验（2026-09-30）

- 适配器包是**第三方可执行文件**，安装前必须通过 SHA256 校验。校验清单托管在我们自己的资源服务器：
  `<assets_server>/adapter/manifest.json`。客户端 **fail-closed**——拉不到清单即拒绝安装，
  不会退回无校验下载。
- 清单由 `scripts/sync-assets.mjs` 的 `prepareAdapters()` 生成（下载上游发布包 → 计算 SHA256 →
  写入 `assets-server/Assets/adapter/`），随 `pnpm sync:assets` 上传；资源服务器新增了 `/adapter/*` 路由。
- `adapter/` 目录**不参与** `Assets/manifest.json` 的版本聚合，否则每次适配器升级都会让客户端重下全部字体/图标。
- 升级适配器：改 `sync-assets.mjs` 顶部的 `ADAPTER_VERSION` / `ADAPTER_URL`，再执行 `pnpm sync:assets`。
- 若将来适配器改为随应用内嵌（`tauri.conf.json` 的 `bundle.resources`），应在
  `src-tauri/src/assets/adapter.rs` 的 `fetch_manifest` 中增加"本地常量清单"分支。

## UI 重构期间的约定（2026-09-30 记录；2026-10-02 重写完成，2026-10-24 进入 0.6.x）

**2026-10-01 补充决定：前端（`src/**`）将整体重写，因此不再修前端的设计性问题。**
已排查出的设计清单（D1 无单一数据源 / D2 `loadPersonalization` 是死代码 / D3 `KeepAlive` 被
`:key` 抵消 / D4 设置清单拉取后未消费 / D5 `homepage_mode` 有存无渲染 / D6 i18n 未接线 /
D7 `useUpdater`·`useSetup` 无界面入口 / D8 `App.vue` 职责过重 + 空 `provide` /
D9 `public/tray-menu.html` 是架构守卫盲区 / D10 `Personalization` 与 `PersonalizationSettings`
两份同形定义）**作为重写时的需求参考，不作为待办**；重写时优先解决 D1 与 D2/D3。
**功能性缺陷仍照常修**（接口契约、构建配置、死命令调用等）；后端不在重写范围。

**当前阶段（2026-10-24）**：前端重写已于 2026-10-02 完成，后端能力也已接线（见
`project_unwired_features` 记忆）。现在进入 **0.6.x 史诗级重构**：多房间、多窗口、
组件系统分离、插件市场、设置级联。范围与批次见 `docs/ARCHITECTURE.md`。

### 重构期间保持"跨层契约"不变（改了我需要同步改后端，改动前先告知）

| 契约 | 位置 | 为什么 |
|---|---|---|
| `PersonalizationSettings` 字段名 | 后端 `config/mod.rs` ↔ 前端 `lib/api/types.ts` | 字段名即 yml 的 key，改名等于让老用户配置失效 |
| `lib/persist.ts` 的 `KEYS` 字符串 | `src/lib/persist.ts` | 改名会让老用户 localStorage 变孤儿（表现为设置丢失） |
| 窗口效果取值集合 | `mica` / `acrylic` / `hud_window` / `none` | 后端 `effect::apply_effect_by_name` 按名称匹配 |
| 事件名与负载结构 | `app-log`、`download-progress`、`update-progress`、`p2p-event`、`tray-resize`、`deep-link` | 后端 emit 侧未变，前端改名会监听不到 |
| 更新清单格式与命令名 | `update/latest.json` ↔ `src/lib/api/update.ts` | 见下文"应用更新"章节 |

### 重构期间必须继续遵守的硬规则（与本次重构无关，属长期规范）

- `invoke(...)` 只允许出现在 `src/lib/api/**`，页面与组件必须经 api 层。
- 本地存储只经 `src/lib/persist.ts`，不得直接写 `localStorage` / `sessionStorage`。
- **提交时只 `git add` 自己改的文件，不要用 `git add -A`**：UI 重构期间仓库可能被多方同时编辑，
  一次 `git add -A` 会把别人正在写的文件卷进自己的提交（已发生过一次，需事后拆分提交）。

### 不要删除的东西（此条已于 2026-10-02 失效）

- ~~联机页 4 个组件（`components/connect/`）+ `lib/api/connect.ts` 作为素材保留~~
  → 重写时四个组件已删除；`lib/api/connect.ts` 被新的 `views/connect/*` 取代。
  当前联机 UI 在 `src/views/ConnectView.vue` 与 `src/views/connect/`。

### 接线状态（2026-10-02 已完成，勿再当待办）

原表列的五项（插件管理界面、联机、检查更新、玩家名、分区设置）**均已接线**。
以代码为准，缺口只剩：插件**安装器**后端、检测类/耦合类内置实现。

## 应用更新（2026-09-30 实现）

### 前置闸门：构建渠道（先看这个，再看下面）

自动更新**替换的是应用自身**，所以先得判断"这份二进制是什么来路"。
判定在 `src-tauri/src/build_channel.rs`，输入由 `build.rs` 从构建环境转发：

| 渠道 | 何时出现 | 能否自动更新 |
|---|---|---|
| `official` | `pnpm build:release` / `pnpm tauri build`（发布流程注入 `MC_LINK_BUILD_CHANNEL=official`） | ✅ 可以 |
| `dev` | debug 编译（含 `pnpm tauri dev`） | ❌ **连检查都不发起**（不打无意义的网络请求）；调试更新流程时用 `MC_LINK_UPDATE_OVERRIDE=1` 强制开启 |
| `self-built` | release 编译但没走发布流程（`cargo build --release`、`--no-release`、fork 自编译） | ❌ 只提示"官方有新版本" + 手动下载链接，**绝不替换文件** |

两条关键规则：

- **debug 优先于标记**：带 official 标记的 debug 构建仍视为开发构建，否则 `cargo build`
  时残留的环境变量就能把调试环境变成自更新目标。
- **自构建版本不认 `MC_LINK_UPDATE_OVERRIDE`**：那个开关只给开发构建用，
  因为自构建的 release 可能已经分发给别人，不能让一个环境变量绕过限制。

闸门有两处：`update/fetch.rs`（决定是否检查、是否给可安装资产）与 `update/install.rs`
（落地前二次确认，防绕过界面直接调用命令）。已实测四种组合（release±标记、debug±override）。

**CI 注意**：CI 若直接调用 `pnpm exec tauri build`（而非 `scripts/tauri-build.mjs`），
产物会被视为 `self-built` 而无法自动更新。

### 两种安装形态（这是本次更新的核心）

| 形态 | 判定 | 更新方式 |
|---|---|---|
| **便携版** | exe 同目录存在 `data/`、`portable.txt` 或 `portable` | 下载单个 exe，**直接替换自身**，随后重启 |
| **安装版** | 其余情况（数据在系统 app_data_dir） | 下载 NSIS 安装器并运行，装完由我们重新拉起应用 |

判定逻辑在 `src-tauri/src/datadir.rs::install_mode()`（与数据目录判定共用同一套约定）。
**不要把安装版包塞给便携版**：`install.rs` 会拒绝"形态与包类型不匹配"的组合，这是刻意的。

### 落地为什么必须由外部进程做

覆盖正在运行的 exe、或运行安装器替换本目录文件，都必须发生在**本进程退出之后**。
实现方式：生成一段 PowerShell，以 `-EncodedCommand`（UTF-16LE + Base64）交给隐藏窗口子进程，
它按 PID 等待本进程退出 → 执行替换/安装 → 重新拉起应用。用 `-EncodedCommand` 而非临时脚本文件，
是为了绕开"路径含中文时的代码页"问题。日志写在 `<data_dir>/Cache/Updates/install.log`。

### 更新清单（`<assets_server>/update/latest.json`）

多资产格式，**同一份清单同时服务两种发行方式**，客户端按 `platform` + `kind` 自选：

| 字段 | 说明 |
|---|---|
| `manifest_version` | 客户端只接受 ≤ 自身支持的版本（当前 1），更高即拒绝并提示手动下载 |
| `assets[].platform` | 形如 `windows-x86_64`，与 `assets::adapter::current_platform()` 一致 |
| `assets[].kind` | `installer` / `portable` / `portable-zip`（仅手动下载） |
| `assets[].sha256` | **必填**：更新包会被直接执行，缺失即拒绝自动安装 |
| `assets[].urls` | 留空时客户端按自身资源服务器地址推导 `update/<file>`，因此清单里不必写死域名 |

### 发布流程

```
pnpm build:release            # 自增版本 + tauri build + rename-build + make-update + sync-assets
pnpm tauri build --mandatory  # 同上，并把清单标记为强制更新
node scripts/make-update.mjs --platform windows-aarch64   # 其他架构，增量合并进同一份清单
```

- 清单与更新包由 `scripts/make-update.mjs` 生成到 `assets-server/Assets/update/`（不进 git），
  更新说明取仓库根目录可选的 `release-notes.md`。
- 资源服务器 `/update/*` 从 `Assets/update/` 读取（与 `POST /upload` 布局一致），并回退旧的 `Updates/` 目录。
- `update/` 与 `adapter/` 一样**不参与** `Assets/manifest.json` 的版本聚合，
  否则每次发版都会让所有客户端重下字体与图标。

### 更新签名密钥与发布前检查（2026-10-01）

- **旧的 `.tauri/updater.key` 已泄露**：2026-06-07 的 `9ee632d` 把它提交进了仓库，
  随仓库转移到了 StarBridge-Team，必须视为已公开。已作废并**轮换**：新密钥对在
  `.tauri/mc-link-signer.key`（`.gitignore` 覆盖 `.tauri/` 与 `*.key`，绝不入库），
  公钥写进 `tauri.conf.json` 的 `plugins.updater.pubkey`——此前是空字符串，
  意味着官方插件路径一直处于"哑的"状态（安装版实际走的是自研兜底）。
- 生成与同步：`pnpm signer:generate`（生成新密钥）/ `pnpm signer:sync`（只同步公钥）。
  **刻意不做成发版时自动生成**：公钥是编译进已发布客户端的，私钥丢失后若由脚本
  悄悄重新生成一对，老客户端会永久收不到更新，而发布日志看起来一切正常。
- 私钥来源由 `scripts/signer-env.mjs` 统一处理：CI secrets 优先，否则回填本地
  `.tauri/`（含 `.tauri/signer-password.txt`）。`tauri-build` 与 `make-update`
  共用同一份实现，避免"检查用 A 密钥、签名用 B 密钥"。
- **发布前检查**：公私钥不配对时**中断发布**——这类错误在运行时无法发现，
  只会表现为所有客户端「更新不了」；无密钥时告警并说明后果。
  CI 需配 `TAURI_SIGNING_PRIVATE_KEY` 与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` 两个 secret。

### 系统 API 的选型原则（2026-10-01 用户定）

**安装版优先 Tauri 官方插件，便携版优先成熟 crate**；官方没有就找成熟 crate，
目标是跨平台可维护。现状：

| 能力 | 现状 |
|---|---|
| 单实例 / 全局热键 / 打开外链 / 更新（安装版、Linux、macOS） | 官方 `tauri-plugin-*` |
| 更新（便携版） | 自研替换 exe（待评估换 `self-replace`——rustup 抽出的自替换库，跨平台） |
| 深链接登记 | 官方 `tauri-plugin-deep-link`，**按安装形态决定是否登记** |
| 窗口效果 | 官方 `WebviewWindow::set_effects`（内部即 `window-vibrancy`），支持运行时切换 |
| 托盘菜单定位 | 已改用 `TrayIconEvent` 自带的 `position` / `rect`，手写 `GetCursorPos` 已删除（跨平台、Flatpak 可用）；0.6.x 托盘改为 WebviewWindow 面板 |
| 隐藏文件 / 0600 权限 | 两处重复实现（`plugin/launcher.rs` 与 `plugin/registry.rs`），待抽公共 helper |

### 深链接与窗口效果的实现约定（2026-10-01）

- **深链接登记**：`deep_link::should_register_scheme()` 判定后调用官方
  `DeepLinkExt::register_all()`。规则：Linux 一律登记；Windows **仅便携版**登记；
  Windows 安装版与 macOS 交给安装包与系统。两个已修的坑：
  1. 自写注册项写成 `"<exe>" --deep-link "%1"`（两个参数）会被插件**丢弃**——
     插件在 `init()` 里要求"命令行恰好一个 URL 参数"（插件 `lib.rs:81`）；
  2. 无条件登记会让安装版与安装器打架，卸载或移动目录后残留指向失效路径的协议项。
- **窗口效果**：`effect::effects_for()` 是"效果名 → 官方参数"的唯一映射处，
  取值集合 `mica` / `acrylic` / `hud_window` / `none` 是**持久化契约**，不可改名；
  未知取值一律**清空**（否则旧材质残留），有单测锁定。
  保留唯一一处 `set_immersive_dark_mode` FFI：Tauri 没有等价 API，
  而 Mica/Acrylic 的明暗由 `DWMWA_USE_IMMERSIVE_DARK_MODE` 决定。
  **macOS 注意**：官方 `set_effects(None)` 在 macOS 上是 no-op（清空分支只对 Windows 生效），
  故补了 macOS-only 依赖 `window-vibrancy` 做真正的移除；该分支只能在 macOS 上编译验证。
- **自定义命令不受 capability 限制**（tauri-2.11 `webview/mod.rs:1819`：
  "we only check ACL on plugin commands or if the app defined its ACL manifest"），
  因此 `tray-menu` 窗口不列入 capability 也能调用应用命令。

### 前端契约

- `src/lib/api/update.ts`：`checkUpdate` / `downloadUpdate` / `installUpdate` /
  `clearUpdateCache` / `getRuntimeInfo`（原 `getInstallMode` 已改名，命令为 `get_runtime_info_command`）
- `src/composables/useUpdater.ts`：`check()` → `download()`（可选，带进度）→ `install()`；
  判断依据是 `updateAllowed`（渠道是否允许）与 `canAutoInstall`（渠道 + 是否有对应包），
  不允许时显示 `blockedMessage`，并引导用户走 `manualUrl`
- 进度事件 `update-progress`，负载 `{ downloaded, total }`（`total` 为 0 表示长度未知）
- `install()` 成功后应用会在约 0.6 秒内退出：**先给用户提示再调用**
- `check()` 返回的 `build_channel` / `update_allowed` 与 `RuntimeInfo` 里的字段同义，
  界面应据此区分"已是最新版本"与"当前构建不参与自动更新"这两种情况

### 两条落地路径（2026-09-30 起）

| 场景 | 谁落地 | 读哪份清单 |
|---|---|---|
| Windows **便携版** | **自研**（`update/install.rs`：替换 exe + 外部进程重启） | `latest.json` |
| Windows **安装版** | **官方插件**（`tauri-plugin-updater`，NSIS passive），失败回退自研 | `tauri.json` |
| **Linux** | **官方插件**（仅 AppImage 支持自动安装；deb/rpm 不支持） | `tauri.json` |
| **macOS** | **官方插件**（`.app.tar.gz`） | `tauri.json` |

官方插件只能处理 NSIS/MSI/AppImage/`.app.tar.gz`，对"exe 同目录即全部"的便携形态无能为力，
因此便携版必须留在自研路径。反过来，插件需要**签名公钥**才能用。

**`pubkey` 就是插件路径的开关**：`tauri.conf.json` 的 `plugins.updater.pubkey` 为空（或仍是
`REPLACE_ME` 占位符）时不注册插件、整条插件路径不可用，安装版自动回退到自研的安装器拉起。
因此**没配密钥也不会出现"更新不了"**。

### 启用官方插件需要做三件事（2026-10-01 已配置，下面是当初的步骤留档）

```powershell
# 1. 生成密钥对（私钥务必妥善保管：丢了以后已安装的用户再也收不到更新）
#    私钥必须放在仓库之外。项目内曾有 .tauri/updater.key，已从索引移除并加入 .gitignore。
pnpm exec tauri signer generate -w $env:USERPROFILE\.tauri\mclink.key
# 2. 把输出的公钥内容（不是路径）填进 src-tauri/tauri.conf.json 的 plugins.updater.pubkey
# 3. 发布时提供私钥，脚本会自动签名并生成 tauri.json
$env:TAURI_SIGNING_PRIVATE_KEY_PATH = "$env:USERPROFILE\.tauri\mclink.key"
pnpm build:release
```

> **安全：历史提交里的私钥必须轮换。**
> `.tauri/updater.key`（加密的 minisign 私钥）与 `.pub` 在提交 `9ee632d` 中被跟踪，
> 此后一直在版本历史里。把它从索引移除**不会**从历史中删除，因此这份密钥要视为已泄露。
> 轮换成本为零：此前从未发布过使用该密钥的更新（插件路径是 2026-09-30 才接入的），
> 没有任何已安装版本依赖它。生成新密钥后把新公钥填进 `plugins.updater.pubkey` 即可。
>
> 另注：`分析.md` 曾把 `.tauri/` 列为"Tauri 更新密钥"目录，正是这种做法的源头；
> 该文件已于 2026-10-24 删除（内容停留在 v0.4.0，与现状完全不符）。

注意 Tauri CLI 区分两个变量：`TAURI_SIGNING_PRIVATE_KEY_PATH` 收**路径**、
`TAURI_SIGNING_PRIVATE_KEY` 收**内容**。`make-update.mjs` 两种写法都接受
（把路径写进 `_KEY` 会自动纠正）。

CI 里必须用**环境变量**提供私钥（`.env` 文件无效），并保持私钥在 secret 中。

### 清单与产物的生成（`scripts/make-update.mjs`）

- `latest.json`：我们的清单，**版本判定始终以它为准**（含 `mandatory`、`manual_url` 等）。
- `tauri.json`：官方插件的清单（`platforms` + minisign 签名），只负责告诉插件"下载地址 + 签名"。
  没有签名私钥时**不生成**——签名校验不可关闭，生成一份通不过校验的清单只会让人误以为配好了。
- Linux/macOS 产物（`.AppImage` / `.app.tar.gz`）只在对应平台构建时才存在，脚本会自动发现。
- 平台键差异：我们用 `macos-*`，插件要求 `darwin-*`，脚本里做转换。

### 已知取舍与限制

- **Linux 的 deb/rpm 不支持自动更新**（官方插件只认 AppImage），macOS 需要签名与 Gatekeeper。
  这两类用户只能手动下载。
- 便携版更新包用的是**未压缩的 exe**（当前约 17MB），而便携整包 zip 只有约 7MB。
  换成 zip 需要引入解压依赖且要处理多文件覆盖，当前按"简单可靠"取舍（用户已确认先不管）。
- **旧包会按版本回收**（客户端 + 服务端都做，见下节）；服务端保留最新两个版本。
- 接入插件时 `wry` 被动升级 `0.55 → 0.57`（插件的传递依赖），已通过 `cargo build` 验证。

### 更新相关缓存的回收（2026-09-30）

三层，策略**刻意不同**：

| 位置 | 策略 | 为什么 |
|---|---|---|
| 客户端 `Cache/Updates/` | 启动时删除**版本 ≤ 当前应用版本**的包与 `.tmp` 残留；认不出的文件名一律保留 | 装过的包已经用完；比当前版本新的包要留着（用户可能选了"稍后安装"） |
| 本地 `assets-server/Assets/update/` | `make-update` 只保留**本次版本**（含其他架构） | 本地是上传源，留旧包只会每次重复上传；但同版本的其他架构必须保留，否则清单会指向缺失文件 |
| 远端服务器 `Assets/update/` | `sync-assets` 上传后回收，保留**最新两个版本** | 远端是分发点，留一个旧版本作缓冲，避免正在下载旧版的客户端中断 |

服务端为此新增两个端点：`GET /update/list`（列出文件名）与
`POST /delete?path=<相对路径>&token=`（与上传同样是 token 保护 + 防路径穿越）。
在此之前服务器**只有上传没有任何删除能力**，旧版本包（每版约 30MB）会永久堆积。

- 客户端入口：`update::download::prune_cache`（由 `update::cleanup_leftovers` 在启动时调用，有单测）
- 远端入口：`scripts/sync-assets.mjs` 的 `pruneRemoteUpdates`

### 下载链路：分片并行 + 断点续传（2026-09-30）

**只有一个实现**：`src-tauri/src/downloader/verified.rs`。适配器包与更新包都走它
（此前"适配器走流式、更新走另一个分片下载器"的两套实现已合并，避免校验约束漂移）。

- **为什么自己实现而不是用库**：crates.io 上**不存在**"多连接并行 + 断点续传"的成熟通用下载库——
  同类需求要么调用外部 `aria2c`/`axel` 二进制，要么用 `reqwest` + `tokio` 自行调度
  （名字里带 download 的 crate 基本都是别的用途）。因此传输交给 `reqwest`、
  并发与超时交给 `tokio`，只有分片划分、续传记账与校验是本仓库的代码。
- **前提是服务端支持 Range**：客户端先发 `GET` + `Range: bytes=0-0`，**拿到 206 才启用分片**；
  否则自动退化为单流下载（功能不受影响，只是没有并行与续传）。
  `GET` 而非 `HEAD`：206 才是范围请求真正被支持的证据。
- **服务端实现**在 `assets-server/src/server.rs::serve_abs`：解析 `Range` 返回 206 + `Content-Range`，
  越界返回 416，多段与非法头按 RFC 忽略（回退整体响应）。`tiny_http` **不会**自己处理 Range，必须手写。
- **必须关掉 tiny_http 的 chunked 阈值**（`with_chunked_threshold(usize::MAX)`）：默认超过 32KB
  就改用 chunked，响应里便没有 `Content-Length`，客户端探测不到文件大小，
  分片与续传就永远启用不了。这一条是实测 curl 时发现的，容易漏。
- 阈值：分片 4 MiB、并行 4 片、小于 8 MiB 不分片；**空闲超时 30 秒**（不是整体超时，
  大分片在慢速链路上不该被整体判死）。
- **续传的安全边界**：`.progress` 记录期望的 SHA256 与总长度，不一致即整份作废
  （防止把上一个版本的字节混进新包）；拼装完成后仍整体校验一次，不过即删除临时文件并报错
  （fail-closed，不会把半个文件当成好消息返回）。
- 测试：`verified.rs` 内置一个支持 Range 的最小测试服务器，集成测试分别断言
  "并发峰值 ≥ 2"、"续传实际传输量 < 总长"、"不支持 Range 时并发为 1"、
  "哈希不符不留残留文件"、"已校验文件零请求"。

## 首次启动引导（OOBE）与国际化（2026-09-30 实现）

### 现状（2026-10-02 更新：界面已实现）

- 后端与前后端契约就绪；界面在 `src/components/oobe/OobeOverlay.vue`，由 `App.vue` 按
  `useSetup().needsOobe` 挂载。三步（语言与地区 → EULA → 首个游戏）由后端 `steps` 推导。
- 0.6.x 要"重构首次启动引导，加速下载与启动"，但**不要**改三步的推导方式。

### 存储

`Setting/setup.yml`（经 `crate::persist` 原子写入与损坏隔离，写操作走 `mgr` 的写锁）：

```yaml
completed: true      # 是否已完成首次引导
language: zh-CN      # 用户的选择；空表示"还没选"
region: CN           # 同上
```

**「用户的选择」与「系统检测值」是两件事**：文件里只存用户的选择，字段为空时由系统语言推导预选值
（Windows 读注册表 `Control Panel\International\LocaleName`，其它平台读 `LANG`/`LC_ALL`）。
这样系统语言变化不会悄悄覆盖用户已经做出的选择。若存储值已不再受支持（例如将来下掉某种语言），
生效值会回退到检测值，避免界面拿到一个没有翻译的语言标识。

### 命令（可选清单**以后端为准**，界面不要硬编码）

| 命令 | 语义 |
|---|---|
| `get_setup_state_command` | 是否已完成 + 生效/检测到的语言与地区 + 可选清单 |
| `complete_setup_command(language, region)` | 完成引导（置 `completed=true`）；非法值直接报错且不写入半个选择 |
| `update_setup_command(language, region)` | 引导之后改语言/地区，**不动** `completed` |
| `reset_setup_command()` | 重置引导，下次启动重新走一遍（调引导界面时常用） |

### 前端

- `src/i18n/index.ts`：vue-i18n 实例 + `setLocale()` / `initI18n()`（挂载前读取，带 1.5 秒超时兜底）
- `src/i18n/locales/{zh-CN,en-US}.ts`：按域分组的文案（`app` / `common` / `oobe` / `settings` / `region`）
- `src/lib/api/setup.ts` + `src/composables/useSetup.ts`
- `src/main.ts`：先 `initI18n()` 再 `mount()`，避免"先按浏览器语言渲染一帧再切换"的文案闪动
- `useSetup` 的 `completed` 初值为 `true`：读不到状态时进正常界面，
  不把用户困在一个"存不下去"的引导页里（那样应用会完全不可用）

### OOBE 三步与 EULA 由后端裁决（2026-10-01 实现）

**步骤由状态推导，不存"当前第几步"**：`get_setup_state_command` 返回
`steps: {language, eula, game}`，界面据此决定从哪一步继续；每步可独立保存、中断可续。

| 命令 | 作用 |
|---|---|
| `legal_fetch_command(language)` | 拉条款清单与正文，返回 `{eula, attachments, accepted, needs_consent, fallback_url, error}` |
| `accept_eula_command(language)` | **后端自己取正文、自己算 sha256、自己生成时间戳**再落盘；前端伪造不了"同意的是哪一版" |
| `set_first_game_command(game_id)` | 校验 id 合法后写入 `setup.yml` 的 `game` |
| `game_recommend_command(game_id)` | 复用路由引擎，一次返回适配/检测/耦合三类推荐（含候选与理由） |
| `complete_setup_command(language, region)` | **闸门**：语言 + 已同意 EULA + 已选游戏，缺一即报错且不写 `completed` |

**拉不到条款时（用户定的行为）**：不报错、也不允许跳过——返回 `fallback_url`
（`legal::EULA_FALLBACK_URL`，编译期常量）与 `error`，界面只提示「请同意软件最终许可协议（EULA）」
并给出官网链接。此路径下产生的同意记录如实标注 `version/sha256 = unfetched`，不假装知道正文内容。

另外两条决定：开发构建（`debug_assertions && !test`）跳过引导并视为已同意；
条款版本变化时**只在 OOBE 内强制重同意**（看 `needs_consent`），日常启动仅提示；
`reset_setup_command` 连同意记录与游戏选择一起清。

条款文本放在资源服务器（`/legal/manifest.json` + `/legal/<file>`，由 `sync-assets` 的
`prepareLegal` 生成，含 GPLv3 全文）；`legal/EULA-*.md` 目前是**占位稿**，带
`PLACEHOLDER-NOT-FOR-RELEASE` 标记会被拒绝上传——这正是客户端"拉不到"分支的触发条件。

### 第三方许可声明是生成的，不要手写（2026-10-02）

`pnpm licenses` 生成 `legal/THIRD-PARTY.md`（含**内嵌的许可证全文**）与 `legal/third-party.json`；
`pnpm licenses:check` 只比对是否与当前依赖一致，**CI 里是阻塞步骤**。

- 收集范围：Rust 走 `cargo metadata`（含传递依赖）；前端**遍历 `node_modules/.pnpm` 实际安装树**
  （只看 `package.json` 直接依赖会漏掉被 Vite 打进产物的传递依赖）。
- **手工登记在 `scripts/gen-licenses.mjs` 的 `MANUAL` 里**：那些"下载来直接分发、不在任何依赖清单里"
  的第三方件——目前是 Terracotta（陶瓦）。**漏掉这一类的后果最重**，因为 AGPL/GPL 的义务正是冲着
  分发二进制来的，而它们不会出现在任何包管理器清单里。
- 许可证正文放 `legal/licenses/<SPDX>.txt`（`-only` / `-or-later` 后缀会被归一到同一份文本），
  缺哪份脚本会直接列出来。
- 输出**不含时间戳**，因此同样的依赖树产出逐字节相同的文件——不会每跑一次就产生无意义的 diff；
  依赖变化时跑一次 `pnpm licenses` 即可，无需手改。

**已核实的许可证结论（2026-10-02）**：Rust 依赖树无 GPL/AGPL/LGPL，仅有 MPL-2.0（与 GPLv3 兼容）
与常见宽松许可；前端 23 个直接依赖为 MIT/Apache/ISC 加一个 OFL-1.1（`@fontsource/poppins`）。
**Terracotta 是 AGPL-3.0-or-later**，但其 README 给了例外：以未经修改的二进制整包分发、
或不链接地通过其进程间接口调用（并在界面明显处标注其版权），不会让本程序被 AGPL 覆盖。
WGP Core（AGPL）同理——**必须保持"独立程序"边界，不得直接链接进主二进制**，否则整体要么转 AGPL。

### 插件清单的三个筛选维度（2026-10-01 实现）

`platforms` / `methods`（`bundled`|`p2p`|`relay`|`port-mapping`）/ `tags`（开发者自定义，不设白名单）。
**未知取值一律丢弃并留痕，绝不让插件加载失败**（写错一个词不该让插件变砖）；`tags` 只做
去重 / 截长 24 / 限量 12，允许中文。

`plugin_list` 支持 `query/kinds/methods/platforms/tags/gameId/enabledOnly`，返回里带 `facets`
（每个维度的计数以**其它**维度筛选结果为分母，避免用户组合出空结果）与 `currentPlatform`；
`game_list` 支持 `query/methods`，游戏的 `methods` 由插件声明派生，同一事实只写一处。

### 新增语言的步骤（三处同改，漏一处就会出现"能选但没翻译"）

1. `src-tauri/src/setup.rs` 的 `SUPPORTED_LANGUAGES`
2. `src/i18n/locales/` 下新增同名文案文件
3. `src/i18n/index.ts` 里注册该语言

地区清单同理只在 `setup.rs` 的 `SUPPORTED_REGIONS` 维护（含显式的 `OTHER`，避免用户所在国家
不在列表里就无路可选）；显示名放在 locale 文件的 `region.*`，取不到的名称由界面回退成原始代码，
因此后端加地区不会让界面崩。

## 持久化约定（2026-09-30 起强制执行）

### 唯一入口

| 层 | 唯一入口 | 谁负责 |
|---|---|---|
| Rust 用户数据 | `src-tauri/src/persist.rs` | 原子写入（tmp+rename）、损坏隔离（改名为 `.corrupt-<时间戳>` 而非覆盖）、失败打印原因 |
| 前端本地存储 | `src/lib/persist.ts` | `KEYS` 集中登记 key；`local` / `session` 命名空间；失败 `console.warn` |

### 禁止事项

- **禁止**在 Rust 侧用 `std::fs::write` 直接写用户数据（Setting/*.yml、Adapter/*.json、
  Plugins/registry.json、插件密钥都必须走 `crate::persist`）。`Assets/` 是可重新下载的
  缓存，仍走 `clear_cache` 语义，不受此约束。
- **禁止**在前端直接使用 `localStorage` / `sessionStorage`，一律经 `lib/persist.ts`。
- **禁止**"解析失败就用默认值覆盖原文件"——必须隔离备份后重建，并打印日志。
  这条是"软件回到全新状态"的已知成因之一。
- **禁止**改动 `KEYS` 里的 key 字符串。改名会让老用户的 localStorage 数据变孤儿
  （表现为设置丢失）；确需改名必须先写迁移。

### 为什么

用户报告过"退出时改动没保存、重启后回到全新状态"。排查确认：个性化保存链路本身正常，
真正的风险来自 ① 多处直接 `std::fs::write` + 静默覆盖（损坏即整体清空且无法取证）、
② 前端存储封装写好却没人用、失败被静默吞掉、`player_name` 甚至只读不写。

### 已知的"未接线"项（2026-10-02 已全部解决）

- ~~玩家名（`KEYS.playerName`）没有写入入口~~ → 通用设置页已有入口，经 `save_setting` 落盘。
- ~~`save_setting` 命令无调用者~~ → 服务端下发的"更多设置"分区已接线（`SettingMeta` + `save_setting`）。
- 仍未解决的只有：插件安装器缺后端、检测/耦合类无内置实现。

## 认证方案（2026-11-22 更新）

### 现状：只有「账号中心客户端」，没有认证服务端

- 本仓库**不含任何认证服务**：v0.4.0 的 `central-server/`（Token / OAuth 实现）
  已整体移除，历史实现只保留在 `legacy-auth-central-v0.4.0` tag 供查阅，不再维护。
- 客户端已接入**棱镜 Prism 账号中心**（`https://account-mclink.cc.cd`，
  根路径 `implementationName = Prism-Auth`）作为账号入口：OAuth 公开客户端
  `friend-site`，授权页 `GET /oauth/authorize`，用户信息
  `GET /api/oauth/userinfo?access_token=…`。
- 回调只能走**回环 HTTP**：账号中心只接受 `http(s)://` 开头的回调地址，
  `mclink://` 这类自定义协议会被 400 拒掉。因此按 RFC 8252 在 `127.0.0.1`
  的临时端口上收一次回调；`state` 每次随机，回调里对不上就丢弃。
- 会话落在 `Setting/account-auth.yml`，`domain/account/auth.rs` 是唯一读写方：
  `token` 明文落盘（Unix 收紧为 `0600`），**不出后端**——前端只拿 `AccountSession`
  视图。登录/退出广播 `mclink://account/session`，各窗口据此刷新投影。
- 与离线身份**分开**：`Setting/account.yml` 的 `player_name` 与离线 UUID 不受登录影响；
  登录也不会自动改玩家名（改名等于换身份，必须由用户显式保存）。

### 边界

- **不要自建认证服务**，也不要在客户端另做一套 Token 校验或会话存储：
  账号能力的唯一入口是账号中心（将来若接 OpenXigoID，同样按"外部 IdP + 客户端"处理）。
- 令牌目前只支撑「登录 + 显示账号信息」，尚未接皮肤 / 外置登录等在线能力。
  新增用途时把请求放在 Rust 侧，令牌不随 IPC 下发前端。

## 易被误删的非认证内容

- `Setting/account.yml` 的字段是 `player_name`（玩家显示名），**与认证无关**
  （在线会话在 `Setting/account-auth.yml`）。
- `Setting/connector.yml` 是 MC 局域网扫描配置（`default_port`、`lan_scan_enabled`），**与 WGP 无关**。
- `deep_link`（`mclink://` 协议）是通用 URL 分发机制，非认证专用，保留待用。
- `uapi-sdk-rust` 用于 `get_ip_info`（网络 IP 归属查询），非认证依赖，保留。

## 历史决策（已作废，仅作溯源）

_以下内容记录于 2026-06-11，其描述的 Token / OAuth 认证架构已随认证实现一并移除，不再适用。_

- 管理面板只保留 Token 登录、移除 OAuth 登录入口。
- 客户端通过独立页面获取 token，方式为：`@qq.com` 邮箱登录，或 OAuth 单点登录
  （GitHub、Microsoft、LittleSkin、MSL 用户中心）。
- 客户端将 token 交给中央服务器，由中央服务器调用账号 API 验证 token 有效性。
- 当时状态：`oauth.rs`、`session.rs` 已实现；管理面板同时支持 Token 与 OAuth，待重构。
