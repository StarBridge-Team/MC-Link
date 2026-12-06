// MC Link Node Host。
//
// 由 Rust 用官方 Node LTS 拉起；stdin/stdout 是换行分隔 JSON-RPC（**stdout 只
// 允许协议帧**），日志走 pino 形状的 stderr。Host 只负责 Node 轨道的 worker
// 生命周期、方法分发、peer 中转、沙箱代理与日志；信任/权限/房间状态仍在 Rust。
//
// 协议见 `docs/plugin-gateway-reload.md` §5。

"use strict";

const { fork } = require("node:child_process");
const path = require("node:path");
const fs = require("node:fs");
const readline = require("node:readline");
const { createLogger } = require("./log.cjs");

const log = createLogger("node-host");
const PROTOCOL_VERSION = 1;
const HOST_VERSION = "1.0.0";
const APP_VERSION = process.env.MCLINK_APP_VERSION || "0.0.0";
const MAX_FRAME_BYTES = Number(process.env.MCLINK_MAX_FRAME_BYTES || 4 * 1024 * 1024);
const WORKER = path.join(__dirname, "worker.cjs");
const WORKER_START_TIMEOUT_MS = 10_000;
const WORKER_STOP_TIMEOUT_MS = 1_000;

/** 下发给 Host 的描述符：id → descriptor */
const descriptors = new Map();
/** 运行中的 worker：id → record */
const workers = new Map();
/** Host → Rust 的请求等待表 */
const pendingRust = new Map();

let rustSeq = 0;
let shuttingDown = false;
let context = { role: "idle", game: null, room: null, peers: [] };

// ---------------------------------------------------------------------------
// 错误与协议帧
// ---------------------------------------------------------------------------

class HostError extends Error {
  constructor(code, message, data) {
    super(message);
    this.name = "HostError";
    this.code = code;
    if (data !== undefined) this.data = data;
  }
}

function normalizeError(error) {
  if (error instanceof HostError) {
    return { code: error.code, message: error.message, ...(error.data !== undefined ? { data: error.data } : {}) };
  }
  if (error && typeof error === "object") {
    return {
      code: typeof error.code === "string" ? error.code : "internal",
      message: error.message ? String(error.message) : String(error),
      ...(error.data !== undefined ? { data: error.data } : {}),
    };
  }
  return { code: "internal", message: String(error) };
}

function writeFrame(frame) {
  const line = JSON.stringify(frame);
  if (Buffer.byteLength(line) + 1 > MAX_FRAME_BYTES) {
    log.error("拒绝写出超限协议帧", { bytes: Buffer.byteLength(line), max: MAX_FRAME_BYTES });
    return false;
  }
  try {
    process.stdout.write(`${line}\n`);
    return true;
  } catch (error) {
    log.error("写入 stdout 失败", { error: error.message });
    return false;
  }
}

function respond(id, result) {
  if (id === undefined) return;
  writeFrame({ id, result: result ?? null });
}

function respondError(id, error) {
  if (id === undefined) return;
  writeFrame({ id, error: normalizeError(error) });
}

function notify(method, params) {
  writeFrame({ method, params: params ?? null });
}

function requestRust(method, params, timeoutMs = 30_000) {
  const id = `p${rustSeq++}`;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pendingRust.delete(id);
      reject(new HostError("timeout", `等待 Rust 响应超时: ${method}`));
    }, timeoutMs);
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
    writeFrame({ id, method, params: params ?? null });
  });
}

// ---------------------------------------------------------------------------
// 权限二次检查（与 Rust 的 required_for 同口径）
// ---------------------------------------------------------------------------

function requiredPermission(kind, method) {
  switch (kind) {
    case "adapter":
      return ["adapter.host.start", "adapter.join", "adapter.probe"].includes(method)
        ? "net_connect_any"
        : "net_listen_local";
    case "detector":
      return ["detector.scan", "detector.watch.start", "detector.watch.stop"].includes(method)
        ? "game_scan"
        : "net_connect_local";
    case "coupler":
      if (method === "coupler.launch") return "proc_spawn_game";
      if (["coupler.attach", "coupler.detach"].includes(method)) return "net_connect_local";
      return "fs_read_game_dirs";
    case "bridge":
      return "net_connect_local";
    case "widget":
      return "ui_notify";
    case "utility":
      return "fs_plugin_data";
    default:
      return "fs_plugin_data";
  }
}

