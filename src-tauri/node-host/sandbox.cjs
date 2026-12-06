// engine=host 的 CJS 沙箱钩子。
//
// 三层（从外到内）：
// 1. Node Permission Model：`--permission` + `--allow-fs-read/write`，挡住未声明的
//    文件系统路径与 `child_process`（Node 24 默认拒绝）；
// 2. 本文件的 `Module._load` 钩子：把 `fs` / `net` / `dgram` 换成代理，直接拒绝
//    `child_process`、`http(s)`、`tls`、`worker_threads`；
// 3. Host 的权限二次检查：每次 `plugin.invoke` 按描述符再查 `required_for`。
//
// 这不是硬沙箱（Node 的网络没有内核级约束，`process.binding` 之类仍可能绕过代理），
// 与协议文档一致：net 代理是"能力代理"而非 AppContainer。

"use strict";

const Module = require("node:module");
const path = require("node:path");
const fs = require("node:fs");
const fsp = require("node:fs/promises");
const net = require("node:net");
const dns = require("node:dns");
const dgram = require("node:dgram");

const LOOPBACK_V4 = /^127\./;
const PRIVATE_V4 = [
  /^10\./,
  /^192\.168\./,
  /^172\.(1[6-9]|2\d|3[01])\./,
];
const LINK_LOCAL_V4 = /^169\.254\./;
const LOOPBACK_V6 = /^::1$/;
const PRIVATE_V6 = /^f[cd][0-9a-f]{2}:/i;
const LINK_LOCAL_V6 = /^fe[89ab][0-9a-f]:/i;
const METADATA = new Set(["169.254.169.254", "fd00:ec2::254"]);

const WRITE_FLAGS = ["w", "a", "+"];

function denial(operation, target, reason) {
  const error = new Error(
    `engine=host 沙箱拒绝 ${operation}: ${target}${reason ? `（${reason}）` : ""}`,
  );
  error.code = "EACCES";
  return error;
}

function normalized(p) {
  const resolved = path.resolve(p);
  return process.platform === "win32" ? resolved.toLowerCase() : resolved;
}

function within(root, target) {
  const relative = path.relative(normalized(root), normalized(target));
  return relative === "" || (!relative.startsWith("..") && !path.isAbsolute(relative));
}

function realTarget(target) {
  const resolved = path.resolve(target);
  try {
    return fs.realpathSync.native(resolved);
  } catch {
    // 写新文件时目标还不存在：解析父目录，避免用符号链接把写入带出去。
    try {
      const parent = fs.realpathSync.native(path.dirname(resolved));
      return path.join(parent, path.basename(resolved));
    } catch {
      return resolved;
    }
  }
}

function assertAddress(address, mode) {
  const ip = String(address).trim();
  if (!net.isIP(ip)) throw denial("net", ip, "不是合法 IP");
  if (METADATA.has(ip.toLowerCase()) || LINK_LOCAL_V4.test(ip) || LINK_LOCAL_V6.test(ip)) {
    throw denial("net", ip, "链路本地/云元数据地址一律拒绝");
  }
  const loopback = LOOPBACK_V4.test(ip) || LOOPBACK_V6.test(ip);
  const privateNet = PRIVATE_V4.some((r) => r.test(ip)) || PRIVATE_V6.test(ip);
  if (mode === "local" && !(loopback || privateNet)) {
    throw denial("net", ip, "net_connect_local 只允许回环/私有地址");
  }
  if (mode === "any" && !ip) {
    throw denial("net", ip, "地址为空");
  }
}

