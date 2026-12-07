import { app } from 'electron'
import { enableHostCompileCache } from './services/compile-cache.ts'

// 必须在静态导入主模块（electron/main.ts）之前开启编译缓存，避免 ESM 导入提升跳过字节码缓存。
enableHostCompileCache({
  appDataPath: app.getPath('appData'),
  isPackaged: app.isPackaged,
  appVersion: app.getVersion(),
})

void import('./main.ts')