function requirePermission(descriptor, permission, action) {
  if (!Array.isArray(descriptor.permissions) || !descriptor.permissions.includes(permission)) {
    throw new HostError("forbidden", `${action} 需要权限 ${permission}，但该插件的生效权限里没有`);
  }
}

function checkInvokePermission(descriptor, method) {
  requirePermission(descriptor, requiredPermission(descriptor.kind, method), `调用 ${method}`);
}

const RESERVED_PEER_PREFIXES = [
  "core.",
  "peer.",
  "adapter.",
  "detector.",
  "coupler.",
  "bridge.",
  "widget.",
  "utility.",
];

function validatePeerMethod(method) {
  const value = String(method || "").trim();
  if (!value || value.length > 96) throw new HostError("bad_request", "peer 方法名长度非法");
  if (!/^[a-z0-9._-]+$/.test(value)) {
    throw new HostError("bad_request", "peer 方法名只允许小写字母、数字与 . - _");
  }
  const reserved = RESERVED_PEER_PREFIXES.find((prefix) => value.startsWith(prefix));
  if (reserved) throw new HostError("bad_request", `peer 方法名不得使用保留前缀 ${reserved}`);
}

// ---------------------------------------------------------------------------
// worker 生命周期
// ---------------------------------------------------------------------------

function permissionArgv(descriptor) {
  const argv = [];
  let flag = null;
  if (process.allowedNodeEnvironmentFlags.has("--permission")) flag = "--permission";
  else if (process.allowedNodeEnvironmentFlags.has("--experimental-permission")) {
    flag = "--experimental-permission";
  }
  if (!flag) return argv;

  argv.push(flag, "--no-addons");
  const readRoots = new Set([descriptor.dir, __dirname]);
  for (const dir of descriptor.gameDirs || []) readRoots.add(path.resolve(dir));
  for (const root of readRoots) argv.push(`--allow-fs-read=${root}`);
  if (descriptor.dataDir) argv.push(`--allow-fs-write=${path.resolve(descriptor.dataDir)}`);
  return argv;
}

function workerEnv(descriptor) {
  const env = {
    PATH: process.env.PATH || "",
    SYSTEMROOT: process.env.SYSTEMROOT || "",
    WINDIR: process.env.WINDIR || "",
    TEMP: process.env.TEMP || "",
    TMP: process.env.TMP || "",
    HOME: process.env.HOME || process.env.USERPROFILE || "",
    LANG: process.env.LANG || "",
    MCLINK_PLUGIN_ID: descriptor.id,
    MCLINK_PLUGIN_DIR: descriptor.dir,
    MCLINK_DATA_DIR: descriptor.dataDir || "",
  };
  for (const key of Object.keys(env)) if (!env[key]) delete env[key];
  return env;
}

function newWorkerRecord(id, descriptor) {
  return {
    id,
    descriptor,
    child: null,
    state: "pending",
    startedAt: Date.now(),
    invokes: new Map(),
    nextId: 0,
    startTimer: null,
    starting: null,
    window: { start: Date.now(), count: 0 },
  };
}