function install(options) {
  const { dataDir, pluginDir, gameDirs = [], permissions = [], sandbox = {} } = options;
  const perms = new Set(permissions);
  const readRoots = [pluginDir, dataDir, ...gameDirs]
    .filter(Boolean)
    .map((root) => path.resolve(String(root)));
  const writeRoots = [dataDir].filter(Boolean).map((root) => path.resolve(String(root)));

  function checkRead(target) {
    if (typeof target !== "string" && !Buffer.isBuffer(target)) return;
    const real = realTarget(String(target));
    if (!readRoots.some((root) => within(root, real))) {
      throw denial("read", real);
    }
  }

  function checkWrite(target) {
    if (typeof target !== "string" && !Buffer.isBuffer(target)) return;
    const real = realTarget(String(target));
    if (!writeRoots.some((root) => within(root, real))) {
      throw denial("write", real);
    }
  }

  function connectMode() {
    if (perms.has("net_connect_any")) return "any";
    if (perms.has("net_connect_local")) return "local";
    return null;
  }

  function checkConnection(host, port) {
    const mode = connectMode();
    if (!mode) throw denial("net.connect", `${host}:${port}`, "缺少 net_connect_local/any");
  }

  async function resolveHost(host) {
    const mode = connectMode();
    if (!mode) throw denial("net.connect", host, "缺少 net_connect_local/any");
    if (net.isIP(host)) {
      assertAddress(host, mode);
      return host;
    }
    let list;
    try {
      list = await dns.promises.lookup(host, { all: true, verbatim: true });
    } catch (e) {
      throw denial("dns", host, e.code || e.message);
    }
    if (!list.length) throw denial("dns", host, "无解析结果");
    for (const item of list) assertAddress(item.address, mode);
    return list[0].address;
  }

  // ---------------------------------------------------------------- fs 代理

  const fsProxy = { ...fs };
  const readSync = [
    "readFileSync",
    "readdirSync",
    "statSync",
    "lstatSync",
    "accessSync",
    "readlinkSync",
    "existsSync",
    "opendirSync",
    "statfsSync",
  ];
  for (const name of readSync) {
    const original = fs[name];
    if (typeof original !== "function") continue;
    fsProxy[name] = function (target, ...rest) {
      checkRead(target);
      return original.call(fs, target, ...rest);
    };
  }
  for (const name of [
    "readFile",
    "readdir",
    "stat",
    "lstat",
    "access",
    "readlink",
    "opendir",
    "statfs",
    "watch",
  ]) {
    const original = fs[name];
    if (typeof original !== "function") continue;
    fsProxy[name] = function (target, ...rest) {
      checkRead(target);
      return original.call(fs, target, ...rest);
    };
  }

  const writeSync = [
    "writeFileSync",
    "appendFileSync",
    "mkdirSync",
    "rmSync",
    "unlinkSync",
    "rmdirSync",
    "truncateSync",
    "chmodSync",
    "chownSync",
    "utimesSync",
    "mkdtempSync",
  ];
  for (const name of writeSync) {
    const original = fs[name];
    if (typeof original !== "function") continue;
    fsProxy[name] = function (target, ...rest) {
      checkWrite(target);
      return original.call(fs, target, ...rest);
    };
  }
  for (const name of [
    "writeFile",
    "appendFile",
    "mkdir",
    "rm",
    "unlink",
    "rmdir",
    "truncate",
    "chmod",
    "chown",
    "utimes",
    "mkdtemp",
  ]) {
    const original = fs[name];
    if (typeof original !== "function") continue;
    fsProxy[name] = function (target, ...rest) {
      checkWrite(target);
      return original.call(fs, target, ...rest);
    };
  }

  for (const name of ["renameSync", "rename", "copyFileSync", "copyFile", "cpSync", "cp"]) {
    const original = fs[name];
    if (typeof original !== "function") continue;
    fsProxy[name] = function (source, destination, ...rest) {
      checkRead(source);
      checkWrite(destination);
      return original.call(fs, source, destination, ...rest);
    };
  }

  for (const name of ["createReadStream", "createWriteStream"]) {
    const original = fs[name];
    if (typeof original !== "function") continue;
    fsProxy[name] = function (target, ...rest) {
      if (name === "createReadStream") checkRead(target);
      else checkWrite(target);
      return original.call(fs, target, ...rest);
    };
  }

  // open 的 flags 决定读还是写；同时按两种路径检查，宁可多拒一次。
  for (const name of ["openSync", "open"]) {
    const original = fs[name];
    if (typeof original !== "function") continue;
    fsProxy[name] = function (target, flags, ...rest) {
      const wantsWrite =
        typeof flags === "string"
          ? WRITE_FLAGS.some((mark) => flags.includes(mark))
          : (flags & (fs.constants.O_WRONLY | fs.constants.O_RDWR | fs.constants.O_CREAT | fs.constants.O_APPEND | fs.constants.O_TRUNC)) !== 0;
      if (wantsWrite) checkWrite(target);
      else checkRead(target);
      return original.call(fs, target, flags, ...rest);
    };
  }

  const fspProxy = { ...fsp };
  for (const name of [
    "readFile",
    "readdir",
    "stat",
    "lstat",
    "access",
    "readlink",
    "opendir",
    "readlink",
  ]) {
    const original = fsp[name];
    if (typeof original !== "function") continue;
    fspProxy[name] = async function (target, ...rest) {
      checkRead(target);
      return original.call(fsp, target, ...rest);
    };
  }
  for (const name of [
    "writeFile",
    "appendFile",
    "mkdir",
    "rm",
    "unlink",
    "rmdir",
    "truncate",
    "chmod",
    "chown",
    "utimes",
    "mkdtemp",
  ]) {
    const original = fsp[name];
    if (typeof original !== "function") continue;
    fspProxy[name] = async function (target, ...rest) {
      checkWrite(target);
      return original.call(fsp, target, ...rest);
    };
  }
  for (const name of ["rename", "copyFile", "cp"]) {
    const original = fsp[name];
    if (typeof original !== "function") continue;
    fspProxy[name] = async function (source, destination, ...rest) {
      checkRead(source);
      checkWrite(destination);
      return original.call(fsp, source, destination, ...rest);
    };
  }
  fsProxy.promises = fspProxy;

  // ---------------------------------------------------------------- net 代理

  function parseConnectArgs(args) {
    if (args[0] && typeof args[0] === "object") {
      return {
        host: args[0].host || "127.0.0.1",
        port: args[0].port,
        path: args[0].path,
      };
    }
    if (typeof args[0] === "string" && !/^\d+$/.test(args[0])) {
      return { path: args[0] };
    }
    return {
      host: typeof args[1] === "string" ? args[1] : "127.0.0.1",
      port: args[0],
    };
  }

  function rewriteHost(args, ip) {
    if (args[0] && typeof args[0] === "object") {
      return [{ ...args[0], host: ip }, ...args.slice(1)];
    }
    const next = [...args];
    next[1] = ip;
    return next;
  }

  const originalSocketConnect = net.Socket.prototype.connect;
  net.Socket.prototype.connect = function (...args) {
    const target = parseConnectArgs(args);
    if (target.path) {
      const error = denial("net.connect", String(target.path), "不支持 Unix socket");
      process.nextTick(() => this.destroy(error));
      return this;
    }
    checkConnection(target.host, target.port);
    if (net.isIP(target.host)) {
      try {
        const mode = connectMode();
        assertAddress(target.host, mode);
      } catch (error) {
        process.nextTick(() => this.destroy(error));
        return this;
      }
      return originalSocketConnect.apply(this, args);
    }
    resolveHost(target.host)
      .then((ip) => originalSocketConnect.apply(this, rewriteHost(args, ip)))
      .catch((error) => process.nextTick(() => this.destroy(error)));
    return this;
  };

  function parseListenArgs(args) {
    if (args[0] && typeof args[0] === "object") {
      return { host: args[0].host, port: args[0].port, path: args[0].path };
    }
    if (typeof args[0] === "string" && !/^\d+$/.test(args[0])) {
      return { path: args[0] };
    }
    return { port: args[0], host: typeof args[1] === "string" ? args[1] : "" };
  }

  const originalListen = net.Server.prototype.listen;
  net.Server.prototype.listen = function (...args) {
    const target = parseListenArgs(args);
    if (target.path) {
      throw denial("net.listen", String(target.path), "不支持 Unix socket");
    }
    const host = target.host || "0.0.0.0";
    const loopback = host === "localhost" || LOOPBACK_V4.test(host) || LOOPBACK_V6.test(host);
    const needed = loopback ? "net_listen_local" : "net_listen_public";
    if (!perms.has(needed)) throw denial("net.listen", `${host}:${target.port}`, `缺少 ${needed}`);
    return originalListen.apply(this, args);
  };

  const netProxy = {
    ...net,
    connect: (...args) => {
      const socket = new net.Socket();
      socket.connect(...args);
      return socket;
    },
    createConnection: (...args) => {
      const socket = new net.Socket();
      socket.connect(...args);
      return socket;
    },
  };

  // ---------------------------------------------------------------- dgram 代理

  function parseBind(args) {
    if (args[0] && typeof args[0] === "object") {
      return { port: args[0].port, address: args[0].address || "" };
    }
    return { port: args[0], address: typeof args[1] === "string" ? args[1] : "" };
  }

  const originalDgramBind = dgram.Socket.prototype.bind;
  dgram.Socket.prototype.bind = function (...args) {
    if (!perms.has("net_udp")) throw denial("dgram.bind", "缺少 net_udp");
    const target = parseBind(args);
    const address = target.address || "0.0.0.0";
    const loopback = LOOPBACK_V4.test(address) || LOOPBACK_V6.test(address);
    const needed = loopback ? "net_listen_local" : "net_listen_public";
    if (!perms.has(needed)) throw denial("dgram.bind", address, `缺少 ${needed}`);
    return originalDgramBind.apply(this, args);
  };

  const originalDgramSend = dgram.Socket.prototype.send;
  dgram.Socket.prototype.send = function (message, ...args) {
    if (!perms.has("net_udp")) throw denial("dgram.send", "缺少 net_udp");
    const port = typeof args[0] === "number" ? args[0] : args[0]?.port;
    const address = typeof args[1] === "string" ? args[1] : args[0]?.address;
    if (address) {
      try {
        assertAddress(address, connectMode() || "any");
      } catch (error) {
        process.nextTick(() => this.emit("error", error));
        return this;
      }
    }
    return originalDgramSend.call(this, message, ...args);
  };

  const originalDgramConnect = dgram.Socket.prototype.connect;
  dgram.Socket.prototype.connect = function (port, address, ...rest) {
    if (!perms.has("net_udp")) throw denial("dgram.connect", "缺少 net_udp");
    if (address) {
      try {
        assertAddress(address, connectMode() || "any");
      } catch (error) {
        process.nextTick(() => this.emit("error", error));
        return this;
      }
    }
    return originalDgramConnect.call(this, port, address, ...rest);
  };

  // ---------------------------------------------------------------- 模块门禁

  function deniedModule(name) {
    return new Proxy(
      {},
      {
        get() {
          throw denial("require", name, "engine=host v1 不代理该模块");
        },
      },
    );
  }

  const blocked = {
    tls: true,
    http: true,
    https: true,
    http2: true,
    child_process: true,
    worker_threads: true,
  };

  const originalLoad = Module._load;
  Module._load = function (request, parent, isMain) {
    const name = String(request).replace(/^node:/, "");
    if (name === "fs") return fsProxy;
    if (name === "fs/promises") return fspProxy;
    if (name === "net") return netProxy;
    if (name === "dgram") return { ...dgram, Socket: dgram.Socket };
    if (blocked[name]) return deniedModule(name);
    return originalLoad.call(this, request, parent, isMain);
  };

  return { checkRead, checkWrite, perms, sandbox };
}

module.exports = { install };