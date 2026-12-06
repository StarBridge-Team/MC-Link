// engine=host 示例插件：演示 `apply(ctx)` 契约。
//
// 这枚插件不真正联机，只用来验收：
// - Host 的方法分发（`adapter.init` / `adapter.status`）；
// - 沙箱拒绝（`probe: "fs"` 读插件目录外的文件、`probe: "child_process"`）；
// - `ctx.emit` / `ctx.log` / `ctx.peerList`。

"use strict";

module.exports = {
  async apply(ctx, config) {
    ctx.log("info", "echo 插件已加载", { limits: config.limits });
    ctx.handle("adapter.init", (params) => {
      if (params && params.probe === "fs") {
        const fs = require("node:fs");
        try {
          // 这里故意读插件目录外的路径：Host 的 fs 代理必须拒绝。
          fs.readFileSync(params.path || process.execPath);
          return { sandbox: "allowed" };
        } catch (error) {
          return { sandbox: "denied", code: error.code, message: error.message };
        }
      }
      if (params && params.probe === "child_process") {
        try {
          require("node:child_process").spawn("cmd.exe", ["/c", "echo", "x"]);
          return { sandbox: "allowed" };
        } catch (error) {
          return { sandbox: "denied", code: error.code, message: error.message };
        }
      }
      return { ready: true, runtime: "host", game: ctx.context?.game ?? null };
    });

    ctx.handle("adapter.status", () => ({ phase: "idle", peers: ctx.context?.peers ?? [] }));

    ctx.handle("adapter.host.start", async () => {
      const peers = await ctx.peerList();
      ctx.emit("adapter.state", { phase: "host-ok" });
      return { phase: "host-ok", peers: peers.length };
    });

    ctx.onPeer("echo.ping", (params, call) => ({ pong: params, from: call.from }));

    return () => {
      ctx.log("info", "echo 插件已清理");
    };
  },
};