function startWorker(id) {
  const existing = workers.get(id);
  if (existing) {
    if (existing.state === "active") return Promise.resolve(existing);
    if (existing.starting) return existing.starting;
  }
  const descriptor = descriptors.get(id);
  if (!descriptor) {
    return Promise.reject(new HostError("unavailable", `插件未同步到 Host: ${id}`));
  }

  const record = newWorkerRecord(id, descriptor);
  workers.set(id, record);
  const child = fork(WORKER, [], {
    cwd: descriptor.dir,
    execArgv: permissionArgv(descriptor),
    env: workerEnv(descriptor),
    stdio: ["ignore", "pipe", "pipe", "ipc"],
    serialization: "json",
  });
  record.child = child;

  const prefix = `[worker:${id}]`;
  child.stdout.on("data", (chunk) => {
    const text = String(chunk).trim();
    if (text) log.info(prefix, { output: text });
  });
  child.stderr.on("data", (chunk) => {
    const text = String(chunk).trim();
    if (text) log.warn(prefix, { output: text });
  });

  record.starting = new Promise((resolve, reject) => {
    const finish = (error) => {
      clearTimeout(record.startTimer);
      record.starting = null;
      record.finishStart = null;
      if (error) {
        record.state = "error";
        workers.delete(id);
        reject(error);
      } else {
        resolve(record);
      }
    };
    record.finishStart = finish;
    record.startTimer = setTimeout(() => {
      const error = new HostError("timeout", `插件 worker 启动超时（${id}）`);
      notifyState(id, "error", error.message);
      finish(error);
      try {
        child.kill("SIGKILL");
      } catch {
        /* 已经退出 */
      }
    }, WORKER_START_TIMEOUT_MS);
  });

  child.on("message", (message) => onWorkerMessage(record, message));
  child.on("error", (error) => {
    notifyState(id, "error", error.message);
    if (record.finishStart) record.finishStart(new HostError("internal", `worker 错误: ${error.message}`));
  });
  child.on("exit", (code, signal) => onWorkerExit(record, code, signal));

  child.send({ kind: "init", descriptor, context });
  return record.starting;
}

function onWorkerMessage(record, message) {
  if (!message || typeof message !== "object") return;
  switch (message.kind) {
    case "boot":
      log.debug(`[worker:${record.id}] 已就位`, { pid: message.pid });
      break;
    case "ready":
      record.state = "active";
      clearTimeout(record.startTimer);
      if (record.finishStart) record.finishStart(null);
      notifyState(record.id, "active", null);
      log.info(`插件 worker 已激活: ${record.id}`);
      break;
    case "result": {
      const pending = record.invokes.get(String(message.id));
      if (!pending) break;
      record.invokes.delete(String(message.id));
      if (message.ok) pending.resolve(message.result);
      else pending.reject(errorFromWire(message.error));
      break;
    }
    case "peer.result": {
      const pending = record.invokes.get(String(message.id));
      if (!pending) break;
      record.invokes.delete(String(message.id));
      if (message.ok) pending.resolve(message.result);
      else pending.reject(errorFromWire(message.error));
      break;
    }
    case "event":
      notify("plugin.event", {
        pluginId: record.id,
        topic: String(message.topic || ""),
        data: message.data ?? null,
      });
      break;
    case "log":
      notify("plugin.log", {
        pluginId: record.id,
        level: String(message.level || "info"),
        message: String(message.message || ""),
        data: message.data ?? {},
      });
      break;
    case "peer.call":
      handlePeerCall(record, message).then(
        (result) => record.child?.send({ kind: "peer.result", id: message.id, ok: true, result: result ?? null }),
        (error) =>
          record.child?.send({
            kind: "peer.result",
            id: message.id,
            ok: false,
            error: normalizeError(error),
          }),
      );
      break;
    case "peer.list":
      requestRust("peer.list", { from: record.id })
        .then((result) => record.child?.send({ kind: "peer.result", id: message.id, ok: true, result }))
        .catch((error) =>
          record.child?.send({
            kind: "peer.result",
            id: message.id,
            ok: false,
            error: normalizeError(error),
          }),
        );
      break;
    case "peer.publish":
      handlePeerPublish(record, message)
        .then((result) => record.child?.send({ kind: "peer.result", id: message.id, ok: true, result }))
        .catch((error) =>
          record.child?.send({
            kind: "peer.result",
            id: message.id,
            ok: false,
            error: normalizeError(error),
          }),
        );
      break;
    case "game.launch":
      requestRust("native.game.launch", { from: record.id, ...message.params })
        .then((result) => record.child?.send({ kind: "peer.result", id: message.id, ok: true, result }))
        .catch((error) =>
          record.child?.send({
            kind: "peer.result",
            id: message.id,
            ok: false,
            error: normalizeError(error),
          }),
        );
      break;
    case "fatal": {
      const error = errorFromWire(message.error);
      notifyState(record.id, "error", error.message);
      if (record.finishStart) record.finishStart(error);
      rejectPending(record, error);
      break;
    }
    case "disposed":
      record.state = "disposed";
      break;
    default:
      break;
  }
}

