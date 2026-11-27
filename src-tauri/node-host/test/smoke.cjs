// Node Host 冒烟测试：不依赖 Rust，直接按协议驱动 `host.cjs`。
//
// 运行：`node src-tauri/node-host/test/smoke.cjs`
// 覆盖：握手 → 同步描述符 → 启动 worker → 方法分发 → 沙箱拒绝 → 事件/日志 → 退出。
// Rust 的 `node_host::tests` 是同一链路的正式回归；这个脚本便于单独调 Host。

"use strict";

const { spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const readline = require("node:readline");

const HOST_DIR = path.join(__dirname, "..");
const PLUGIN_DIR = path.join(HOST_DIR, "..", "..", "sdk", "host", "examples", "echo-adapter");
const HOST = path.join(HOST_DIR, "host.cjs");
const MAX_FRAME = 4 * 1024 * 1024;

function main() {
  const dataRoot = fs.mkdtempSync(path.join(os.tmpdir(), "mclink-host-smoke-"));
  const dataDir = path.join(dataRoot, "PluginData", "dev.mclink.example.host-echo");
  fs.mkdirSync(dataDir, { recursive: true });

  const child = spawn(process.execPath, [HOST], {
    env: { ...process.env, MCLINK_APP_VERSION: "0.0.0-smoke" },
    stdio: ["pipe", "pipe", "pipe"],
  });
  const pending = new Map();
  const notifications = [];
  let seq = 0;

  const rl = readline.createInterface({ input: child.stdout, crlfDelay: Infinity });
  rl.on("line", (line) => {
    try {
      if (Buffer.byteLength(line) > MAX_FRAME) throw new Error("Host 帧超限");
      const message = JSON.parse(line);
      if (typeof message.id === "string" && typeof message.method === "string") {
        // Host → Rust 请求：冒烟脚本扮演 Rust 侧。
        const result = message.method === "peer.list" ? [] : { ok: true };
        child.stdin.write(`${JSON.stringify({ id: message.id, result })}\n`);
        return;
      }
      if (typeof message.id === "string" && message.method === undefined) {
        const entry = pending.get(message.id);
        if (!entry) return;
        pending.delete(message.id);
        if (message.error) entry.reject(Object.assign(new Error(String(message.error.message)), message.error));
        else entry.resolve(message.result);
        return;
      }
      notifications.push(message);
    } catch (error) {
      console.error("[frame]", error);
      throw error;
    }
  });
  child.stderr.on("data", (chunk) => process.stderr.write(chunk));

  function call(method, params, timeoutMs = 20_000) {
    const id = `t${seq++}`;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`超时: ${method}`));
      }, timeoutMs);
      pending.set(id, {
        resolve: (value) => {
          clearTimeout(timer);
          resolve(value);
        },
        reject: (error) => {
          clearTimeout(timer);
          reject(error);
        },
      });
      child.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
    });
  }

  const assert = (condition, message) => {
    if (!condition) throw new Error(message);
  };

  (async () => {
    const hello = await call("host.hello", { protocol: 1, appVersion: "0.0.0-smoke" });
    assert(hello.protocol === 1, "协议版本应为 1");
    assert(hello.node.startsWith("v"), "应回报 Node 版本");

    const descriptor = {
      id: "dev.mclink.example.host-echo",
      version: "1.0.0",
      dir: PLUGIN_DIR,
      dataDir,
      entry: "main.cjs",
      kind: "adapter",
      permissions: ["net_listen_local", "net_connect_any", "peer_message"],
      limits: { maxRpcPerSec: 32, rpcTimeoutMs: 30_000, maxFrameBytes: MAX_FRAME },
      trust: "unsigned",
      sandbox: { fsRoots: ["pluginData", "pluginDir"], network: "declared", allowChildProcess: false },
      gameDirs: [],
    };
    const synced = await call("plugins.sync", { plugins: [descriptor] });
    assert(synced.count === 1, "同步描述符失败");

    const started = await call("plugins.start", { id: descriptor.id });
    assert(started.state === "active", `worker 未激活: ${JSON.stringify(started)}`);

    const init = await call("plugin.invoke", {
      pluginId: descriptor.id,
      method: "adapter.init",
      params: { hello: "world" },
    });
    assert(init.ready === true && init.runtime === "host", `方法分发错误: ${JSON.stringify(init)}`);

    const outside = path.join(os.tmpdir(), `mclink-outside-${process.pid}.txt`);
    fs.writeFileSync(outside, "secret");
    const fsProbe = await call("plugin.invoke", {
      pluginId: descriptor.id,
      method: "adapter.init",
      params: { probe: "fs", path: outside },
    });
    assert(fsProbe.sandbox === "denied", `fs 沙箱未拒绝: ${JSON.stringify(fsProbe)}`);
    fs.unlinkSync(outside);

    const spawnProbe = await call("plugin.invoke", {
      pluginId: descriptor.id,
      method: "adapter.init",
      params: { probe: "child_process" },
    });
    assert(spawnProbe.sandbox === "denied", `child_process 未拒绝: ${JSON.stringify(spawnProbe)}`);

    const hostStart = await call("plugin.invoke", {
      pluginId: descriptor.id,
      method: "adapter.host.start",
      params: {},
    });
    assert(hostStart.phase === "host-ok", `peerList 失败: ${JSON.stringify(hostStart)}`);

    // 等事件/日志到达（Host 是异步转发的）。
    await new Promise((resolve) => setTimeout(resolve, 200));
    assert(
      notifications.some((m) => m.method === "plugin.event" && m.params?.topic === "adapter.state"),
      "未收到 plugin.event",
    );
    assert(
      notifications.some((m) => m.method === "plugin.log" && m.params?.pluginId === descriptor.id),
      "未收到 plugin.log",
    );

    await call("host.shutdown", null);
    await new Promise((resolve) => child.once("exit", resolve));
    fs.rmSync(dataRoot, { recursive: true, force: true });
    console.log("[ok] Node Host smoke 通过");
  })().catch(async (error) => {
    console.error("[fail]", error);
    try {
      child.kill("SIGKILL");
    } catch {
      /* 已退出 */
    }
    fs.rmSync(dataRoot, { recursive: true, force: true });
    process.exitCode = 1;
  });
}

main();