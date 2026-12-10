import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { enableHostCompileCache, resolveCompileCacheDir } from './compile-cache.ts'

test('electron.vite.config keeps main chunks flat in out/main with stable filenames so __dirname stays aligned and compile cache stays reusable', () => {
  const repoRoot = join(dirname(fileURLToPath(import.meta.url)), '..', '..')
  const viteConfig = readFileSync(join(repoRoot, 'electron.vite.config.ts'), 'utf8')
  const match = viteConfig.match(/chunkFileNames:\s*'([^']+)'/)
  assert.ok(match, 'electron.vite.config.ts must explicitly declare main chunkFileNames')
  assert.equal(match[1].includes('/'), false, 'main chunkFileNames must stay flat in out/main/ without subdirectories')
  assert.equal(match[1], '[name].js', 'main chunkFileNames should stay stable across builds to avoid stale compile-cache fragmentation')
})

test('resolveCompileCacheDir builds versioned path for packaged and dev runs while skipping isolated tests', () => {
  const packaged = resolveCompileCacheDir({
    appDataPath: 'C:\\Users\\demo\\AppData\\Roaming',
    isPackaged: true,
    appVersion: '0.1.0',
    argv: ['WebTools.exe', '--manager-only'],
    env: {},
  })
  assert.equal(packaged, join('C:\\Users\\demo\\AppData\\Roaming', 'Nook', 'v8-compile-cache', '0.1.0'))

  const dev = resolveCompileCacheDir({
    appDataPath: 'C:\\Users\\demo\\AppData\\Roaming',
    isPackaged: false,
    appVersion: '0.1.0',
    argv: ['electron.exe'],
    env: {},
  })
  assert.equal(dev, join('C:\\Users\\demo\\AppData\\Roaming', 'WebTools-Dev', 'v8-compile-cache', '0.1.0'))

  assert.equal(resolveCompileCacheDir({
    appDataPath: 'C:\\Users\\demo\\AppData\\Roaming',
    isPackaged: true,
    appVersion: '0.1.0',
    argv: ['WebTools.exe', '--phase4g-manager-test'],
    env: {},
  }), null)

  assert.equal(resolveCompileCacheDir({
    appDataPath: 'C:\\Users\\demo\\AppData\\Roaming',
    isPackaged: true,
    appVersion: '0.1.0',
    argv: ['WebTools.exe', '--plugin-runtime-acceptance'],
    env: { WEBTOOLS_PLUGIN_RUNTIME_ACCEPTANCE: '1' },
  }), null)
})

test('enableHostCompileCache invokes enabler and swallows errors safely', () => {
  const dirs = []
  assert.equal(enableHostCompileCache({
    appDataPath: 'C:\\Users\\demo\\AppData\\Roaming',
    isPackaged: true,
    appVersion: '0.1.0',
    argv: ['WebTools.exe'],
    env: {},
    enable: dir => { dirs.push(dir) },
  }), true)
  assert.equal(dirs.length, 1)

  assert.equal(enableHostCompileCache({
    appDataPath: 'C:\\Users\\demo\\AppData\\Roaming',
    isPackaged: true,
    appVersion: '0.1.0',
    argv: ['WebTools.exe'],
    env: {},
    enable: () => { throw new Error('disk full') },
  }), false)
})