function onWorkerExit(record, code, signal) {
  const wasActive = record.state === "active";
  record.state = "disposed";
  clearTimeout(record.startTimer);
  const error = new HostError(
    "unavailable",
    `插件 worker 已退出（${record.id}, code=${code ?? "null"}, signal=${signal ?? "null"}）`,
  );
  if (record.finishStart) record.finishStart(error);
  rejectPending(record, error);
  if (workers.get(record.id) === record) workers.delete(record.id);
  if (wasActive && !shuttingDown) notifyState(record.id, "error", error.message);
  log.warn(`插件 worker 退出: ${record.id}`, { code, signal });
}

function rejectPending(record, error) {
  for (const [id, pending] of record.invokes) {
    record.invokes.delete(id);
    pending.reject(error);
  }
}

function errorFromWire(error) {
  if (!error) return new HostError("internal", "插件返回未知错误");
  return new HostError(error.code || "internal", error.message || "插件返回错误", error.data);
}

function notifyState(pluginId, state, error) {
  notify("plugin.state", { pluginId, state, error: error || null });
}

async function stopWorker(id, reason) {
  const record = workers.get(id);
  if (!record) return { state: "stopped" };
  record.state = "stopping";
  const exited = new Promise((resolve) => record.child?.once("exit", resolve));
  try {
    record.child?.send({ kind: "shutdown", reason });
  } catch {
    /* IPC 已断 */
  }
  const finished = await Promise.race([
    exited.then(() => true),
    new Promise((resolve) => setTimeout(() => resolve(false), WORKER_STOP_TIMEOUT_MS)),
  ]);
  if (!finished) {
    try {
      record.child?.kill("SIGKILL");
    } catch {
      /* 已退出 */
    }
    await Promise.race([
      exited,
      new Promise((resolve) => setTimeout(resolve, 500)),
    ]);
  }
  workers.delete(id);
  rejectPending(record, new HostError("unavailable", `插件已停止（${reason || "主动停止"}）`));
  return { state: "stopped" };
}

async function stopAll(reason) {
  const ids = [...workers.keys()];
  await Promise.all(ids.map((id) => stopWorker(id, reason).catch(() => null)));
}

// ---------------------------------------------------------------------------
// 插件调用与 peer 中转
// ---------------------------------------------------------------------------

function checkRate(record) {
  const now = Date.now();
  if (now - record.window.start >= 1000) {
    record.window.start = now;
    record.window.count = 0;
  }
  record.window.count += 1;
  const max = record.descriptor?.limits?.maxRpcPerSec ?? 32;
  if (record.window.count > max) {
    throw new HostError("rate_limited", `插件 ${record.id} 超过每秒 ${max} 次调用上限`);
  }
}

