import { createApp } from 'vue'
import App from './App.vue'
import { applyTheme } from './shared/theme'
import type { ThemePalette, ThemePreference } from './shared/domain'
import './styles/manager.css'

async function startManager(): Promise<void> {
  let theme: ThemePreference = 'dark'
  let palette: ThemePalette = 'minimal'
  try {
    const [themeResult, settingsResult] = await Promise.allSettled([
      window.desktop.getThemePreference(),
      window.desktop.getSettings(),
    ])
    if (themeResult.status === 'fulfilled') theme = themeResult.value
    if (settingsResult.status === 'fulfilled') {
      theme = settingsResult.value.theme ?? theme
      palette = settingsResult.value.palette ?? 'minimal'
    }
  } catch {
    // Keep the default palette if settings cannot be read during startup.
  }
  applyTheme(theme, palette)
  createApp(App).mount('#app')
}

void startManager()
