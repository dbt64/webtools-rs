import test from 'node:test'
import assert from 'node:assert/strict'
import { resolvePluginWindowTheme } from './plugin-window-theme.ts'

test('explicit plugin themes ignore the system setting; system tracks it across palettes', () => {
  for (const [preference, systemDark, palette, scheme, background] of [
    ['light', true, 'minimal', 'light', '#ffffff'], ['dark', false, 'minimal', 'dark', '#171717'],
    ['system', true, 'minimal', 'dark', '#171717'], ['system', false, 'minimal', 'light', '#ffffff'],
    ['light', true, 'fluenzy', 'light', '#ffffff'], ['dark', false, 'fluenzy', 'dark', '#18181b'],
    ['system', true, 'fluenzy', 'dark', '#18181b'], ['system', false, 'fluenzy', 'light', '#ffffff'],
  ]) {
    const theme = resolvePluginWindowTheme(preference, systemDark, palette)
    assert.equal(theme.scheme, scheme)
    assert.equal(theme.palette, palette)
    assert.equal(theme.backgroundColor, background)
  }
})

test('Host CSS provides expected color, palette, radius and font variables without page/control styling', () => {
  const colorNames = ['scheme', 'background', 'surface', 'surface-raised', 'text', 'muted', 'border', 'accent', 'accent-foreground']
  for (const palette of ['minimal', 'fluenzy']) {
    for (const scheme of ['light', 'dark']) {
      const { css } = resolvePluginWindowTheme(scheme, false, palette)
      assert.match(css, /^:root \{[^{}]+\}$/)
      for (const name of colorNames) {
        assert.match(css, new RegExp(`--webtools-color-${name}:\\s*(light|dark|#[0-9a-f]{6});`))
      }
      assert.ok(css.includes(`--webtools-color-scheme: ${scheme}`))
      assert.ok(css.includes(`--webtools-palette: ${palette}`))
      assert.ok(css.includes('--webtools-radius-card:'))
      assert.ok(css.includes('--webtools-radius-ctrl:'))
      assert.ok(css.includes('--webtools-font-family:'))
      assert.ok(css.includes('--webtools-window-chrome-height: 44px'))
    }
  }
})
