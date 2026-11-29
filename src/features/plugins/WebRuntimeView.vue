<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { X } from '@lucide/vue'

const props = defineProps<{ generation: number; title?: string }>()
const surface = ref<HTMLElement | null>(null)
let observer: ResizeObserver | undefined

function publishBounds(): void {
  const element = surface.value
  if (!element) return
  const rect = element.getBoundingClientRect()
  window.desktop.webRuntime.setBounds({ x: rect.x, y: rect.y, width: rect.width, height: rect.height })
}

function closeRuntime(): void { window.desktop.webRuntime.close(props.generation) }

watch(() => props.generation, () => { void nextTick(publishBounds) })

onMounted(() => {
  publishBounds()
  if (surface.value) {
    observer = new ResizeObserver(publishBounds)
    observer.observe(surface.value)
  }
  window.addEventListener('resize', publishBounds)
})

onBeforeUnmount(() => {
  observer?.disconnect()
  window.removeEventListener('resize', publishBounds)
  window.desktop.webRuntime.close(props.generation)
})
</script>

<template>
  <section class="web-runtime-page wr-shell">
    <header class="web-runtime-toolbar wr-toolbar">
      <div class="web-runtime-heading row-copy">
        <span class="status-dot" aria-hidden="true"></span>
        <div class="wr-copy">
          <h1 class="row-title truncate">{{ title || 'Web 插件' }}</h1>
          <p class="row-desc truncate">Electron WebContentsView 宿主沙盒视口 · 隔离运行</p>
        </div>
      </div>
      <div class="row-ctrl">
        <button class="wt-btn-danger secondary-button" type="button" @click="closeRuntime">
          <X :size="14" />关闭功能
        </button>
      </div>
    </header>
    <div ref="surface" class="web-runtime-surface wr-surface" aria-label="Web Plugin 内容区域" />
  </section>
</template>

<style scoped>
.web-runtime-page {
  position: absolute;
  inset: 20px 30px 26px;
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  gap: 12px;
}

.wr-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  flex: 0 0 auto;
  padding: 10px 16px;
  border-radius: var(--r-card);
  background: var(--bg-card);
  border: 1px solid var(--card-border);
}

.web-runtime-heading {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
}

.web-runtime-heading .status-dot {
  background: var(--good);
}

.wr-copy {
  min-width: 0;
}

.wr-toolbar h1 {
  margin: 0;
  font-size: 13.5px;
  font-weight: 500;
}

.wr-toolbar p {
  margin: 1px 0 0;
  font-size: 12px;
  color: var(--text-secondary);
}

.wr-surface {
  position: relative;
  min-width: 0;
  min-height: 0;
  flex: 1;
  overflow: hidden;
  border-radius: var(--r-card);
  background: var(--bg-card);
  border: 1px solid var(--card-border);
}

@media (max-width: 640px) {
  .web-runtime-page {
    inset: 14px 16px 18px;
  }
}
</style>
