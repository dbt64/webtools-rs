import type { ThemePalette, ThemePreference } from './domain'

let activeMediaQuery: MediaQueryList | undefined
let activeChangeHandler: ((event: MediaQueryListEvent) => void) | undefined

function setResolvedTheme(theme: 'light' | 'dark'): void {
  const root = document.documentElement
  root.dataset.theme = theme
  root.style.colorScheme = theme
}

function setResolvedPalette(palette: ThemePalette): void {
  const root = document.documentElement
  if (palette === 'fluenzy') {
    root.dataset.palette = 'fluenzy'
  } else {
    delete root.dataset.palette
  }
}

function isThemePreference(value: string | null): value is ThemePreference {
  return value === 'light' || value === 'dark' || value === 'system'
}

function isThemePalette(value: string | null): value is ThemePalette {
  return value === 'minimal' || value === 'fluenzy'
}

/** 从窗口 URL query 参数中同步解析主进程预注入的初始主题与调色板。 */
export function resolveInitialThemeFromSearch(search: string): { theme?: ThemePreference; palette?: ThemePalette } {
  try {
    const params = new URLSearchParams(search)
    const rawTheme = params.get('initialTheme')
    const rawPalette = params.get('initialPalette')
    return {
      ...(isThemePreference(rawTheme) ? { theme: rawTheme } : {}),
      ...(isThemePalette(rawPalette) ? { palette: rawPalette } : {}),
    }
  } catch {
    return {}
  }
}

/** Apply a saved theme preference and palette, tracking system changes only in system mode. */
export function applyTheme(theme: ThemePreference, palette?: ThemePalette): void {
  if (palette !== undefined) {
    setResolvedPalette(palette)
  }
  if (activeMediaQuery && activeChangeHandler) {
    activeMediaQuery.removeEventListener('change', activeChangeHandler)
  }
  activeMediaQuery = undefined
  activeChangeHandler = undefined

  if (theme !== 'system') {
    setResolvedTheme(theme)
    return
  }

  const mediaQuery = window.matchMedia('(prefers-color-scheme: dark)')
  const applySystemTheme = (event: MediaQueryList | MediaQueryListEvent) => {
    setResolvedTheme(event.matches ? 'dark' : 'light')
  }
  activeMediaQuery = mediaQuery
  activeChangeHandler = applySystemTheme
  mediaQuery.addEventListener('change', applySystemTheme)
  applySystemTheme(mediaQuery)
}
