<script setup lang="ts">
import { onMounted, ref } from "vue";
import FieldRow from "../../components/ui/FieldRow.vue";
import SettingCard from "../../components/ui/SettingCard.vue";
import { useSettings } from "../../composables/useSettings";
import {
  getPluginNodeHost,
  getPluginNodeRuntime,
  installPluginNodeRuntime,
  restartPluginNodeHost,
} from "../../lib/api/plugin";
import type {
  PluginNodeHostStatus,
  PluginNodeRuntimeStatus,
} from "../../lib/api/types";

/**
 * 插件运行参数（B7 新增分区）。
 *
 * 握手超时与网关并发上限此前是 `plugin/session/handshake.rs` 与
 * `plugin/gateway.rs` 里的常量：机器慢或插件多时，用户只能看着失败。
 * 现在可调，改动对**新连接**生效（存量连接不受影响）。
 */
const settings = useSettings();
const state = settings.state;

const node = ref<PluginNodeRuntimeStatus | null>(null);
const host = ref<PluginNodeHostStatus | null>(null);
const busy = ref(false);
const error = ref<string | null>(null);

async function loadNodeHost() {
  try {
    [node.value, host.value] = await Promise.all([
      getPluginNodeRuntime(),
      getPluginNodeHost(),
    ]);
    error.value = null;
  } catch (e) {
    error.value = String(e);
  }
}

async function installNode() {
  busy.value = true;
  error.value = null;
  try {
    await installPluginNodeRuntime();
    await loadNodeHost();
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

async function restartHost() {
  busy.value = true;
  error.value = null;
  try {
    host.value = await restartPluginNodeHost();
  } catch (e) {
    error.value = String(e);
  } finally {
    busy.value = false;
  }
}

onMounted(loadNodeHost);

function valueOf(e: Event): number {
  const v = (e.target as HTMLElement & { value?: number }).value;
  return typeof v === "number" ? v : 0;
}

function onHandshake(e: Event) {
  const value = Math.min(60, Math.max(5, Math.round(valueOf(e))));
  settings.patch({ plugin_handshake_timeout: value }, { silent: true });
}

function onInflight(e: Event) {
  const value = Math.min(128, Math.max(4, Math.round(valueOf(e))));
  settings.patch({ gateway_max_inflight: value }, { silent: true });
}

function commit() {
  void settings.saveNow();
}
</script>

<template>
  <div class="scroll-area">
    <SettingCard
      icon="extension"
      title="插件运行"
      desc="插件握手等待与网关并发上限。改动对新建立的连接生效"
      wide
    >
      <FieldRow label="握手超时">
        <div class="slider-row">
          <m3e-slider class="slider-row__slider" :min="5" :max="60" :step="5">
            <m3e-slider-thumb
              :value="state.plugin_handshake_timeout"
              @input="onHandshake"
              @change="commit"
            />
          </m3e-slider>
          <span class="slider-row__value mono">
            {{ Math.round(state.plugin_handshake_timeout) }}s
          </span>
        </div>
      </FieldRow>
      <p class="hint">插件冷启动较慢（尤其机械硬盘）时可调大，避免误判为握手失败。</p>

      <FieldRow label="网关并发上限">
        <div class="slider-row">
          <m3e-slider class="slider-row__slider" :min="4" :max="128" :step="4">
            <m3e-slider-thumb
              :value="state.gateway_max_inflight"
              @input="onInflight"
              @change="commit"
            />
          </m3e-slider>
          <span class="slider-row__value mono">
            {{ Math.round(state.gateway_max_inflight) }}
          </span>
        </div>
      </FieldRow>
      <p class="hint">同时处理的插件连接数；超过上限的连接会被直接拒绝，不排队。</p>
    </SettingCard>

    <SettingCard
      icon="memory"
      title="Node Host"
      desc="engine=host 插件的统一运行时。Host 按需拉起，退出时连同 worker 一起收掉"
      wide
    >
      <FieldRow label="Host 进程">
        <span class="status-value mono">
          {{ host?.running ? "运行中" : host?.enabled ? "未启动（按需拉起）" : "已禁用" }}
        </span>
      </FieldRow>
      <FieldRow label="Node 运行时">
        <span class="status-value mono">
          {{ node?.installed ? node.version || "已安装（版本未知）" : "未安装" }}
        </span>
      </FieldRow>
      <FieldRow label="运行时来源">
        <span class="status-value mono">
          {{ node?.source === "dev-override" ? "开发覆盖" : node?.source === "installed" ? "已安装" : "缺失" }}
        </span>
      </FieldRow>
      <FieldRow label="协议 / worker">
        <span class="status-value mono">
          v{{ host?.protocol ?? "—" }} · {{ host?.activePlugins.length ?? 0 }} 个活跃
        </span>
      </FieldRow>
      <FieldRow v-if="host?.lastError" label="最近错误">
        <span class="status-value status-value--error">{{ host.lastError }}</span>
      </FieldRow>

      <div class="host-actions">
        <m3e-button
          v-if="node && !node.installed"
          size="small"
          variant="filled"
          :disabled="busy"
          @click="installNode"
        >
          安装 Node 运行时
        </m3e-button>
        <m3e-button size="small" variant="tonal" :disabled="busy" @click="restartHost">
          重启 Host
        </m3e-button>
        <m3e-button size="small" :disabled="busy" @click="loadNodeHost">刷新</m3e-button>
      </div>
      <p v-if="error" class="hint hint--error">{{ error }}</p>
      <p class="hint">
        Host 运行时是官方 Node LTS（SHA256 校验 + 原子替换）。旧 Bun 轨道继续保留，
        两套运行时互不影响。
      </p>
    </SettingCard>
  </div>
</template>

<style scoped>
.slider-row {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
  width: 220px;
  max-width: 40vw;
}

.slider-row__slider {
  flex: 1;
  min-width: 0;
}

.slider-row__value {
  width: 48px;
  text-align: right;
  color: var(--text-secondary);
}

.hint {
  font-size: var(--fs-label);
  color: var(--text-muted);
  line-height: var(--lh-normal);
}

.hint--error {
  color: var(--color-error);
}

.status-value {
  color: var(--text-secondary);
  word-break: break-all;
}

.status-value--error {
  color: var(--color-error);
}

.host-actions {
  display: flex;
  flex-wrap: wrap;
  gap: var(--sp-2);
  margin-top: var(--sp-3);
}
</style>
