import { resolve } from 'node:path'
import vue from '@vitejs/plugin-vue'
import { defineConfig, externalizeDepsPlugin } from 'electron-vite'

export default defineConfig({
  main: {
    plugins: [externalizeDepsPlugin()],
    build: { rollupOptions: {
      input: { index: resolve(__dirname, 'electron/bootstrap.ts'), 'plugin-command': resolve(__dirname, 'electron/plugins/plugin-command-entry.ts') },
      // 保持所有主进程 chunk 平铺在 out/main/（避免 __dirname 偏移），并使用稳定文件名避免 v8-compile-cache 跨发版失效与碎文件堆积。
      output: { chunkFileNames: '[name].js' },
    } },
  },
  preload: {
    plugins: [externalizeDepsPlugin()],
    build: { rollupOptions: { input: {
      index: resolve(__dirname, 'electron/preload.ts'),
      'plugin-window-chrome': resolve(__dirname, 'electron/plugin-window-chrome-preload.ts'),
      'node-web-plugin': resolve(__dirname, 'electron/node-web-plugin-preload.ts'),
      translation: resolve(__dirname, 'electron/translation-preload.ts'),
    } } },
  },
  renderer: {
    root: resolve(__dirname),
    resolve: { alias: { '@': resolve(__dirname, 'src') } },
    plugins: [vue()],
    build: { rollupOptions: { input: { index: resolve(__dirname, 'index.html'), translation: resolve(__dirname, 'translation.html'), 'plugin-window': resolve(__dirname, 'plugin-window.html'), 'plugin-window-menu': resolve(__dirname, 'plugin-window-menu.html') } } },
  },
})
