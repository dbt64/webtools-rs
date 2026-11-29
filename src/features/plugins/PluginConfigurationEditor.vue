<script setup lang="ts">
import { computed, onBeforeUnmount, reactive, watch } from 'vue'
import { RefreshCw } from '@lucide/vue'
import type { PluginConfigurationIdentity } from '../../shared/plugin-contracts.ts'
import { PluginConfigurationEditorModel } from './plugin-configuration-editor-model.ts'
import PluginSettingEditor from './PluginSettingEditor.vue'

const props = defineProps<{ identity: PluginConfigurationIdentity }>()
const emit = defineEmits<{ busy: [value: boolean]; dirty: [value: boolean] }>()
const model = reactive(new PluginConfigurationEditorModel(window.desktop.plugins))
const editing = computed(() => model.state?.status === 'ready' && !model.busy && !model.loading)
watch([() => props.identity.pluginId, () => props.identity.version, () => props.identity.hash], () => void model.select(props.identity), { immediate: true })
watch(() => model.busy, value => emit('busy', value), { immediate: true })
watch(() => model.dirty, value => emit('dirty', value), { immediate: true })
onBeforeUnmount(() => { model.dispose(); emit('busy', false); emit('dirty', false) })
function confirmLeave(): boolean {
  if (model.busy) return false
  return !model.dirty || window.confirm('放弃尚未保存的插件设置并离开当前页面？')
}
defineExpose({ confirmLeave })
function reload(): void {
  if (!model.dirty || window.confirm('放弃尚未保存的插件设置并重新读取？')) void model.select(props.identity)
}
</script>

<template>
  <div class="plugin-configuration-editor" :aria-busy="model.loading || model.busy">
    <p v-if="model.loading" class="configuration-note" role="status">正在读取插件设置…</p>
    <div v-else-if="model.state?.status === 'unavailable'" class="pd-empty-card">
      <div class="row-title">此插件没有声明可用配置</div>
      <p class="sec-sub">仅声明 Manifest 偏好的插件会在此生成配置表单；私有数据仍按规则保留。</p>
      <div class="row-ctrl">
        <button type="button" class="wt-btn-ghost text-button" :disabled="model.loading || model.busy" @click="reload"><RefreshCw :size="13" />重新读取设置</button>
      </div>
    </div>
    <template v-else-if="model.state">
      <div class="flex-row">
        <div class="row-copy">
          <p class="configuration-note">设置由 WebTools 管理，插件停用时也可以编辑。此处用于普通偏好，不用于保存密钥。</p>
        </div>
        <div class="row-ctrl">
          <button type="button" class="wt-btn-ghost text-button" :disabled="model.loading || model.busy" @click="reload"><RefreshCw :size="13" />重新读取设置</button>
        </div>
      </div>
      <p v-if="model.state.status === 'incompatible'" role="alert" class="inline-error configuration-error">保存的设置与当前插件版本不兼容，原文件仍已保留。确认恢复默认设置后可以重新编辑。</p>
      <div v-else-if="model.settings.length > 0" class="configuration-fields pd-panel">
        <PluginSettingEditor v-for="setting in model.settings" :key="setting.key" :setting="setting" :value="model.draft[setting.key]" :error="model.errors[setting.key]" :can-save="editing" :busy="model.busy" :show-save-button="false" :id-suffix="identity.pluginId" @update:value="model.draft[setting.key] = $event" />
      </div>
      <div v-else class="pd-empty-card">
        <div class="row-title">此插件暂未提供配置项</div>
      </div>
      <div class="configuration-actions row-ctrl">
        <button type="button" class="secondary-button wt-btn-sec" :disabled="model.busy" @click="model.reset()">恢复默认设置</button>
        <template v-if="model.state.status === 'ready'">
          <button type="button" class="secondary-button wt-btn-sec" :disabled="model.busy || !model.dirty" @click="model.cancel()">取消修改</button>
          <button type="button" class="primary-button wt-btn-pri" :disabled="!editing || !model.dirty || Object.keys(model.errors).length > 0" @click="model.save()">{{ model.busy ? '正在保存…' : '保存设置' }}</button>
        </template>
      </div>
    </template>
    <p v-if="model.message" :role="model.messageKind === 'error' ? 'alert' : 'status'" :class="model.messageKind === 'error' ? 'inline-error configuration-error' : 'configuration-note'">{{ model.message }}</p>
  </div>
</template>

<style scoped>
.plugin-configuration-editor {
  display: flex;
  flex-direction: column;
  gap: 14px;
  color: var(--text-primary);
  font-size: 13px;
}

.plugin-configuration-editor p {
  margin: 0;
  line-height: 1.55;
}

.configuration-note {
  color: var(--text-secondary);
  font-size: 12px;
}

.configuration-fields {
  display: flex;
  flex-direction: column;
}

.configuration-actions {
  justify-content: flex-end;
}

.configuration-error {
  color: var(--danger);
}
</style>
