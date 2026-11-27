<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useI18n } from "vue-i18n";

import InfoBar from "../../components/ui/InfoBar.vue";
import SettingCard from "../../components/ui/SettingCard.vue";
import { IpcError, errorMessage } from "../../ipc/client";
import { useAccountStore } from "../../stores/account";

/**
 * 账号分区：棱镜 Prism 在线账号的登录 / 退出。
 *
 * 授权在**系统浏览器**里完成，本机只在 `127.0.0.1` 的临时端口上收一次回调
 * （后端 `domain/account/oauth.rs`）。因此这里要如实告诉用户"去浏览器里操作"，
 * 而不是假装一个内嵌登录框。
 *
 * 玩家名与离线 UUID 仍在「通用」里维护：登录不改它们。
 */
const { t } = useI18n();
const account = useAccountStore();

const error = ref("");
const busy = ref(false);

const initial = computed(() =>
  (account.session?.username ?? "?").slice(0, 1).toUpperCase(),
);

onMounted(async () => {
  try {
    await account.loadSession();
  } catch (e) {
    error.value = errorMessage(e);
  }
});

async function startLogin() {
  // 双击防抖：后端只允许一次授权在等，重复发起只会得到一个"已有登录进行中"的错误。
  if (account.loggingIn) return;
  error.value = "";
  try {
    await account.login();
  } catch (e) {
    // 用户主动取消（点了「取消」或在账号中心拒绝）不是错误，不弹红条。
    if (e instanceof IpcError && (e.code === "login-cancelled" || e.code === "login-denied")) {
      return;
    }
    error.value = errorMessage(e);
  }
}

async function cancelLogin() {
  await account.cancelLogin();
}

async function logout() {
  error.value = "";
  busy.value = true;
  try {
    await account.logout();
  } catch (e) {
    error.value = errorMessage(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="scroll-area">
    <SettingCard
      icon="person"
      :title="t('account.title')"
      :desc="t('account.desc')"
      wide
    >
      <InfoBar v-if="error" kind="danger" :text="error" />

      <!-- 未登录 / 正在等浏览器 -->
      <div v-if="!account.session" class="signin">
        <p class="hint">
          {{ account.loggingIn ? t("account.waiting") : t("account.signedOut") }}
        </p>
        <div class="actions">
          <m3e-button v-if="!account.loggingIn" variant="filled" @click="startLogin">
            {{ t("account.login") }}
          </m3e-button>
          <m3e-button v-else variant="outlined" @click="cancelLogin">
            {{ t("common.cancel") }}
          </m3e-button>
        </div>
      </div>

      <!-- 已登录 -->
      <div v-else class="signed">
        <div class="signed__head">
          <span class="signed__avatar">{{ initial }}</span>
          <div class="signed__who">
            <div class="signed__name">{{ account.session.username }}</div>
            <div v-if="account.session.email" class="signed__meta">
              {{ account.session.email }}
            </div>
            <div class="signed__meta">
              {{ t("account.siteLabel") }} · <span class="mono">{{ account.session.site }}</span>
            </div>
          </div>
        </div>
        <div class="actions">
          <m3e-button variant="outlined" :disabled="busy" @click="logout">
            {{ t("account.logout") }}
          </m3e-button>
        </div>
        <p class="hint">{{ t("account.offlineNote") }}</p>
        <p class="hint">{{ t("account.tokenNote") }}</p>
      </div>
    </SettingCard>
  </div>
</template>

<style scoped>
.scroll-area {
  display: flex;
  flex-direction: column;
  gap: var(--sp-4);
}

.signin,
.signed {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
  max-width: 560px;
}

.signed__head {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
}

.signed__avatar {
  width: 44px;
  height: 44px;
  flex: none;
  display: grid;
  place-items: center;
  border-radius: 50%;
  background: var(--primary-container);
  color: var(--on-primary-container);
  font-size: var(--fs-title);
  font-weight: var(--fw-semibold);
}

.signed__who {
  min-width: 0;
}

.signed__name {
  font-size: var(--fs-title);
  font-weight: var(--fw-semibold);
  color: var(--text-primary);
  line-height: var(--lh-tight);
}

.signed__meta {
  font-size: var(--fs-label);
  color: var(--text-muted);
  word-break: break-all;
}

.actions {
  display: flex;
  gap: var(--sp-2);
}

.hint {
  margin: 0;
  font-size: var(--fs-label);
  color: var(--text-muted);
  line-height: var(--lh-normal);
}

.mono {
  font-family: var(--font-mono, ui-monospace, SFMono-Regular, Menlo, monospace);
}
</style>
