// MC Link `engine=host` 插件 SDK 的类型声明。
//
// 这不是运行期库：`ctx` 由 Node Host 的 worker 注入，插件只导出 `apply(ctx, config)`。
// 把类型放进 SDK 是为了让作者在编辑器里拿到准确提示，而不是照文档手写 any。

export type JsonValue =
  | null
  | boolean
  | number
  | string
  | JsonValue[]
  | { [key: string]: JsonValue };

/** 核心下发的上下文（`ctx.context`）。 */
export interface PluginContext {
  role: string;
  game: {
    id?: string;
    name?: string;
    port?: number;
    transport?: string;
    [key: string]: unknown;
  } | null;
  room: {
    code?: string;
    host?: string;
    capacity?: number;
    password_protected?: boolean;
  } | null;
  members?: Array<{ name: string; kind: string; machine_id: string; is_self: boolean }>;
  peers: PeerInfo[];
}

/** `ctx.peerList()` 的元素。 */
export interface PeerInfo {
  plugin_id: string;
  kind: string;
  games: string[];
  endpoints: string[];
  version?: string;
  alive?: boolean;
}

/** `apply(ctx, config)` 的第二个参数。 */
export interface HostConfig {
  version: string;
  limits: {
    maxRpcPerSec: number;
    rpcTimeoutMs: number;
    maxFrameBytes: number;
  };
  sandbox: {
    fsRoots: string[];
    network: string;
    allowChildProcess: boolean;
  };
  permissions: string[];
}

/** 一次调用绑定的上下文。 */
export interface HandlerContext {
  readonly pluginId: string;
  readonly dataDir: string | null;
  readonly permissions: string[];
  readonly context: PluginContext;
  /** 本次调用来自哪枚插件（顶层调用为 `null`）。 */
  readonly from: string | null;
  /** peer 嵌套深度；继续转发时用它 +1。 */
  readonly depth: number;
  /** 带错误码的异常类；`throw new ctx.PluginError("forbidden", "…")`。 */
  readonly PluginError: typeof PluginError;

  /** 注册能力方法（`adapter.init` / `detector.scan` …）。 */
  handle<T = unknown, R = unknown>(
    method: string,
    handler: (params: T, ctx: HandlerContext) => R | Promise<R>,
  ): this;
  /** 注册 peer 方法（不得使用 `adapter.` 等保留前缀）。 */
  onPeer<T = unknown, R = unknown>(
    method: string,
    handler: (params: T, ctx: HandlerContext) => R | Promise<R>,
  ): this;

  onContext(handler: (context: PluginContext) => void): this;
  onEvent(topic: string, handler: (data: unknown) => void): this;
  onPeerEvent(
    handler: (
      data: { from: string | null; topic: string; data: unknown },
      ctx: HandlerContext,
    ) => void,
  ): this;
  onShutdown(handler: (reason: string) => void): this;

  emit(topic: string, data?: unknown): void;
  log(level: "debug" | "info" | "warn" | "error", message: string, extra?: object): void;

  peerList(): Promise<PeerInfo[]>;
  peerCall(
    to: string,
    method: string,
    params?: unknown,
    options?: PeerCallOptions,
  ): Promise<unknown>;
  peerPublish(topic: string, data?: unknown, to?: string): Promise<unknown>;

  /** 拉起游戏由 Rust 校验游戏画像与 `proc_spawn_game`；v1 返回 `not_supported`。 */
  game: {
    launch(params?: Record<string, unknown>): Promise<unknown>;
  };
}

export interface PeerCallOptions {
  /** 目标未连接时是否请求 Host 拉起。 */
  launch?: boolean;
  /** 超时，默认 10000；核心夹取 100–30000。 */
  timeoutMs?: number;
  /** 一般不手填：默认是当前 `ctx.depth + 1`。 */
  depth?: number;
}

/** `apply` 的返回值：可选的清理函数（stop/崩溃时调用）。 */
export type Cleanup = () => void | Promise<void>;

/** 插件入口模块（**必须是 CJS**）。 */
export interface HostPluginModule {
  apply(ctx: HandlerContext, config: HostConfig): Cleanup | void | Promise<Cleanup | void>;
}

/** 插件可抛出的带错误码异常（Host 原样回传给 Rust）。 */
export declare class PluginError extends Error {
  constructor(code: string, message: string, data?: unknown);
  readonly code: string;
  readonly data?: unknown;
}