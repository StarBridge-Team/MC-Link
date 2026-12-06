/**
 * 账号（每窗口一份投影，权威在 Rust）。
 *
 * - 离线账号：`Setting/account.yml` —— 玩家名 + 离线 UUID；
 * - 在线账号：`Setting/account-auth.yml` —— 棱镜 Prism 会话（访问令牌不离开后端）。
 *
 * 两者互不影响：登录不改玩家名，改名也不打断在线会话。
 *
 * # 迁移
 *
 * 0.5.x 把玩家名只存在 `localStorage`（`KEYS.playerName`），后端 `account.yml`
 * 从未被写过。首次 `load()` 读到"没有账号"时，把老值注册进去——否则升级后
 * 玩家名会凭空消失。`KEYS.playerName` 从此**只读不写**。
 */
import { ref } from "vue";
import { defineStore } from "pinia";

import { errorMessage } from "../ipc/client";
import {
  accountGet,
  accountLogin,
  accountLoginCancel,
  accountLogout,
  accountRegister,
  accountSessionGet,
  type AccountSession,
  type OfflineAccount,
} from "../lib/api/account";
import { KEYS, local } from "../lib/persist";

export const useAccountStore = defineStore("account", () => {
  const account = ref<OfflineAccount | null>(null);
  const loaded = ref(false);

  const session = ref<AccountSession | null>(null);
  const sessionLoaded = ref(false);
  /** 是否正在等浏览器完成授权（决定界面显示"登录"还是"取消"）。 */
  const loggingIn = ref(false);

  async function load(): Promise<OfflineAccount | null> {
    if (loaded.value) return account.value;
    try {
      account.value = await accountGet();
      if (!account.value) {
        const legacy = local.getString(KEYS.playerName).trim();
        if (legacy) {
          account.value = await accountRegister(legacy);
        }
      }
    } catch (e) {
      // 读不到就当没注册：界面会要求填名字，比让联机带着空身份发出去好。
      console.warn("[account] 读取账号失败", errorMessage(e));
      account.value = null;
    } finally {
      loaded.value = true;
    }
    return account.value;
  }

  async function register(name: string): Promise<OfflineAccount> {
    const next = await accountRegister(name);
    account.value = next;
    loaded.value = true;
    return next;
  }

  /**
   * 应用后端广播的会话（由 `ipc/bridge.ts` 这个唯一订阅点调用）。
   *
   * 登录可能发生在另一个窗口（例如设置窗口），每个窗口各持一份投影，
   * 只靠"打开时读一次"会让别的窗口一直显示旧状态。
   */
  function applySession(next: AccountSession | null): void {
    session.value = next;
    sessionLoaded.value = true;
  }

  /** 读取在线会话（只读本地缓存，不发网络请求）。 */
  async function loadSession(): Promise<AccountSession | null> {
    if (sessionLoaded.value) return session.value;
    try {
      session.value = await accountSessionGet();
    } catch (e) {
      console.warn("[account] 读取在线会话失败", errorMessage(e));
      session.value = null;
    } finally {
      sessionLoaded.value = true;
    }
    return session.value;
  }

  /**
   * 发起在线登录。会一直等到浏览器里完成授权（最长三分钟）。
   *
   * 失败时抛 `IpcError`：`login-cancelled` 表示被 {@link cancelLogin} 取消，
   * `login-denied` 表示用户在账号中心点了取消。
   */
  async function login(): Promise<AccountSession> {
    if (loggingIn.value) throw new Error("已有一次登录正在进行");
    loggingIn.value = true;
    try {
      const next = await accountLogin();
      session.value = next;
      sessionLoaded.value = true;
      return next;
    } finally {
      loggingIn.value = false;
    }
  }

  /** 取消等待中的授权。没有进行中的授权时什么也不做。 */
  async function cancelLogin(): Promise<void> {
    try {
      await accountLoginCancel();
    } catch (e) {
      console.warn("[account] 取消登录失败", errorMessage(e));
    }
  }

  /** 退出在线账号：本地会话与令牌一起删除。 */
  async function logout(): Promise<void> {
    await accountLogout();
    session.value = null;
    sessionLoaded.value = true;
  }

  /** 联机时使用的展示名。没注册过时的兜底值。 */
  function displayName(): string {
    return account.value?.name || "Player";
  }

  return {
    account,
    loaded,
    session,
    sessionLoaded,
    loggingIn,
    applySession,
    load,
    register,
    loadSession,
    login,
    cancelLogin,
    logout,
    displayName,
  };
});
