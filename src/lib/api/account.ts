/**
 * 账号：离线玩家名（后端 `src-tauri/src/commands/account.rs`）+ 在线账号。
 *
 * # 两份数据不要混用
 *
 * - 离线账号（`account.yml`）：玩家名 + 后端按 Minecraft 离线模式算出的 UUID。
 *   UUID 只读——身份标识不能由前端决定。
 * - 在线账号（`account-auth.yml`）：棱镜 Prism 账号中心的会话。
 *   令牌留在后端，这里只拿 `AccountSession` 视图。
 */
import { call } from "../../ipc/client";

export interface OfflineAccount {
  name: string;
  uuid: string;
  createdAt: number;
}

/** 在线账号会话视图。**不含访问令牌**（令牌只在 Rust 侧）。 */
export interface AccountSession {
  username: string;
  email: string | null;
  uuid: string | null;
  /** 最近一次登录成功的时间（epoch ms）。 */
  loggedInAt: number;
  /** 令牌来自哪个账号站点。 */
  site: string;
}

/** 当前离线账号；从未注册过时为 `null`。 */
export function accountGet() {
  return call<OfflineAccount | null>("account_get");
}

/** 注册或改名。同名重复调用幂等（UUID 不变）。 */
export function accountRegister(name: string) {
  return call<OfflineAccount>("account_register", { name });
}

/** 当前在线账号；未登录时为 `null`。只读本地会话，不联网。 */
export function accountSessionGet() {
  return call<AccountSession | null>("account_session_get");
}

/**
 * 发起在线账号授权。
 *
 * 后端会打开系统浏览器，并在 `127.0.0.1` 的临时端口上等待回调。
 * 最长等待三分钟；期间可用 {@link accountLoginCancel} 取消。
 */
export function accountLogin() {
  return call<AccountSession>("account_login");
}

/** 取消正在等待的授权；没有进行中的授权时返回 `false`。 */
export function accountLoginCancel() {
  return call<boolean>("account_login_cancel");
}

/** 退出在线账号（删除本地会话）。 */
export function accountLogout() {
  return call<void>("account_logout");
}
