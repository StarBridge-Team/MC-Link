#!/usr/bin/env node
/**
 * 架构守卫：把"口头约定"变成 CI 里跑得起来的检查。
 *
 * 为什么需要它：本项目长期由 AI 辅助开发，约定写在文档里没人执行，
 * 于是反复出现"新代码绕过了封装层"这类退化（例如页面直接调 `invoke`、
 * 组件里直接写 `localStorage`）。文档靠自觉，脚本不靠。
 *
 * 规则分两级：
 * - **error**：明确违反分层约定，直接让 CI 失败；
 * - **warn**：需要人工判断的（文件过大、TODO 堆积），打印出来但不拦 CI。
 *
 * 用法：node scripts/check-arch.mjs
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, extname } from "node:path";
import { fileURLToPath } from "node:url";
import { dirname } from "node:path";

const __dirname = dirname(fileURLToPath(import.meta.url));
const ROOT = join(__dirname, "..");

/** 单文件行数上限（超限只警告：拆分是重构工作，不该一次提交里顺手做）。 */
const MAX_LINES_FRONTEND = 400;
const MAX_LINES_BACKEND = 500;

/** 跳过这些目录（构建产物、依赖、版本控制）。 */
const SKIP_DIRS = new Set([
  "node_modules",
  "target",
  "dist",
  ".git",
  ".tauri",
  "Assets",
  "Pages",
  "SettingMeta",
]);

const SOURCE_EXT = new Set([".ts", ".vue", ".rs", ".mjs", ".js", ".tsx"]);

const errors = [];
const warnings = [];

function walk(dir, out = []) {
  for (const entry of readdirSync(dir)) {
    if (SKIP_DIRS.has(entry)) continue;
    const full = join(dir, entry);
    const stat = statSync(full);
    if (stat.isDirectory()) {
      walk(full, out);
    } else if (SOURCE_EXT.has(extname(entry))) {
      out.push(full);
    }
  }
  return out;
}

/** 相对仓库根、用正斜杠表示（跨平台一致的输出）。 */
function rel(full) {
  return relative(ROOT, full).split("\\").join("/");
}

const files = walk(ROOT);

// ------------------------------------------------------------------
// error：分层约定
// ------------------------------------------------------------------