function invokeWorker(record, method, params, from = null, depth = 0) {
  return new Promise((resolve, reject) => {
    const id = `i${record.nextId++}`;
    const timeoutMs = Math.min(record.descriptor?.limits?.rpcTimeoutMs ?? 30_000, 2 ** 31 - 1);
    const timer = setTimeout(() => {
      record.invokes.delete(id);
      reject(new HostError("timeout", `插件调用超时: ${method}`));
    }, timeoutMs);
    record.invokes.set(id, {
      resolve: (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      reject: (error) => {
        clearTimeout(timer);
        reject(error);
      },
    });
    record.child.send({ kind: "invoke", id, method, params: params ?? null, from, depth });
  });
}

async function handleInvoke(pluginId, method, params) {
  const descriptor = descriptors.get(pluginId);
  if (!descriptor) throw new HostError("unavailable", `插件未同步到 Host: ${pluginId}`);
  checkInvokePermission(descriptor, method);
  const record = await startWorker(pluginId);
  checkRate(record);
  return invokeWorker(record, method, params);
}

async function handlePeerCall(fromRecord, message) {
  const to = String(message.to || "");
  const method = String(message.method || "");
  const depth = Number.isFinite(message.depth) ? Number(message.depth) : 1;
  const timeoutMs = Math.min(Math.max(Number(message.timeoutMs) || 10_000, 100), 30_000);
  if (!to) throw new HostError("bad_request", "peer.to 为空");
  validatePeerMethod(method);

  const target = descriptors.get(to);
  if (!target) {
    // 跨轨道（原生 process 插件）：交给 Rust 的 peer 中枢。
    return requestRust(
      "peer.call",
      {
        from: fromRecord.id,
        to,
        method,
        params: message.params ?? null,
        depth,
        timeoutMs,
      },
      timeoutMs + 500,
    );
  }

  requirePermission(target, "peer_message", `peer 目标 ${to}`);
  let record = workers.get(to);
  if (!record || record.state !== "active") {
    if (message.launch !== true) {
      throw new HostError("unavailable", `目标插件 ${to} 当前未连接（可传 launch: true）`);
    }
    record = await startWorker(to);
  }
  const result = await new Promise((resolve, reject) => {
    const id = `p${record.nextId++}`;
    const timer = setTimeout(() => {
      record.invokes.delete(id);
      reject(new HostError("timeout", `peer 调用超时: ${method}`));
    }, timeoutMs);
    record.invokes.set(id, {
      resolve: (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      reject: (error) => {
        clearTimeout(timer);
        reject(error);
      },
    });
    record.child.send({ kind: "peer", id, method, params: message.params ?? null, from: fromRecord.id, depth: depth + 1 });
  });
  return result;
}

async function handlePeerPublish(fromRecord, message) {
  const topic = String(message.topic || "");
  const to = message.to ? String(message.to) : null;
  const data = message.data ?? null;
  if (!topic || topic.length > 128) throw new HostError("bad_request", "peer 主题非法");

  const targets = [];
  if (to) {
    const target = descriptors.get(to);
    if (target) {
      requirePermission(target, "peer_message", `peer 目标 ${to}`);
      const record = workers.get(to);
      if (record && record.state === "active") targets.push(record);
    }
  } else {
    for (const [id, record] of workers) {
      if (id === fromRecord.id || record.state !== "active") continue;
      const target = descriptors.get(id);
      if (target && (target.permissions || []).includes("peer_message")) targets.push(record);
    }
  }
  for (const record of targets) {
    try {
      record.child.send({ kind: "peer.event", from: fromRecord.id, topic, data, depth: 1 });
    } catch {
      /* 目标刚好退出 */
    }
  }

  // 跨轨道广播：Rust 会跳过 Host 目标，避免重复投递。
  const needsRust = !to || !descriptors.has(to);
  if (needsRust) {
    await requestRust(
      "peer.publish",
      { from: fromRecord.id, to, topic, data, skipHost: true },
      5_000,
    ).catch(() => null);
  }
  return { delivered: targets.length };
}

function normalizeDescriptor(raw) {
  if (!raw || typeof raw !== "object") throw new HostError("bad_request", "插件描述符必须是对象");
  const id = String(raw.id || "").trim();
  if (!id) throw new HostError("bad_request", "插件描述符缺少 id");
  const dir = path.resolve(String(raw.dir || ""));
  const entry = path.resolve(dir, String(raw.entry || ""));
  if (!entry.startsWith(dir + path.sep) && entry !== dir) {
    throw new HostError("bad_request", `插件入口越界（${id}）`);
  }
  if (!fs.existsSync(entry)) {
    throw new HostError("bad_request", `插件入口不存在（${id}: ${entry}）`);
  }
  return {
    ...raw,
    id,
    dir,
    entry: String(raw.entry),
    dataDir: raw.dataDir ? path.resolve(String(raw.dataDir)) : "",
    permissions: Array.isArray(raw.permissions) ? raw.permissions : [],
    gameDirs: Array.isArray(raw.gameDirs) ? raw.gameDirs : [],
    limits: {
      maxRpcPerSec: Number(raw.limits?.maxRpcPerSec) || 32,
      rpcTimeoutMs: Number(raw.limits?.rpcTimeoutMs) || 30_000,
      maxFrameBytes: Number(raw.limits?.maxFrameBytes) || MAX_FRAME_BYTES,
    },
    sandbox: raw.sandbox || { fsRoots: ["pluginData"], network: "declared", allowChildProcess: false },
  };
}

function syncPlugins(list) {
  if (!Array.isArray(list)) throw new HostError("bad_request", "plugins.sync 需要 plugins 数组");
  const next = new Map();
  for (const raw of list) {
    const descriptor = normalizeDescriptor(raw);
    if (next.has(descriptor.id)) throw new HostError("bad_request", `重复的插件 ID: ${descriptor.id}`);
    next.set(descriptor.id, descriptor);
  }

  // 已删除或描述符变化的插件：先停 worker，下次调用按新描述符重新拉起。
  for (const [id, record] of workers) {
    const previous = descriptors.get(id);
    const current = next.get(id);
    if (!current || !previous || JSON.stringify(previous) !== JSON.stringify(current)) {
      stopWorker(id, "描述符变化/插件移除").catch(() => null);
    }
  }
  descriptors.clear();
  for (const [id, descriptor] of next) descriptors.set(id, descriptor);
  return { count: descriptors.size };
}

// ---------------------------------------------------------------------------
// 请求分发
// ---------------------------------------------------------------------------

async function dispatch(method, params) {
  switch (method) {
    case "host.hello": {
      const protocol = Number(params?.protocol);
      if (protocol !== PROTOCOL_VERSION) {
        const error = new HostError(
          "host-incompatible",
          `协议不兼容：Host ${PROTOCOL_VERSION}，核心 ${protocol}`,
        );
        setTimeout(() => process.exit(2), 100);
        throw error;
      }
      return {
        protocol: PROTOCOL_VERSION,
        hostVersion: HOST_VERSION,
        node: process.version,
        pid: process.pid,
        appVersion: APP_VERSION,
      };
    }
    case "host.ping":
      return { pong: Date.now(), uptimeMs: Math.round(process.uptime() * 1000) };
    case "host.shutdown":
      setTimeout(() => shutdownAll("Rust 请求关闭"), 20);
      return { ok: true };
    case "plugins.sync":
      return syncPlugins(params?.plugins);
    case "plugins.start": {
      const id = String(params?.id || "");
      const record = await startWorker(id);
      return { state: record.state };
    }
    case "plugins.stop": {
      const id = String(params?.id || "");
      return stopWorker(id, params?.reason || "Host 请求停止");
    }
    case "plugins.stopAll":
      await stopAll(params?.reason || "Host 请求停止全部");
      return { ok: true };
    case "plugins.list":
      return {
        plugins: [...workers.values()].map((record) => ({
          id: record.id,
          state: record.state,
          startedAt: record.startedAt,
        })),
      };
    case "plugin.invoke":
      return handleInvoke(
        String(params?.pluginId || ""),
        String(params?.method || ""),
        params?.params ?? null,
      );
    case "plugin.peer.call": {
      // Rust 的 peer 中枢把 `peer.call` 投到这里；目标插件收到的仍是固定的
      // `peer.call`，方法名只在载荷里（命名空间隔离）。
      const id = String(params?.pluginId || "");
      const descriptor = descriptors.get(id);
      if (!descriptor) throw new HostError("unavailable", `插件未同步到 Host: ${id}`);
      requirePermission(descriptor, "peer_message", `peer 目标 ${id}`);
      const record = await startWorker(id);
      const payload = params?.params ?? {};
      const peerId = `q${record.nextId++}`;
      const timeoutMs = Math.min(record.descriptor?.limits?.rpcTimeoutMs ?? 30_000, 30_000);
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          record.invokes.delete(peerId);
          reject(new HostError("timeout", `peer 调用超时: ${payload.method || ""}`));
        }, timeoutMs);
        record.invokes.set(peerId, {
          resolve: (value) => {
            clearTimeout(timer);
            resolve(value);
          },
          reject: (error) => {
            clearTimeout(timer);
            reject(error);
          },
        });
        record.child.send({
          kind: "peer",
          id: peerId,
          method: String(payload.method || ""),
          params: payload.params ?? null,
          from: payload.from ?? null,
          depth: payload.depth ?? 0,
        });
      });
    }
    case "plugin.context":
      context = params?.context || context;
      for (const record of workers.values()) {
        if (record.state !== "active") continue;
        try {
          record.child.send({ kind: "context", context });
        } catch {
          /* worker 刚好退出 */
        }
      }
      return { ok: true };
    case "plugin.peer.event": {
      const record = workers.get(String(params?.pluginId || ""));
      if (!record || record.state !== "active") return { ok: false };
      try {
        record.child.send({
          kind: "peer.event",
          from: params?.from || null,
          topic: String(params?.topic || ""),
          data: params?.data ?? null,
          depth: params?.depth ?? 1,
        });
        return { ok: true };
      } catch {
        return { ok: false };
      }
    }
    default:
      throw new HostError("not_supported", `Host 不支持方法: ${method}`);
  }
}

