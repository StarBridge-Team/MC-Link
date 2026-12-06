// Node Host 的插件 worker：每个插件一个 fork，加载 CJS 入口并分发调用。
//
// 生命周期：PENDING → ACTIVE → DISPOSED。`apply(ctx, config)` 返回的清理函数
// 在 stop / 崩溃 / 超时时被调用；所有注册都必须是可逆 effect（协议文档 §5.2）。
//
// 与旧 WS 轨道的区别：没有 WebSocket、没有 PSK。worker 只跟 Host 通过 fork IPC
// 说话；权限与信任由 Host/Rust 决定，这里的沙箱钩子只是代理层。

"use strict";

const path = require("node:path");
const { install } = require("./sandbox.cjs");

const MAX_TIMER = 2 ** 31 - 1;

let descriptor = null;
let active = false;
let shuttingDown = false;

/** 带错误码的插件异常；Host 会原样放进 `{code,message,data}`。 */
class PluginError extends Error {
  constructor(code, message, data) {
    super(message);
    this.name = "PluginError";
    this.code = code;
    this.data = data;
  }
}

const handlers = new Map();
const peerHandlers = new Map();
const contextHandlers = [];
const shutdownHandlers = [];
const eventHandlers = new Map();
const peerEventHandlers = [];

let context = { role: "idle", game: null, room: null, peers: [] };
const cleanups = [];

const pendingRust = new Map();
let seq = 0;

function send(message) {
  if (!process.connected) return false;
  try {
    process.send(message);
    return true;
  } catch {
    return false;
  }
}

function log(level, message, data) {
  send({ kind: "log", level, message: String(message), data: data || {} });
}

function normalizeError(error) {
  if (error && typeof error === "object") {
    return {
      code: typeof error.code === "string" ? error.code : "internal",
      message: error.message ? String(error.message) : String(error),
      data: error.data,
    };
  }
  return { code: "internal", message: String(error) };
}

function requestRust(kind, payload, timeoutMs = 30_000) {
  const id = `w${seq++}`;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pendingRust.delete(id);
      reject(Object.assign(new Error(`等待 Host 响应超时: ${kind}`), { code: "timeout" }));
    }, Math.min(timeoutMs + 500, MAX_TIMER));
    pendingRust.set(id, {
      resolve: (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      reject: (error) => {
        clearTimeout(timer);
        reject(error);
      },
    });
    send({ kind, id, ...payload });
  });
}

function makeContext(bound = {}) {
  const call = {
    pluginId: descriptor?.id || "",
    dataDir: descriptor?.dataDir || null,
    permissions: descriptor?.permissions || [],
    context,
    from: bound.from ?? null,
    depth: bound.depth ?? 0,
    PluginError,

    handle(method, handler) {
      handlers.set(String(method), handler);
      return call;
    },
    onPeer(method, handler) {
      peerHandlers.set(String(method), handler);
      return call;
    },
    onContext(handler) {
      contextHandlers.push(handler);
      return call;
    },
    onEvent(topic, handler) {
      const list = eventHandlers.get(topic) || [];
      list.push(handler);
      eventHandlers.set(topic, list);
      return call;
    },
    onPeerEvent(handler) {
      peerEventHandlers.push(handler);
      return call;
    },
    onShutdown(handler) {
      shutdownHandlers.push(handler);
      return call;
    },
    emit(topic, data) {
      send({ kind: "event", topic: String(topic), data: data ?? null });
    },
    log(level, message, extra) {
      log(level, message, extra);
    },
    async peerList() {
      return requestRust("peer.list", {});
    },
    async peerCall(to, method, params, options = {}) {
      return requestRust(
        "peer.call",
        {
          to: String(to),
          method: String(method),
          params: params ?? null,
          depth: options.depth ?? call.depth,
          launch: options.launch === true,
          timeoutMs: options.timeoutMs ?? 10_000,
        },
        options.timeoutMs ?? 10_000,
      );
    },
    async peerPublish(topic, data, to) {
      return requestRust("peer.publish", {
        topic: String(topic),
        data: data ?? null,
        to: to ? String(to) : null,
      });
    },
    game: {
      async launch(params) {
        return requestRust("game.launch", params || {});
      },
    },
  };
  return call;
}

async function loadPlugin(msg) {
  descriptor = msg.descriptor;
  context = msg.context || context;
  install({
    dataDir: descriptor.dataDir,
    pluginDir: descriptor.dir,
    gameDirs: descriptor.gameDirs || [],
    permissions: descriptor.permissions || [],
    sandbox: descriptor.sandbox || {},
  });

  const entry = path.resolve(descriptor.dir, descriptor.entry);
  if (!entry.startsWith(path.resolve(descriptor.dir))) {
    throw new Error(`插件入口越界: ${entry}`);
  }
  // 只有 require 之后才知道插件是否需要 ESM；CJS 契约由 Rust 清单校验兜底。
  const mod = require(entry);
  const apply = typeof mod === "function" ? mod : mod && mod.apply;
  if (typeof apply !== "function") {
    throw new Error("engine=host 插件必须导出 apply(ctx, config)");
  }
  const config = {
    version: descriptor.version,
    limits: descriptor.limits,
    sandbox: descriptor.sandbox,
    permissions: descriptor.permissions,
  };
  const maybeCleanup = await apply(makeContext(), config);
  if (typeof maybeCleanup === "function") cleanups.push(maybeCleanup);
  active = true;
  send({ kind: "ready" });
  log("info", "插件已激活");
}