for (const file of files) {
  const path = rel(file);
  const text = readFileSync(file, "utf8");
  const lines = text.split("\n");

  // 1) IPC 只允许出现在 api 层：其它地方直接 invoke 会在命令改名时被漏掉
  //
  // 覆盖 `invoke(` / `invoke<` 之外的两种常见绕过写法：
  //   - `window.__TAURI__.invoke(...)`（`withGlobalTauri` 打开时）
  //   - `import { invoke as ipc }` 这类别名解构
  // 规则宁可宽一点：这道守卫的价值在于拦住"顺手直连"，而不是拦住刻意规避。
  // 合规出口：历史的 `src/lib/api/**`，以及 0.6.x 起的 `src/ipc/client.ts`。
  const isIpcOutlet = (p) => p.startsWith("src/lib/api/") || p === "src/ipc/client.ts";
  if (path.startsWith("src/") && !isIpcOutlet(path)) {
    const invokeCall = /\binvoke\s*[(<]/;
    const tauriGlobal = /__TAURI__/;
    lines.forEach((line, index) => {
      const trimmed = line.trimStart();
      if (trimmed.startsWith("*") || trimmed.startsWith("//")) return;
      if (invokeCall.test(line) || tauriGlobal.test(line)) {
        errors.push(
          `${path}:${index + 1} 出现 invoke(...)：IPC 只能写在 src/lib/api/** 或 src/ipc/client.ts`,
        );
      }
    });
  }

  // 2) 本地存储只允许经 src/lib/persist.ts：直接写会让 key 散落且失败被静默吞掉
  if (path.startsWith("src/") && path !== "src/lib/persist.ts") {
    lines.forEach((line, index) => {
      if (/\b(localStorage|sessionStorage)\s*\./.test(line) && !line.trimStart().startsWith("*")) {
        errors.push(
          `${path}:${index + 1} 直接访问 ${line.includes("sessionStorage") ? "sessionStorage" : "localStorage"}：请改用 src/lib/persist.ts`,
        );
      }
    });
  }
}

// 3) Rust 新模块的日志只能走 tracing / stderr，禁止 stdout 直写：
//    Node Host 的 stdout 是 JSON-RPC 协议帧，把日志混进去会让对端解析失败。
//    只约束本次新增的地基模块；既有模块的 eprintln 迁移是独立批次。
const NO_DIRECT_LOG_DIRS = [
  "src-tauri/src/portable/",
  "src-tauri/src/logging/",
  "src-tauri/src/bootstrap/",
  "src-tauri/src/node_host/",
];
for (const file of files) {
  const path = rel(file);
  if (!NO_DIRECT_LOG_DIRS.some((prefix) => path.startsWith(prefix))) continue;
  // 测试文件不拦：它们本来就要把 `[skip]` 之类的提示打到控制台
  if (/(^|\/)(tests?|__tests__)\//.test(path) || /tests?\.(rs|ts)$/.test(path)) continue;
  const lines = readFileSync(file, "utf8").split("\n");
  const testStart = testRegionStart(lines);
  lines.forEach((line, index) => {
    if (index >= testStart) return;
    const trimmed = line.trimStart();
    if (trimmed.startsWith("*") || trimmed.startsWith("//")) return;
    if (/\b(?:println|eprintln|print|eprint)!\s*\(/.test(line)) {
      errors.push(
        `${path}:${index + 1} 直接使用 print 宏：新模块请用 tracing（stderr）或 writeln!(stderr)`,
      );
    }
  });
}

// 4) 数据根目录只有一个来源：`portable::RootLayout`。
//    CLAUDE.md §8.7：不得在新代码里自行 `join("Plugins")` / `join("Runtime")`。
//    同一个名字在两个地方拼错一次，两个子系统就会看到不同的目录，而且只在
//    "插件装了但列表是空的"这种症状里体现出来。
const LAYOUT_SOURCE = "src-tauri/src/portable/layout.rs";
const isTestPath = (p) =>
  /(^|\/)(tests?|__tests__)\//.test(p) || /tests?\.(rs|ts)$/.test(p);

/**
 * 内联测试模块的起始行号。
 *
 * 约定：文件末尾的 `#[cfg(test)]` 之后全部按测试处理。用例里当然会自己拼
 * `join("Plugins")` 造临时目录，那是测试夹具，不是第二个目录来源。
 */
function testRegionStart(lines) {
  const idx = lines.findIndex((line) => line.trimStart().startsWith("#[cfg(test)]"));
  return idx === -1 ? lines.length : idx;
}

const ROOT_JOIN = /join\(\s*"(Plugins|PluginData|Runtime|Logs)"/;
for (const file of files) {
  const path = rel(file);
  if (!path.startsWith("src-tauri/src/") || path === LAYOUT_SOURCE) continue;
  if (isTestPath(path)) continue;
  const lines = readFileSync(file, "utf8").split("\n");
  const testStart = testRegionStart(lines);
  lines.forEach((line, index) => {
    if (index >= testStart) return;
    const trimmed = line.trimStart();
    if (trimmed.startsWith("*") || trimmed.startsWith("//")) return;
    if (ROOT_JOIN.test(line)) {
      errors.push(
        `${path}:${index + 1} 自行拼接数据根目录：请用 portable::RootLayout（唯一来源）`,
      );
    }
  });
}

// 5) 已删除的 Bun 轨道不得复活（B14）。
//
//    这条守卫的价值不在"现在有没有"，而在于半年后有人照着旧文档（或旧 SDK）
//    把 `Runtime/bun.exe`、`plugin_runtime_install` 又加回来：那时不会有人记得
//    为什么删掉它。允许注释里提到它（用于解释历史），只拦代码行。
const BUN_RESIDUE =
  /\b(RuntimeEngine::Bun|BUN_PINNED_VERSION|MC_LINK_BUN|plugin_runtime_install|plugin_runtime_status|bun_file_name)\b/;
for (const file of files) {
  const path = rel(file);
  if (!(path.startsWith("src-tauri/src/") || path.startsWith("src/"))) continue;
  if (isTestPath(path)) continue;
  const lines = readFileSync(file, "utf8").split("\n");
  const testStart = testRegionStart(lines);
  lines.forEach((line, index) => {
    if (index >= testStart) return;
    const trimmed = line.trimStart();
    if (trimmed.startsWith("*") || trimmed.startsWith("//")) return;
    if (BUN_RESIDUE.test(line)) {
      errors.push(
        `${path}:${index + 1} 出现已删除的 Bun 轨道符号：Node 插件只走 Node Host（见 docs/plugin-gateway-reload.md §10）`,
      );
    }
  });
}

// ------------------------------------------------------------------
// warn：文件体积与待办
// ------------------------------------------------------------------

let todoCount = 0;
const oversized = [];

for (const file of files) {
  const path = rel(file);
  const text = readFileSync(file, "utf8");
  const lineCount = text.split("\n").length;

  todoCount += (text.match(/\b(TODO|FIXME|HACK)\b/g) ?? []).length;

  // 只对"实现代码"做体积检查：测试文件天然长
  const isTest = /(^|\/)(tests?|__tests__)\//.test(path) || /tests?\.(rs|ts)$/.test(path);
  if (isTest) continue;

  const limit = path.startsWith("src/") ? MAX_LINES_FRONTEND : MAX_LINES_BACKEND;
  if (lineCount > limit) {
    oversized.push({ path, lineCount, limit });
  }
}

if (oversized.length > 0) {
  oversized.sort((a, b) => b.lineCount - a.lineCount);
  warnings.push(
    `有 ${oversized.length} 个文件超过行数上限（前端 ${MAX_LINES_FRONTEND} / 后端 ${MAX_LINES_BACKEND}）：`,
  );
  for (const item of oversized) {
    warnings.push(`    ${item.lineCount} 行  ${item.path}（上限 ${item.limit}）`);
  }
}

if (todoCount > 0) {
  warnings.push(`代码里存在 ${todoCount} 处 TODO/FIXME/HACK`);
}

// ------------------------------------------------------------------
// 输出
// ------------------------------------------------------------------

console.log("架构守卫检查");
console.log(`  扫描 ${files.length} 个源文件`);

for (const warning of warnings) {
  console.log(`[warn] ${warning}`);
}

if (errors.length === 0) {
  console.log("[ok] 分层约定未被违反");
  process.exit(0);
}

console.error("");
console.error(`[error] 发现 ${errors.length} 处违反分层约定的写法：`);
for (const error of errors) {
  console.error(`    ${error}`);
}
console.error("");
console.error("说明：这些规则是为了防止新代码绕过封装层，详见 project_memory.md 的约定章节。");
process.exit(1);
