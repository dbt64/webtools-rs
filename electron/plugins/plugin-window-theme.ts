import type { ThemePalette, ThemePreference } from '../../src/shared/domain.ts'

export interface PluginWindowTheme {
  readonly scheme: 'light' | 'dark'
  readonly palette: ThemePalette
  readonly backgroundColor: string
  readonly css: string
}

export interface PluginThemeSource {
  readonly current: PluginWindowTheme
  subscribe(listener: (theme: PluginWindowTheme) => void): () => void
}

interface PaletteSpec {
  readonly colors: readonly string[]
  readonly radiusCard: string
  readonly radiusCtrl: string
  readonly actionRadius: string
  readonly fontFamily: string
}

const MINIMAL_FONT = "'DM Sans', 'Geist', 'Segoe UI Variable', 'Segoe UI', 'PingFang SC', 'Microsoft YaHei UI', 'Noto Sans SC', sans-serif"
const FLUENZY_FONT = "'Nunito', 'Segoe UI Variable', 'Segoe UI', 'PingFang SC', 'Microsoft YaHei UI', 'Noto Sans SC', sans-serif"

// Fixed semantic values only: no plugin input, element styles or component CSS.
function buildTheme(scheme: 'light' | 'dark', palette: ThemePalette, spec: PaletteSpec): PluginWindowTheme {
  const names = ['background', 'surface', 'surface-raised', 'text', 'muted', 'border', 'accent', 'accent-foreground']
  const chrome = [
    '--webtools-window-chrome-height: 44px',
    '--webtools-window-chrome-start-padding: 14px',
    '--webtools-window-chrome-end-padding: 8px',
    '--webtools-window-chrome-action-size: 30px',
    `--webtools-window-chrome-action-radius: ${spec.actionRadius}`,
    '--webtools-window-chrome-action-gap: 6px',
    '--webtools-window-chrome-identity-height: 30px',
    '--webtools-window-chrome-identity-padding: 0 8px 0 9px',
    '--webtools-window-chrome-identity-gap: 8px',
    '--webtools-window-chrome-icon-size: 20px',
    '--webtools-window-chrome-font-size: 13px',
    '--webtools-window-chrome-background: var(--webtools-color-surface)',
    '--webtools-window-chrome-border: var(--webtools-color-border)',
    '--webtools-window-chrome-identity-background: var(--webtools-color-surface-raised)',
  ]
  const extras = [
    `--webtools-palette: ${palette}`,
    `--webtools-radius-card: ${spec.radiusCard}`,
    `--webtools-radius-ctrl: ${spec.radiusCtrl}`,
    `--webtools-font-family: ${spec.fontFamily}`,
  ]
  return Object.freeze({
    scheme,
    palette,
    backgroundColor: spec.colors[0],
    css: `:root { --webtools-color-scheme: ${scheme}; ${
      names.map((name, index) => `--webtools-color-${name}: ${spec.colors[index]};`).join(' ')
    } ${extras.join('; ')}; ${chrome.join('; ')}; }`,
  })
}

const presets: Record<ThemePalette, Record<'light' | 'dark', PluginWindowTheme>> = {
  minimal: {
    light: buildTheme('light', 'minimal', {
      colors: ['#ffffff', '#fdfdfd', '#f4f4f5', '#0f0f0f', '#666666', '#e8e8e8', '#171717', '#fafafa'],
      radiusCard: '14px',
      radiusCtrl: '10px',
      actionRadius: '7px',
      fontFamily: MINIMAL_FONT,
    }),
    dark: buildTheme('dark', 'minimal', {
      colors: ['#171717', '#121212', '#1d1d1d', '#f5f5f5', '#9a9a9a', '#282828', '#e5e5e5', '#171717'],
      radiusCard: '14px',
      radiusCtrl: '10px',
      actionRadius: '7px',
      fontFamily: MINIMAL_FONT,
    }),
  },
  fluenzy: {
    light: buildTheme('light', 'fluenzy', {
      colors: ['#ffffff', '#ffffff', '#f5f5f5', '#0a0a0a', '#737373', '#e5e5e5', '#171717', '#fafafa'],
      radiusCard: '10px',
      radiusCtrl: '8px',
      actionRadius: '8px',
      fontFamily: FLUENZY_FONT,
    }),
    dark: buildTheme('dark', 'fluenzy', {
      colors: ['#18181b', '#1f1f23', '#242429', '#fafafa', '#a1a1a1', '#282828', '#f8fafc', '#171717'],
      radiusCard: '10px',
      radiusCtrl: '8px',
      actionRadius: '8px',
      fontFamily: FLUENZY_FONT,
    }),
  },
}

export function resolvePluginWindowTheme(
  preference: ThemePreference,
  systemDark: boolean,
  palette: ThemePalette = 'minimal',
): PluginWindowTheme {
  const scheme = (preference === 'system' ? systemDark : preference === 'dark') ? 'dark' : 'light'
  const resolvedPalette: ThemePalette = palette === 'fluenzy' ? 'fluenzy' : 'minimal'
  return presets[resolvedPalette][scheme]
}
