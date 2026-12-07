import { createApp } from 'vue'
import App from './App.vue'
import { applyTheme, resolveInitialThemeFromSearch } from './shared/theme'
import type { ThemePalette, ThemePreference } from './shared/domain'
import './styles/manager.css'

function startManager(): void {
  const initial = resolveInitialThemeFromSearch(window.location.search)
  let theme: ThemePreference = initial.theme ?? 'dark'
  let palette: ThemePalette = initial.palette ?? 'minimal'
  applyTheme(theme, palette)
  createApp(App).mount('#app')

  void window.desktop.getSettings().then(settings => {
    theme = settings.theme ?? theme
    palette = settings.palette ?? palette
    applyTheme(theme, palette)
  }).catch(() => {
    // Keep the initial palette if settings cannot be read during startup.
  })
}

startManager()