async function invoke(msg) {
  const handler = handlers.get(String(msg.method));
  if (typeof handler !== "function") {
    throw Object.assign(new Error(`插件未注册方法: ${msg.method}`), { code: "not_supported" });
  }
  const bound = makeContext({ from: msg.from ?? null, depth: msg.depth ?? 0 });
  const timeoutMs = Math.min(
    descriptor?.limits?.rpcTimeoutMs ?? 30_000,
    MAX_TIMER,
  );
  return withTimeout(Promise.resolve(handler(msg.params ?? null, bound)), timeoutMs, msg.method);
}

async function invokePeer(msg) {
  const handler = peerHandlers.get(String(msg.method));
  if (typeof handler !== "function") {
    throw Object.assign(new Error(`插件未注册 peer 方法: ${msg.method}`), { code: "not_supported" });
  }
  const bound = makeContext({ from: msg.from ?? null, depth: msg.depth ?? 0 });
  return withTimeout(
    Promise.resolve(handler(msg.params ?? null, bound)),
    descriptor?.limits?.rpcTimeoutMs ?? 30_000,
    `peer:${msg.method}`,
  );
}

function withTimeout(promise, timeoutMs, label) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      reject(Object.assign(new Error(`插件处理超时: ${label}`), { code: "timeout" }));
    }, Math.min(Math.max(timeoutMs, 100), MAX_TIMER));
    promise.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (error) => {
        clearTimeout(timer);
        reject(error);
      },
    );
  });
}

async function shutdown(reason) {
  if (shuttingDown) return;
  shuttingDown = true;
  active = false;
  for (const handler of shutdownHandlers) {
    try {
      handler(reason);
    } catch {
      /* 收尾阶段不再抛 */
    }
  }
  for (const cleanup of cleanups.reverse()) {
    try {
      await cleanup();
    } catch (error) {
      log("warn", `清理函数异常: ${error.message}`);
    }
  }
  send({ kind: "disposed", reason });
  setTimeout(() => process.exit(0), 50);
}

process.on("message", (msg) => {
  if (!msg || typeof msg !== "object") return;
  switch (msg.kind) {
    case "init":
      loadPlugin(msg).catch((error) => {
        const normalized = normalizeError(error);
        log("error", `插件加载失败: ${normalized.message}`, { stack: error && error.stack });
        send({ kind: "fatal", error: normalized });
        setTimeout(() => process.exit(1), 50);
      });
      break;
    case "invoke":
      invoke(msg).then(
        (result) => send({ kind: "result", id: msg.id, ok: true, result: result ?? null }),
        (error) => send({ kind: "result", id: msg.id, ok: false, error: normalizeError(error) }),
      );
      break;
    case "peer":
      invokePeer(msg).then(
        (result) => send({ kind: "peer.result", id: msg.id, ok: true, result: result ?? null }),
        (error) =>
          send({ kind: "peer.result", id: msg.id, ok: false, error: normalizeError(error) }),
      );
      break;
    case "peer.event": {
      const payload = { from: msg.from, topic: msg.topic, data: msg.data };
      for (const handler of peerEventHandlers) {
        try {
          handler(payload, makeContext({ from: msg.from, depth: msg.depth ?? 0 }));
        } catch (error) {
          log("error", `peer 事件处理器异常: ${error.message}`);
        }
      }
      break;
    }
    case "context":
      context = msg.context || context;
      for (const handler of contextHandlers) {
        try {
          handler(context);
        } catch (error) {
          log("error", `上下文处理器异常: ${error.message}`);
        }
      }
      break;
    case "peer.result": {
      const pending = pendingRust.get(String(msg.id));
      if (!pending) break;
      pendingRust.delete(String(msg.id));
      if (msg.ok) pending.resolve(msg.result);
      else pending.reject(Object.assign(new Error(msg.error?.message || "peer 调用失败"), msg.error));
      break;
    }
    case "shutdown":
      shutdown(msg.reason || "Host 请求停止");
      break;
    default:
      break;
  }
});

process.on("disconnect", () => shutdown("Host 已断开"));
process.on("uncaughtException", (error) => log("error", `未捕获异常: ${error.stack || error.message}`));
process.on("unhandledRejection", (error) => {
  const message = error && error.stack ? error.stack : String(error);
  log("error", `未处理的 Promise 拒绝: ${message}`);
});

// 让 Host 知道 worker 已就位（真正 READY 在 apply 完成后发）。
send({ kind: "boot", pid: process.pid, active });