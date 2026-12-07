import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { runInNewContext } from 'node:vm'
import { stripTypeScriptTypes } from 'node:module'
import { resolvePluginWindowTheme } from '../plugins/plugin-window-theme.ts'

test('plugin-window.html keeps generic loading shell without business list skeleton and hides uninitialized icons', async () => {
  const html = await readFile(new URL('../../plugin-window.html', import.meta.url), 'utf8')
  assert.match(html, /<img id="plugin-window-icon"[^>]*hidden/)
  assert.match(html, /<img id="plugin-window-right-icon"[^>]*hidden/)
  assert.match(html, /<img id="plugin-window-loading-icon"[^>]*hidden/)
  assert.match(html, /class="loading-progress-bar"/)
  assert.match(html, /class="loading-stage"/)
  assert.match(html, /class="loading-mark"/)
  assert.match(html, /正在打开插件/)
})

test('plugin-window-chrome.css supports initial light/dark presets and smooth loading fade-out without hard display-none cut', async () => {
  const css = await readFile(new URL('./plugin-window-chrome.css', import.meta.url), 'utf8')
  assert.match(css, /@media \(prefers-color-scheme: light\)/)
  assert.match(css, /:root\[data-theme="light"\]/)
  assert.match(css, /:root\[data-palette="fluenzy"\]\[data-theme="light"\]/)
  assert.match(css, /#plugin-window-loading\s*\{[^}]*display:\s*flex;[^}]*transition:/)
  assert.match(css, /#plugin-window-loading\[hidden\]\s*\{[^}]*display:\s*flex;[^}]*opacity:\s*0;[^}]*visibility:\s*hidden;/)
  assert.match(css, /@media \(prefers-reduced-motion: reduce\)/)
})

function createMockElement(tagName = 'div') {
  const listeners = new Map()
  return {
    tagName,
    id: '',
    hidden: false,
    src: '',
    textContent: '',
    title: '',
    value: '',
    placeholder: '',
    dataset: {},
    style: {},
    attributes: new Map(),
    children: [],
    listeners,
    setAttribute(name, value) { this.attributes.set(name, String(value)) },
    getAttribute(name) { return this.attributes.get(name) ?? null },
    removeAttribute(name) { this.attributes.delete(name); if (name === 'hidden') this.hidden = false },
    toggleAttribute(name, force) {
      const next = force === undefined ? !this.attributes.has(name) : Boolean(force)
      if (next) { this.attributes.set(name, ''); if (name === 'hidden') this.hidden = true }
      else { this.attributes.delete(name); if (name === 'hidden') this.hidden = false }
      return next
    },
    addEventListener(type, listener) {
      const bucket = listeners.get(type) ?? []
      bucket.push(listener)
      listeners.set(type, bucket)
    },
    append(...nodes) { this.children.push(...nodes) },
    replaceChildren(...nodes) { this.children = [...nodes] },
    closest() { return null },
    focus() {},
    querySelector(selector) {
      if (selector === '.maximize-icon') return this._maxIcon
      if (selector === '.restore-icon') return this._restoreIcon
      if (selector === '.menu-icon-attached') return this._menuAttached
      if (selector === '.menu-icon-detached') return this._menuDetached
      return null
    },
  }
}

test('plugin-window-chrome.ts applies initial query theme immediately, avoids redundant style writes, and settles loading state cleanly', async () => {
  const raw = await readFile(new URL('./plugin-window-chrome.ts', import.meta.url), 'utf8')
  const code = stripTypeScriptTypes(raw, { mode: 'strip' })

  const elements = new Map()
  const make = (selector, tagName = 'div') => {
    const el = createMockElement(tagName)
    elements.set(selector, el)
    return el
  }
  const maximizeButton = make('.maximize-button', 'button')
  maximizeButton._maxIcon = createMockElement('svg')
  maximizeButton._restoreIcon = createMockElement('svg')
  const menuTrigger = make('.menu-trigger', 'button')
  menuTrigger._menuAttached = createMockElement('svg')
  menuTrigger._menuDetached = createMockElement('svg')
  const pinButton = make('.pin-button', 'button')
  const detachedOnly = createMockElement('button')
  const titleEl = make('#plugin-window-title', 'span')
  const iconEl = make('#plugin-window-icon', 'img')
  const rightIconEl = make('#plugin-window-right-icon', 'img')
  const loadingIconEl = make('#plugin-window-loading-icon', 'img')
  const loadingStateEl = make('#plugin-window-loading', 'main')
  const rootEl = make('#plugin-window-root', 'div')
  make('#plugin-window-titlebar', 'header')
  make('#plugin-window-search', 'main')
  make('#plugin-window-search-input', 'input')
  make('#plugin-window-search-status', 'div')
  make('#plugin-window-search-results', 'div')
  make('.attached-close', 'button')

  let styleWriteCount = 0
  let styleElement = null
  const document = {
    documentElement: createMockElement('html'),
    head: { append(node) { styleElement = node } },
    querySelector(selector) {
      if (selector === '#plugin-window-theme') return styleElement
      return elements.get(selector) ?? null
    },
    querySelectorAll(selector) {
      if (selector === '.detached-only') return [detachedOnly]
      return []
    },
    createElement(tag) {
      const node = createMockElement(tag)
      if (tag === 'style') {
        let current = ''
        Object.defineProperty(node, 'textContent', {
          get: () => current,
          set: value => { styleWriteCount += 1; current = value },
        })
      }
      return node
    },
    addEventListener() {},
  }

  let onStateHandler = null
  const lightTheme = resolvePluginWindowTheme('light', false, 'fluenzy')
  const initialState = {
    title: '剪贴板',
    iconDataUrl: 'data:image/png;base64,AAA',
    mode: 'attached',
    alwaysOnTop: false,
    maximized: false,
    loading: true,
    themeCss: lightTheme.css,
    search: { visible: false, placeholder: '搜索', value: '', loading: false, error: '', items: [], focusToken: 0, valueToken: 0, revision: 0 },
  }

  const windowObj = {
    location: { search: '?initialTheme=light&initialPalette=fluenzy' },
    pluginWindowChrome: {
      getState: async () => initialState,
      perform: async () => true,
      setSearchInput: async () => true,
      selectSearchResult: async () => true,
      onState(handler) { onStateHandler = handler; return () => {} },
    },
    addEventListener() {},
  }

  class MockElement {}
  runInNewContext(code, {
    document,
    window: windowObj,
    Element: MockElement,
    URLSearchParams,
    TextEncoder,
    requestAnimationFrame: fn => fn(),
  })

  // 验证模块顶层同步预设：未等异步 getState 返回前已完成浅色与 fluenzy 预配置
  assert.equal(document.documentElement.dataset.theme, 'light')
  assert.equal(document.documentElement.dataset.palette, 'fluenzy')
  assert.equal(document.documentElement.style.colorScheme, 'light')
  assert.equal(rootEl.dataset.theme, 'light')

  await new Promise(resolve => setImmediate(resolve))
  assert.equal(titleEl.textContent, '剪贴板')
  assert.equal(iconEl.hidden, false)
  assert.equal(rightIconEl.hidden, false)
  assert.equal(loadingIconEl.hidden, false)
  assert.equal(loadingStateEl.hidden, false)
  assert.equal(rootEl.dataset.loading, 'true')
  assert.equal(styleWriteCount, 1)

  // 切换为就绪态（主题 CSS 未变时不得重复触发 <style> 写入，避免样式重算）
  onStateHandler({ ...initialState, loading: false })
  assert.equal(loadingStateEl.hidden, true)
  assert.equal(rootEl.dataset.loading, 'false')
  assert.equal(styleWriteCount, 1)

  // 主题变更时更新 theme 与 style
  const darkTheme = resolvePluginWindowTheme('dark', true, 'minimal')
  onStateHandler({ ...initialState, loading: false, themeCss: darkTheme.css })
  assert.equal(document.documentElement.dataset.theme, 'dark')
  assert.equal(document.documentElement.dataset.palette, 'minimal')
  assert.equal(document.documentElement.style.colorScheme, 'dark')
  assert.equal(pinButton.getAttribute('aria-pressed'), 'false')
  assert.equal(styleWriteCount, 2)
})