// ---------------------------------------------------------------------------
// stdio 主循环与退出
// ---------------------------------------------------------------------------

function handleIncoming(message) {
  if (!message || typeof message !== "object") return;
  const id = typeof message.id === "string" ? message.id : undefined;
  const method = typeof message.method === "string" ? message.method : undefined;

  if (id !== undefined && method === undefined) {
    // Rust 对 Host 发起的请求的响应
    const pending = pendingRust.get(id);
    if (!pending) {
      log.warn("收到未知 id 的响应", { id });
      return;
    }
    pendingRust.delete(id);
    if (message.error) pending.reject(errorFromWire(message.error));
    else pending.resolve(message.result);
    return;
  }

  if (method === undefined) return;

  dispatch(method, message.params)
    .then((result) => respond(id, result))
    .catch((error) => {
      if (id !== undefined) respondError(id, error);
      else log.warn(`通知处理失败: ${method}`, { error: normalizeError(error) });
    });
}

async function shutdownAll(reason) {
  if (shuttingDown) return;
  shuttingDown = true;
  log.info("Node Host 正在退出", { reason });
  await stopAll(reason);
  setTimeout(() => process.exit(0), 30);
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on("line", (line) => {
  if (line.length === 0) return;
  if (Buffer.byteLength(line) > MAX_FRAME_BYTES) {
    log.error("收到超限协议帧", { bytes: Buffer.byteLength(line), max: MAX_FRAME_BYTES });
    process.exit(3);
  }
  let message;
  try {
    message = JSON.parse(line);
  } catch (error) {
    // 协议破坏：stdout/stderr 被污染时继续解析只会更糟，直接以退出码 3 结束。
    log.error("收到非 JSON 协议帧，Host 退出", { error: error.message });
    process.exit(3);
  }
  handleIncoming(message);
});

rl.on("close", () => shutdownAll("Rust 关闭了 stdin"));
process.on("SIGTERM", () => shutdownAll("收到 SIGTERM"));
process.on("SIGINT", () => shutdownAll("收到 SIGINT"));
process.on("uncaughtException", (error) => {
  log.fatal("Host 未捕获异常", { error: error.stack || error.message });
  process.exit(1);
});
process.on("unhandledRejection", (error) => {
  log.error("Host 未处理的 Promise 拒绝", {
    error: error && error.stack ? error.stack : String(error),
  });
});

log.info("Node Host 已就位", { node: process.version, pid: process.pid, protocol: PROTOCOL_VERSION });