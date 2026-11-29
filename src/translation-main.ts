import { createApp } from 'vue'
import TranslationApp from './features/translation2/TranslationApp.vue'
import { applyTheme } from './shared/theme.ts'
import './styles/tokens.css'
import './styles/manager.css'

async function start(): Promise<void> {
  const bootstrap = await window.translation2.bootstrap()
  if (bootstrap.ok) applyTheme(bootstrap.data.theme, bootstrap.data.palette ?? 'minimal')
  createApp(TranslationApp, { initialBootstrap: bootstrap.ok ? bootstrap.data : null }).mount('#app')
  document.documentElement.dataset.translationReady = 'true'
  document.dispatchEvent(new Event('webtools-translation-ready'))
}

void start()
