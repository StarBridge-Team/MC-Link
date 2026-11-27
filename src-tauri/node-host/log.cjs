// 结构化日志：pino 的 JSON 行格式，零依赖。
//
// 为什么不用 `pino` 依赖：Host 是 Tauri resource 里的单文件脚本，运行时没有
// `node_modules`；为一个日志门面引入打包链路（esbuild + 依赖树）不划算。
// 输出形状与 pino 一致（`level` 数字、`time`、`pid`、`msg`），Rust 侧按 JSON
// 行读取即可，后续要换真 pino 不需要改读取端。
//
// **只写 stderr**：stdout 是协议帧，任何日志混进去都会让 Rust 解析失败。

"use strict";

const LEVELS = {
  trace: 10,
  debug: 20,
  info: 30,
  warn: 40,
  error: 50,
  fatal: 60,
};

function emit(level, bindings, message, extra) {
  if (typeof message === "object" && message !== null && extra === undefined) {
    extra = message;
    message = undefined;
  }
  const line = {
    level: LEVELS[level] ?? 30,
    time: Date.now(),
    pid: process.pid,
    ...bindings,
  };
  if (message !== undefined) line.msg = String(message);
  if (extra && typeof extra === "object") Object.assign(line, extra);
  try {
    process.stderr.write(`${JSON.stringify(line)}\n`);
  } catch {
    // 日志失败不能反过来把 Host 弄崩。
  }
}

function createLogger(name, bindings = {}) {
  const base = { host: name, ...bindings };
  const logger = {
    child(extra) {
      return createLogger(name, { ...bindings, ...extra });
    },
    trace: (message, extra) => emit("trace", base, message, extra),
    debug: (message, extra) => emit("debug", base, message, extra),
    info: (message, extra) => emit("info", base, message, extra),
    warn: (message, extra) => emit("warn", base, message, extra),
    error: (message, extra) => emit("error", base, message, extra),
    fatal: (message, extra) => emit("fatal", base, message, extra),
  };
  return logger;
}

module.exports = { createLogger, LEVELS };