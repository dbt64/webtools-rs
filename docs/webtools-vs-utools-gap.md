# WebTools 与 uTools 能力对照与缺口清单

> 评估基线：
> - **WebTools 宿主**：`webtools-rs`（Phase 3.5 完成态，Rust Slint NativeHost + Electron Host，基线 `3c21542` + Phase 0–3.5 变更）
> - **WebTools SDK**：`webtools-plugin` Manifest v3 SDK `1.17.0`
> - **uTools 对照对象**：uTools `8.0.2`（基于 `D:\SystemDefault\Desktop\newUtools\analysis\` 只读逆向产物与 `report/*.md` 报告）
>
> 原则：仅列出有源码或逆向产物实证的条目；未在逆向产物中核实证据的能力统一标注 **未确认**；代码级缺陷（A/B 类）不混入能力对照表，单独列于 [附录 A](#附录-a代码级缺陷清单非能力缺口)。

---

## 1. 提取方法（可复现）

### 1.1 uTools API 全集提取

uTools `8.0.2` 的插件 API 全集来自两处一手只读产物，而非人工记忆：

1. **插件公共 API（`window.utools`）**：提取自解包产物 `D:\SystemDefault\Desktop\newUtools\analysis\extracted\app\dist\apisdk.js`（`14,791 B`，对应 `utools-reverse.md:128`），共提取出 `window.utools` 下 **114 个属性/方法定义**与 **100 条 `plugin.api` IPC 命令**。
2. **宿主内置服务与架构行为**：提取自逆向报告目录 `D:\SystemDefault\Desktop\newUtools\analysis\report\` 下的 `utools-reverse.md`、`clipboard-flow.md`、`clipboard-paste.md`、`clipboard-pinscreen.md`、`clipboard-freshness.md`、`window-interaction.md`、`webtools-gap-analysis.md`、`webtools-full-assessment.md`。

复现提取命令（Node.js 22+）：

```powershell
node -e "
const fs = require('node:fs');
const src = fs.readFileSync('D:/SystemDefault/Desktop/newUtools/analysis/extracted/app/dist/apisdk.js', 'utf8');
const cmds = [...new Set([...src.matchAll(/ipc(?:SendSync|Invoke)\([\"']([^\"']+)[\"']/g)].map(m => m[1]))].sort();
console.log('IPC commands:', cmds.length, cmds.join(', '));
"
```

### 1.2 WebTools 能力与方法全集提取

WebTools 的能力与公开 API 全集由以下四份权威源码交叉锁定：

1. **宿主能力闭集（23 项 v3 能力）**：
   - `electron/plugins/plugin-registry.ts:10-13`（`V3_CAPABILITIES`）
   - `electron/plugins/web-feature-authority.ts:5-17`（`IMPLEMENTED_WEB_CAPABILITIES`）
2. **协议层方法闭集（69 条）**：
   - `webtools-plugin/declarative-v1/web/capability-methods.mjs:4`（`CAPABILITY_METHODS`）
3. **Web 插件公开 TypeScript 接口**：
   - `webtools-plugin/declarative-v1/web/index.d.ts:42-140`（`WebToolsConnection`）
   - `webtools-plugin/declarative-v1/web/bridge-client.mjs:141-250`（实际挂到 `publicClient` 的命名空间与方法）
4. **Node 插件公开 TypeScript 接口**：
   - `webtools-plugin/declarative-v1/node.d.mts:1-51`（`getPluginPaths`、`CommandInvocation`、`McpToolHandler`）

复现提取命令：

```powershell
node -e "
const fs = require('node:fs');
const line = fs.readFileSync('D:/SystemDefault/Desktop/webtools-plugin/declarative-v1/web/capability-methods.mjs', 'utf8').split(/\r?\n/)[3];
console.log(line);
"
```

---

## 2. 能力对照总表

状态枚举严格限定为：**已覆盖** / **部分覆盖** / **缺失** / **WebTools 独有** / **双方都无**。

| uTools API | WebTools 对应 | 状态 | 说明 |
| --- | --- | --- | --- |
| `utools.dbStorage.{getItem,setItem,removeItem}`（`apisdk.js`） | `storage.{list,get,set,delete}`（`web/index.d.ts:68-72`） | 已覆盖 | WebTools 为异步 JSON KV 存储，额外支持前缀枚举 `list(prefix)` |
| `utools.db.*` + `db.promises.*`（PouchDB 文档库 + `_rev` + 附件，`apisdk.js`） | `storage.*` + `storage.files.*` + `storage.backup.*`（`web/index.d.ts:68-82`） | 部分覆盖 | WebTools 具备 KV、受管二进制文件与整包导入导出，但无 PouchDB 文档版本合并与云同步（`replicateStateFromCloud` / `onDbPull`） |
| `utools.dbCryptoStorage.{getItem,setItem,removeItem}`（`apisdk.js`、`utools-reverse.md:264`） | 无（宿主 `SecretStore` 仅内部用于 AI 凭据） | 缺失 | 未向插件开放加密 KV 存储能力 |
| `utools.copyText` / `copyImage` / `copyFile`（`apisdk.js`、`clipboard-paste.md:32`） | `clipboard.{writeText,writeImage,writeFiles}`（`web/index.d.ts:91,93,95`） | 已覆盖 | 均由 `clipboard.write` 权限控制 |
| `utools.getCopyedFiles` / `getCopiedFiles`（`apisdk.js`、`clipboard-flow.md:31`） | `clipboard.readFiles()`（`web/index.d.ts:94`） | 已覆盖 | 通过原生 `CF_HDROP` 管道 `plugin-clipboard-files-read-v1` 实现 |
| `main.services::getClipboardImage`（仅主窗口内置，`utools-reverse.md:209`、`clipboard-flow.md:32`；`apisdk.js` 未暴露给插件） | `clipboard.readImage()`（`web/index.d.ts:92`） | 已覆盖 | WebTools 直接向授权插件暴露读图能力，uTools 插件侧需绕行 Electron clipboard 或私有通道 |
| 宿主级剪贴板历史分页与变更订阅（uTools 仅私有 `clipboard.services` 专供内置剪贴板插件，`clipboard-flow.md:17,57-68`） | `clipboard.history()` / `readHistoryImage()` / `onChange()`（`web/index.d.ts:96-98`） | WebTools 独有 | 面向全部获授权插件的统一公开契约（`clipboard.history.read`），含单调 `seq` 与缩略图降级 |
| `utools.hideMainWindowPasteText` / `PasteImage` / `PasteFile`（`apisdk.js`、`clipboard-paste.md:3,46-55`） | `system.{pasteText,pasteImage,pasteFiles,pasteClipboard}`（`web/index.d.ts:88`） | 已覆盖 | 支持 `await` 与 `fire-and-forget` 双模式，由 `system.input.paste` 授权并受前台手势门控 |
| `utools.hideMainWindowTypeString`（`apisdk.js`、`webtools-full-assessment.md:142`） | `host.hideWindow()` + `system.typeText(text)`（`web/index.d.ts:88,107`） | 部分覆盖 | 能力已拆分为独立隐藏与受控 Unicode 注入（单次 ≤4096 字符、60s ≤12,000 字符），非单步原子 API |
| `utools.createBrowserWindow` + `sendToParent`（`apisdk.js`、`clipboard-pinscreen.md:3`） | `windows.{create,show,hide,close,setBounds,setAlwaysOnTop,postMessage,onMessage,onClosed}`（`web/index.d.ts:111-122`） | 已覆盖 | 支持无边框/不抢焦点/置顶/靠右停靠/独立 detached 工具窗，且无需暴露任意 `BrowserWindow` 原始方法 |
| 声明式悬浮/无边框/停靠窗口（`manifest.presentation.windowStyle` / `chrome` / `focusable` / `dock`） | `manifest-v3.d.mts` + `plugin-window-manager.ts:817-885` | WebTools 独有 | 无需插件先起隐藏主窗再 `createBrowserWindow`，由宿主直接按声明创建目标窗形态 |
| `utools.hideMainWindow` / `showMainWindow` / `outPlugin`（`apisdk.js`、`clipboard-pinscreen.md:142,172`） | `host.hideWindow()` / `host.returnToLauncher()` / `windows.close()`（`web/index.d.ts:107-108,116`） | 部分覆盖 | WebTools 插件运行在独立窗口中，无 `showMainWindow` 反向召唤他人主窗，提供退回原生搜索框 `returnToLauncher` |
| `utools.setExpendHeight` / `setExpandHeight`（`apisdk.js`、`webtools-full-assessment.md:137`） | 无（独立窗口用 `windows.setBounds` 或 `presentation.defaultHeight`） | 缺失 | 架构差异：uTools 插件内嵌在搜索框下沿，WebTools 为独立插件窗口 |
| `utools.setSubInput` / `removeSubInput` / `setSubInputValue` / `subInputFocus` / `subInputSelect` / `subInputBlur`（`apisdk.js`） | `subInput.{show,hide,getText,setText,focus,releaseFocus,onChange}`（`web/index.d.ts:123-131`） | 部分覆盖 | 覆盖核心子输入框读写与聚焦，缺 `subInputSelect`（全选） |
| `utools.simulateKeyboardTap`（`apisdk.js`、`window-interaction.md:67`） | `system.keyboardTap(key, modifiers)`（`web/index.d.ts:88`） | 已覆盖 | 闭集键码白名单 + 危险系统热键黑名单（`Ctrl+Alt+Del`/`Alt+F4`/`Win+L/R/X`） |
| `utools.simulateMouseMove` / `simulateMouseClick` / `RightClick` / `DoubleClick`（`apisdk.js`） | `system.mouseMove(x, y)` / `system.mouseClick({ button, double })`（`web/index.d.ts:88`） | 已覆盖 | 支持左/右/中键与单击/双击；需先 `mouseMove` 再 `mouseClick`（uTools 允许在 click 中直接传 `(x, y)`） |
| `utools.getCursorScreenPoint`（`apisdk.js`、`clipboard-pinscreen.md:48`） | `system.getCursorPoint()`（`web/index.d.ts:88`） | 已覆盖 | 返回 `{ x, y }` 屏幕物理坐标 |
| `utools.screenColorPick`（`apisdk.js`） | `system.getPixelColor(x, y)`（`web/index.d.ts:88`） | 部分覆盖 | WebTools 可按坐标取像素 RGB/Hex，但缺交互式放大镜取色 UI |
| `utools.screenCapture` / `captureDisplay`（`apisdk.js`） | `system.captureScreen({ displayId })`（`web/index.d.ts:88`） | 部分覆盖 | WebTools 支持按显示器抓图，缺交互式区域框选标注截图 UI |
| `utools.getAllDisplays` / `getPrimaryDisplay` / `getDisplayNearestPoint` / `getDisplayMatching` / `screenToDip*` / `dipToScreen*`（`apisdk.js`） | `system.getDisplays()`（`web/index.d.ts:88`） | 部分覆盖 | 具备全屏列表（含 `bounds`/`workArea`/`scaleFactor`/`primary`），缺 DIP↔物理像素转换与按点/矩形匹配辅助方法 |
| `utools.desktopCaptureSources`（`apisdk.js`） | 无 | 缺失 | 未向插件开放音视频桌面捕获源列表 |
| `utools.shellOpenExternal`（`apisdk.js`、`utools-reverse.md:214`） | 协议校验（`capability-methods.mjs:4,233-238`）与宿主后端（`web-host-capabilities.ts:515-522`）已实现，但 `bridge-client.mjs`、`web/index.d.ts`、`web-plugin-runtime.ts`、`web-plugin-preload-client.ts` 均未接出 | 部分覆盖 | 权限、协议校验与主进程处理已就绪，仅缺浏览器端命名空间与运行时参数接线 |
| `utools.shellOpenPath` / `shellOpenItem`（`apisdk.js`） | `files.openPath(path)`（`web/index.d.ts:102`） | 已覆盖 | 由 `system.path.open` 权限控制 |
| `utools.startDrag`（`apisdk.js@6275`、`main.disasm.txt:89113-89120`、`webtools-full-assessment.md:145`） | `files.startDrag({ files, icon })`（`web/index.d.ts:103`、`electron-plugin-host.ts:217-253`） | 已覆盖 | 双方底层均走 Electron `WebContents.startDrag`；WebTools 仅放行本地盘符路径与 PNG DataURL 图标，拒 UNC/ADS/`..` |
| `utools.showOpenDialog`（`apisdk.js`） | `files.select({ kind, multiple })`（`web/index.d.ts:101`） | 部分覆盖 | 支持文件/目录单选多选，暂不支持自定义文件扩展名过滤器 `filters` 与自定义对话框标题 |
| `utools.showSaveDialog`（`apisdk.js`） | 无 | 缺失 | 插件无法唤起原生保存路径选择框 |
| `utools.shellTrashItem` / `shellShowItemInFolder` / `shellBeep`（`apisdk.js`） | 无 | 缺失 | 缺少移入回收站、资源管理器定位选中文件、系统提示音 |
| `utools.getFileIcon` / `getFileIconAsync`（`apisdk.js`） | 无 | 缺失 | 无法读取本地文件/应用系统图标 |
| `utools.readCurrentFolderPath` / `readCurrentBrowserUrl`（`apisdk.js`） | 无（仅在唤起上下文被动传递 `explorer-selection` 选中项） | 缺失 | 无主动查询当前资源管理器目录或当前浏览器标签页 URL 的 API |
| `utools.showNotification`（`apisdk.js`） | `system.notify(title, body)`（`web/index.d.ts:88`） | 已覆盖 | 由 `system.notification` 权限控制 |
| `utools.getAppName` / `getAppVersion` / `isWindows` / `isMacOS` / `isLinux`（`apisdk.js`） | `host.info()`（`web/index.d.ts:106`） | 已覆盖 | 返回 `appName` / `appVersion` / `protocolMajor` / `platform` / `arch` / `supportedCapabilities` |
| `utools.getPath` / `getPluginLocalDataPath` / `getPluginTempPath`（`apisdk.js`） | Node 端 `getPluginPaths(__dirname)` 返回 `packageDirectory` 与 `localDataDirectory`（`node.d.mts:1-8`）；Web 端无 | 部分覆盖 | 缺系统标准路径（桌面/下载/文档）与统一临时目录查询；纯 Web 插件刻意不暴露本地文件系统路径 |
| `utools.getNativeWorkWindowInfo`（`utools-reverse.md:210`、`window-interaction.md:162`；注：在 `main.services` 中，`apisdk.js` 未直接暴露给第三方插件，仅通过 `onPluginEnter` 的 `window` 匹配透传） | `context.activeWindow()`（`web/index.d.ts:60`）+ `windowFilter`（`manifest-v3.d.mts:43`） | 已覆盖 | WebTools 既支持 Manifest 声明式 `windowFilter` 按进程/类名/标题过滤，也通过 `context.activeWindow()` 向插件提供当前窗口元数据 |
| `utools.onPluginReady` / `onPluginEnter` / `onPluginOut` / `onPluginDetach`（`apisdk.js`） | `lifecycle.{ready,onInitialize,onEnter,onShow,onHide,onClose}` + `context.{current,onChange}`（`web/index.d.ts:49-62`） | 部分覆盖 | 覆盖就绪/进入/显隐/关闭/上下文变更，无独立 `onPluginDetach` 分离事件回调 |
| `utools.redirect`（`apisdk.js`、`clipboard-pinscreen.md:164`） | `host.redirect({ pluginId, featureId, context })`（`web/index.d.ts:109`） | 已覆盖 | 由 `plugin.navigation` 授权、前台手势门控、限制单跳（`redirectDepth < 1`）并校验目标 `acceptedContexts` |
| `utools.setFeature` / `removeFeature` / `getFeatures`（`apisdk.js`） | 无（静态声明在 `manifest.json`） | 缺失 | 不支持运行时动态增删改 Feature |
| `utools.onMainPush`（`apisdk.js`） | `results.{update,clear,onSelect}`（插件窗内搜索，`web/index.d.ts:132-136`）+ `node-command` 256B QuickResult | 部分覆盖 | 无“在原生主搜索框列表内实时推送多条图文动态结果”能力 |
| `utools.requestSchedule` / `getSchedules` / `removeSchedule` / `onScheduleTrigger`（`apisdk.js`） | `tasks.{request,list,remove,onTrigger}`（`web/index.d.ts:43-48`） | 已覆盖 | 支持 cron 与遗漏合并，由 `plugin.tasks` 权限控制 |
| `utools.registerTool` / `mcpSendProgress`（`apisdk.js`、`utools-reverse.md:136`） | Manifest v3 声明 `mcpTool`（`manifest-v3.d.mts:40`）+ `McpToolHandler`（`node.d.mts:45`） | 部分覆盖 | WebTools 支持每插件 MCP 工具声明与原生 Gateway，但不支持运行时动态 `registerTool` 与 `mcpSendProgress` 进度流 |
| `utools.ubrowser` / `getIdleUBrowsers` / `setUBrowserProxy` / `clearUBrowserCache`（`apisdk.js`） | `system.browser.{open,step,close}`（`web/index.d.ts:87`） | 部分覆盖 | 具备受控无头/自动化步骤能力，缺空闲实例池复用、独立代理设置与清缓存 API |
| `utools.sharp` / `utools.runFFmpeg`（`apisdk.js`） | `system.image.transform` / `system.media.transcode`（`web/index.d.ts:86,88`） | 部分覆盖 | WebTools 以结构化白名单参数封装图像处理与转码（更安全），不暴露原始 `sharp` 实例与任意 `ffmpeg` CLI 参数 |
| `utools.ai`（流式）/ `allAiModels` / `redirectAiModelsSetting`（`apisdk.js`） | `ai.complete({ prompt })`（`web/index.d.ts:84`） | 部分覆盖 | 具备共享 AI 单次补全，缺流式回调、模型列表查询与直达 AI 设置页 |
| `utools.getCmdHotKey` / `redirectHotKeySetting`（`apisdk.js`） | `shortcuts.current()`（`web/index.d.ts:63`） | 部分覆盖 | 可读当前 feature 绑定快捷键，缺按指令查其他快捷键与跳转快捷键设置页 |
| `utools.findInPage` / `stopFindInPage`（`apisdk.js`） | 无 | 缺失 | 无页面内查找高亮 API |
| `utools.isDarkColors`（`apisdk.js`） | 宿主 CSS 变量自动注入（`docs/plugin-window-theme-contract.md`） | 部分覆盖 | 支持主题自动跟随，无 JS 侧 `isDarkColors()` 查询方法 |
| `utools.getUser` / `openPayment` / `fetchUserPayments` / `isPurchasedUser` / `fetchUserServerTemporaryToken`（`apisdk.js`、`utools-reverse.md:18,267`） | 无（离线工具明确排除商业化与账号体系） | 缺失 | 非离线目标范围 |
| 应用中心（插件市场）/ 自动更新（`electron-updater`，`utools-reverse.md:137,150`）/ 云同步（`dbSyncHost`，`utools-reverse.md:145`） | 本地 unsigned `.wtplugin` 导入安装（`plugin-registry.ts:9`） | 缺失 | 离线定位下暂未建设在线分发、自动更新与云端同步 |
| 插件多语言运行时（`apisdk.js` 仅内部有 `t()`，未暴露到 `window.utools`；宿主自身有完整 i18n 表，`utools-reverse.md:178,271`） | 无统一 i18n 运行时（宿主界面当前为中文单语） | 缺失（宿主）/ 双方都无（插件公共 API） | 宿主无多语言切换；uTools 插件公共 API 亦未暴露 `utools.t` |
| 细粒度能力白名单 + 安装期/运行期双重权限门控（23 项 `V3_CAPABILITIES`） | `plugin-registry.ts:13`、`web-feature-authority.ts:6`、`web-host-capabilities.ts` | WebTools 独有 | uTools 仅做粗粒度 `plugin.api` 通道校验且允许插件 Node preload 直接 `require('fs')`/`require('electron')` |
| Post-hello 跨进程能力协商（`plugin-host-capabilities-negotiate-v1`） | `crates/webtools-ipc/src/session.rs:1357-1385`、`native-manager-client.ts` | WebTools 独有 | 支持 Rust NativeHost 与 Electron Host 版本解耦与按能力降级 |
| 严格 Manifest v3 契约与全量文件哈希/依赖清单校验 | `manifest-v3.mjs`、`package-validator.ts`、`plugin-package-installer.ts` | WebTools 独有 | 安装与运行期对每个打包文件与落盘 `node_modules` 做逐字节防篡改校验 |
| 插件间 pub/sub / RPC 通信 | 无 | 双方都无 | 双方均仅提供单向 `redirect`，无跨插件事件总线或服务调用 |
| 插件间依赖解析（插件依赖另一插件） | 无 | 双方都无 | uTools 与 WebTools 均要求插件自包含，不支持插件依赖其他插件 |
| 插件升级配置/存储 Schema 自动迁移钩子 | 无 | 双方都无 | 双方均无内置 `onMigrate(fromVersion, toVersion)` 生命周期钩子 |

---

## 3. 分类展开

### 3.1 存储（`db` / `dbStorage` / `dbCryptoStorage` ↔ `storage.*`）
- **uTools**（`apisdk.js`、`utools-reverse.md:136,264`）：底层基于 `pouchdb + leveldown`，提供三套接口：① `utools.db`（同步）与 `utools.db.promises`（异步）文档数据库，含 `_rev` 冲突控制、二进制附件（`postAttachment/getAttachment`）与云端同步（`replicateStateFromCloud`、`onDbPull`）；② `utools.dbStorage`（同步 KV）；③ `utools.dbCryptoStorage`（机器绑定加密 KV）。
- **WebTools**（`web/index.d.ts:68-82`、`electron/plugins/plugin-store.ts`）：提供统一的异步 `storage`（`list/get/set/delete` JSON KV）、受管二进制文件区 `storage.files.{list,read,write,delete}` 以及整库导出/导入 `storage.backup.{export,import}`，由 `plugin.storage.read/write` 授权。
- **关键差异**：WebTools 更简洁且避免了同步 IPC 阻塞与 PouchDB 复杂度，但缺少**加密存储（`dbCryptoStorage`）**与**云同步/多设备冲突合并**。

### 3.2 剪贴板（`getCopyedFiles` / `getClipboardImage` ↔ `clipboard.*`）
- **uTools**（`apisdk.js`、`clipboard-flow.md:17-68`）：公共 `window.utools` 提供 `copyText/copyImage/copyFile` 与 `getCopyedFiles/getCopiedFiles`；**`getClipboardImage` 仅存在于主窗口内置通道 `main.services`**（`utools-reverse.md:209`），常驻历史监听与推送走不公开的私有通道 `clipboard.services` 专供官方剪贴板插件。
- **WebTools**（`web/index.d.ts:89-99`、`prototype/slint-launcher/src/clipboard_history.rs`）：不仅完整覆盖文本/图像/文件读写，还在 Phase 1–3 建成了**宿主级常驻环形剪贴板历史**，以公开 SDK 契约提供 `clipboard.history()`、`clipboard.readHistoryImage(seq, { thumbnail })` 与 `clipboard.onChange(entry)`。在剪贴板开放性上，WebTools **反超** uTools。

### 3.3 窗口（`createBrowserWindow` / `hideMainWindow` ↔ `windows.*` / `host.*`）
- **uTools**（`apisdk.js`、`clipboard-pinscreen.md:3-186`）：插件主视图内嵌在搜索框下方，通过 `setExpandHeight`、`hideMainWindow`、`showMainWindow`、`outPlugin` 控制宿主主窗，通过 `createBrowserWindow` 派生子窗并用 `ipcRenderer.sendTo` / `sendToParent` 通信。
- **WebTools**（`web/index.d.ts:105-122`、`plugin-window-manager.ts:817-885`）：每个插件 Feature 运行在独立窗口中，支持 **Manifest v3 声明式窗口形态**（`windowStyle: 'floating'`、`chrome: 'frameless'`、`focusable: false`、`alwaysOnTop`、`dock: 'right'`、`blurBehavior`），多窗控制走受控的 `windows.*` 与 `host.{hideWindow,returnToLauncher}`，避免向插件暴露原始 Electron `BrowserWindow` 实例。

### 3.4 输入（`simulateKeyboardTap` / `simulateMouseClick` / `screenColorPick` / `getCursorScreenPoint` ↔ `system.*`）
- **uTools**（`apisdk.js`、`window-interaction.md:67,162-164`）：通过进程内原生 NAPI 模块 `addon` 提供 `simulateKeyboardTap`、`simulateMouseMove/Click/RightClick/DoubleClick`、`getCursorScreenPoint`、`hideMainWindowPaste*`、`hideMainWindowTypeString`、`screenColorPick`。
- **WebTools**（`web/index.d.ts:88`、`prototype/slint-launcher/src/input_sim.rs`）：经过 Phase 1–2 已补齐全套原生键鼠模拟与取色底层能力（`system.paste*`、`keyboardTap`、`typeText`、`mouseMove`、`mouseClick`、`getCursorPoint`、`getPixelColor`），并通过安全白名单、危险组合键黑名单与 60s 文本注入配额控制风险。主要差距剩两项：① 缺少**交互式放大镜取色 UI**（`screenColorPick`）与**交互式框选截图 UI**（`screenCapture`）；② 动作需经 Electron → Named Pipe → Rust 跨栈执行（虽已用 `plugin-paste-v1` + `fire-and-forget` 合并为单次 RTT，但仍非进程内同步调用）。

### 3.5 系统（`shellOpenExternal` / `shellOpenPath` / `shellTrashItem` / `getFileIcon` / `showOpenDialog` / `showSaveDialog` ↔ `external.*` / `files.*`）
- **uTools**（`apisdk.js`）：桌面系统集成 API 最丰富，覆盖 `shellOpenExternal`、`shellOpenPath`、`shellShowItemInFolder`、`shellTrashItem`、`shellBeep`、`getFileIcon/Async`、`showOpenDialog`、`showSaveDialog`、`startDrag`、`readCurrentFolderPath`、`readCurrentBrowserUrl`、`getPath`。
- **WebTools**（`web/index.d.ts:100-104`、`web-host-capabilities.ts:515-522`、`electron-plugin-host.ts:217-253`）：已覆盖 `files.select`、`files.openPath`、`files.startDrag`（与 uTools `main.disasm.txt:89113-89120` 同样底层调用 Electron `WebContents.startDrag`）、`system.notify`；`external.open` 协议校验（`capability-methods.mjs:233-238`）与宿主后端已实现，但 `bridge-client.mjs`、`web/index.d.ts`、`web-plugin-runtime.ts`、`web-plugin-preload-client.ts` 尚未接出。其余系统文件便利能力（保存框、回收站、定位选中、文件图标、当前目录/浏览器 URL 探测）是目前**最集中的真实能力缺口**。

### 3.6 插件生命周期（`onPluginEnter` / `onPluginOut` / `redirect` ↔ `context.*` / `lifecycle` / `host.redirect`）
- **uTools**（`apisdk.js`、`webtools-full-assessment.md:152`）：提供 `onPluginReady`、`onPluginEnter`、`onPluginOut`、`onPluginDetach`、`onMainPush`、`redirect`、`setFeature/removeFeature/getFeatures`。
- **WebTools**（`web/index.d.ts:49-62,109`）：提供 `lifecycle.{ready,onInitialize,onEnter,onShow,onHide,onClose}`、`context.{current,activeWindow,onChange}` 与受控 `host.redirect`（单跳限制 + 目标 `acceptedContexts` 校验）。缺口集中在**动态 Feature 注册（`setFeature`）**与**主搜索框多条动态结果推送（`onMainPush`）**。

### 3.7 分发与更新（应用中心 / 自动更新 / 云同步 / 多语言）
- **uTools**（`utools-reverse.md:137-154,259-300`）：具备完整的线上服务闭环（`open.u-tools.cn` 应用中心、`electron-updater` 自动更新、`db.u-tools.cn` 云同步、`data.u-tools.cn` 异常上报、账号/会员/付费与主进程 i18n）。
- **WebTools**：明确为离线优先桌面工具，仅支持本地 unsigned `.wtplugin` 导入安装；市场、自动更新、云同步、商业化均未建设。

---

## 4. WebTools 独有能力（uTools 不具备）

以下 5 项是 WebTools 架构级优势，uTools `8.0.2` 逆向中均无对等设计：

1. **声明式窗口形态（Manifest v3 `presentation`）**：插件在 `manifest.json` 声明 `windowStyle: 'floating'`、`chrome: 'frameless'`、`focusable`、`alwaysOnTop`、`dock: 'right'`、`blurBehavior`，宿主直接以对应形态冷启窗口，无需插件写隐藏主窗 + `createBrowserWindow` 样板代码（`plugin-window-manager.ts:817-885`）。
2. **细粒度 23 项能力白名单与显式授权（Consent）**：每项敏感操作必须同时通过 Manifest 声明、安装期用户授权、运行期权票 `WebFeatureAuthority`、以及高危动作前台手势门控（`V3_CAPABILITIES`，`plugin-registry.ts:13`、`web-host-capabilities.ts`）。对比 uTools 允许 Node preload 直接 `require('fs')`/`require('electron')` 绕过权限模型，安全性高一个量级。
3. **Post-hello 跨进程能力协商**：Rust NativeHost 与 Electron Host 通过 `plugin-host-capabilities-negotiate-v1` 动态协商支持的能力集（`session.rs:1357-1385`），允许双端独立演进并优雅降级。
4. **宿主级公开剪贴板历史服务**：NativeHost 常驻录制并持久化环形历史，向任何获授权插件提供统一分页查询、缩略图按需读取与实时变更推送（`clipboard.history` / `readHistoryImage` / `onChange`），而非锁死在官方私有剪贴板插件内部。
5. **严格 Manifest v3 契约与离线防篡改校验**：安装期与每次运行前均校验 `.wtplugin` 归档 SHA-256、静态文件清单 `runtimeFiles`、npm `dependencies` 归属以及落盘文件逐字节比对（`manifest-v3.mjs`、`package-validator.ts`、`plugin-package-installer.ts`）。

---

## 5. 真正的缺口（uTools 有、WebTools 确实没有或未完全打通）

> 仅收录**脱离商业化/账号体系后、对本地效率插件有实际价值**的缺口（共 **14 项**；另单列 4 项生态/在线类缺口）。

### 5.1 面向本地插件的真实能力缺口（14 项）

| # | 能力（uTools 来源） | 用在哪类插件 | 实现成本 | 建议 |
| --- | --- | --- | --- | --- |
| 1 | **外部链接打开浏览器端接线**（`utools.shellOpenExternal`；WebTools `capability-methods.mjs:4,233-238` 与 `web-host-capabilities.ts:515-522` 已实现） | 剪贴板、书签、文档检索、快捷工具 | **小** | **补**（需补齐 SDK `bridge-client.mjs` + `web/index.d.ts` 与宿主 `web-plugin-runtime.ts` + `web-plugin-preload-client.ts` 的 `external` 命名空间接线） |
| 2 | **文件保存对话框**（`utools.showSaveDialog`） | 导出/截图/格式转换/笔记插件 | **小** | **补**（扩展 `files.save` 或 `files.select` 配套能力，加 `filters` 支持） |
| 3 | **文件资源管理器定位 & 移入回收站**（`utools.shellShowItemInFolder`、`utools.shellTrashItem`） | 文件搜索、剪贴板文件项、下载管理、清理工具 | **小** | **补**（直接封装 Electron `shell.showItemInFolder` 与 `shell.trashItem`，复用本地路径校验） |
| 4 | **获取本地文件/应用图标**（`utools.getFileIcon` / `getFileIconAsync`） | 文件管理、最近文档、剪贴板文件卡片、快速启动器 | **小** | **补**（封装 Electron `app.getFileIcon`，返回受限 PNG DataURL） |
| 5 | **加密 KV 存储**（`utools.dbCryptoStorage`） | API Token、SSH/图床密钥、私有配置类插件 | **小–中** | **补**（复用宿主现有 `SecretStore` / Windows DPAPI，按插件命名空间隔离） |
| 6 | **深色模式查询 & 系统路径查询**（`utools.isDarkColors`、`utools.getPath`） | 自绘 Canvas/WebGL 插件、默认导出到桌面/下载目录的插件 | **小** | **补**（`host.info()` 或 `theme` 扩展深色标志；路径仅暴露白名单语义名如 `desktop`/`downloads`） |
| 7 | **流式 AI 补全与模型枚举**（`utools.ai(params, onChunk)`、`utools.allAiModels`） | AI 翻译、写作助手、代码解释插件 | **中** | **补**（利用现有 bridge event 通道扩展 `ai.stream` 事件，显著改善长文本首字延迟） |
| 8 | **读取当前资源管理器路径 / 浏览器 URL**（`utools.readCurrentFolderPath`、`utools.readCurrentBrowserUrl`） | 终端直达当前目录、网页收藏/二维码/下载器 | **中** | **补**（原生宿主通过 Win32 COM/UI Automation 获取，复用现有 `activeWindow` 权限边界） |
| 9 | **交互式屏幕取色器 & 区域框选截图 UI**（`utools.screenColorPick`、`utools.screenCapture`） | 设计取色、OCR、贴图、Bug 截图工具 | **中–大** | **替代方案 / 择机补**（当前已有底层 `getPixelColor` + `captureScreen`，插件可用全屏无边框悬浮窗自建；后续高频需求再由宿主内置统一遮罩） |
| 10 | **主搜索框多条动态结果推送**（`utools.onMainPush`） | 计算器、汇率、词典、快捷查询类插件 | **大** | **择机补**（需突破 `MAX_RESULT_BYTES = 256` 限制并扩展原生 Slint 搜索结果列表渲染协议） |
| 11 | **运行时动态增删 Feature**（`utools.setFeature` / `removeFeature` / `getFeatures`） | 书签/工作区/脚本聚合类插件（按用户数据动态生成入口词） | **中–大** | **谨慎评估**（与 Manifest v3 静态可审计理念有张力；若补应采用受限“动态关键词表”而非任意改写权限） |
| 12 | **页面内查找 & 子输入框全选**（`utools.findInPage`、`utools.subInputSelect`） | 长文档阅读、日志查看类插件 | **小** | **按需补**（低优先级，Web 侧可用 JS 搜索替代） |
| 13 | **多屏 DPI 坐标转换辅助 & 系统提示音**（`screenToDip*` / `dipToScreen*` / `shellBeep`） | 多屏精准贴边定位、倒计时提醒插件 | **小** | **不急补**（`system.getDisplays()` 已提供 `scaleFactor` 与 `bounds`，插件可自行换算；提示音可用 Web Audio） |
| 14 | **音视频桌面源枚举 & ubrowser 代理/清缓存**（`desktopCaptureSources`、`setUBrowserProxy`、`clearUBrowserCache`） | 录屏插件、需代理的爬虫/自动化插件 | **中** | **按需补**（等有明确录屏或代理自动化插件需求时再引入并设计权限门控） |

### 5.2 在线/生态类平台缺口（4 项，与当前离线定位相关）

| # | 能力（uTools 来源） | 实现成本 | 建议 |
| --- | --- | --- | --- |
| E1 | **插件市场与签名分发**（`open.u-tools.cn`、`utools-reverse.md:143`） | **大** | 当前离线定位暂不补；后续若对外分发需先补签名与静态索引 |
| E2 | **宿主与插件自动更新**（`electron-updater`，`utools-reverse.md:137,150`） | **中–大** | 待需要面向外部用户发布时再接入 |
| E3 | **云端数据同步**（`dbSyncHost` / `replicateStateFromCloud`，`utools-reverse.md:145`） | **大** | 当前由 `storage.backup.export/import` 本地备份替代 |
| E4 | **宿主多语言 i18n 与异常上报**（`logsURL`、`utools-reverse.md:146,178`） | **中** | 按目标用户范围决定，隐私优先模式下保持默认关闭 |

---

## 6. 双方都无（非相对 uTools 缺口，属平台自身演进方向）

以下能力在 uTools `8.0.2`（`apisdk.js` 及逆向报告）与 WebTools 中**均不存在**，不应归类为对标 uTools 的追赶项，而是 WebTools 面向下一代插件平台的自主演进议题：

1. **插件间 pub/sub 或受控 RPC 通信**：双方均只有一次性单向跳转（`utools.redirect` ↔ `host.redirect`），uTools `apisdk.js` 全文 114 个属性中仅提供同插件父子窗 `sendToParent`/`ipcRenderer.sendTo`，双方均不支持跨插件事件订阅或服务发现。
2. **插件间依赖解析与运行时 npm 依赖安装**：双方均要求每个插件打包自包含（uTools 经 `main.functions.json` 证实仅含 `readPluginInfoFromUpxs` / `unpackUpxs` 解包 `.upxs`，不提供运行时 npm 安装；WebTools 的 Manifest v3 `dependencies` 经 `manifest-v3.mjs:186-213` 证实为包内 `node_modules` 文件归属审计清单，宿主无联网装依赖代码），双方均不支持“插件 A 声明依赖插件 B”。
3. **插件升级配置/存储 Schema 自动迁移钩子**：双方均未提供框架级 `onMigrate(fromVersion, toVersion)` 生命周期钩子，版本数据结构升级目前由插件自行在启动时根据 `schemaVersion` 处理。
4. **面向第三方插件的宿主多语言运行时 API**：uTools 仅在宿主与 `apisdk.js` 内部报错使用 `t()`，未暴露给第三方插件；WebTools 亦由插件自行处理 i18n。

---

## 附录 A：代码级缺陷清单（非能力缺口）

以下均为已核实的**实现缺陷、边界校验漏洞或类型不同步**，属于质量/安全修复范畴，不计入上文能力对照表：

| 编号 | 类别 | 源码位置 | 缺陷摘要 |
| --- | --- | --- | --- |
| A1 | 运行时崩溃 | `clipboard_history.rs:167,195,241,503-524` + `native-manager-commands.ts:88` + `protocol.mjs:141` + `web-plugin-bridge.ts:190-193,204` | `ClipboardHistoryRecord.source_app` 经 `current_foreground_process_name()` 真实写入进程名（非窗口标题，本机实测 51/51 条均非空）；Electron 校验 UTF-16 ≤128 而 SDK 校验 UTF-8 ≤256B，≥86 汉字进程名会令 `encodeMessage` 抛错并触发 `WebPluginBridge.fatal` 关闭插件窗口 |
| A2 | 安全配额失效 | `prototype/slint-launcher/src/input_sim.rs:42-53` | Windows 上 `std::time::Instant` 基于 `QueryPerformanceCounter` 自系统开机起算；系统开机后 60 秒内 `Instant::checked_sub(60s)` 返回 `None`，`.unwrap_or(now)` 使 `cutoff == now` 清空历史计数，导致 `type_text` 滚动配额失效 |
| A3 | 键鼠卡键风险 | `prototype/slint-launcher/src/input_sim.rs:166-184,206-219` | `keyboard_tap` 调 `SendInput` 部分成功（`0 < sent < inputs.len()`）时直接返回 `Err`，未补发已按下修饰键的 `KEYEVENTF_KEYUP` |
| A4 | 订阅状态机竞态 | `electron/main.ts:195-205` + `webtools-plugin/declarative-v1/web/bridge-client.mjs:44-58` | 并发首订时订阅者 A 失败但 B 见 `wasEmpty=false` 直接假成功；SDK 侧退订/订阅失败被 `.catch` 吞错后状态失步 |
| A5 | 脏上下文残留 | `prototype/slint-launcher/src/app.rs:1357-1369` + `visual.rs:1488-1508` | `last_active_window_slot` 仅写入 `Some(info)` 永不清空；原窗口关闭或从桌面唤起时返回过时窗口信息 |
| B1 | 并发无串行化 | `prototype/slint-launcher/src/app.rs:2635-2678` + `paste_target.rs:109-165` | `PasteUnified` 每次直接 `thread::spawn`，无互斥锁串行化写剪贴板/抢焦/发 `Ctrl+V` |
| B2 | 缺失手势门控 | `electron/plugins/web-host-capabilities.ts:430-435` + `main.ts:1241-1244` | `host.returnToLauncher` 无 `hasForegroundGesture()` 校验，且直接操作窗口绕过 `PluginWindowManager` |
| B3 | 校验正则漂移 | `webtools-plugin/declarative-v1/web/capability-methods.mjs:187` vs `runtime/manifest-v1.mjs:9,12` | `host.redirect` 允许 `_` 且长度限 1–64，与 Manifest v3 插件 ID（3–128、禁 `_`）双向不一致 |
| B4 | 边界函数漏洞 | `prototype/slint-launcher/src/clipboard_history.rs:430-435` | `is_safe_image_file_name(".png")` 因空切片 `.all()` 返回 `true`（注：Electron 侧 `native-manager-commands.ts:135` `/^\d{1,20}\.png$/` 已兜底拦截） |
| C1 | 开发态投影遗漏 | `electron/plugins/plugin-development.ts:105-118` | `nativeProjection()` 仅投影 `node-command` 且遗漏 `windowFilter` 字段 |
| C2 | 协商状态不重置 | `crates/webtools-ipc/src/session.rs:1381-1383` | 重复 `plugin-host-capabilities-negotiate-v1` 未包含 `active-window-context-v1` 时不将 `active_window_negotiated` 复位为 `false` |
| C3 | 子窗复用劫持 | `electron/plugins/plugin-window-manager.ts:847-852` | 主窗隐藏且存在 `detachedChild` 时，再次激活主 feature 会优先弹出子窗而非主窗 |
| D1 | 类型定义遗漏 | `webtools-plugin/declarative-v1/node.d.mts:17` vs `electron/plugins/plugin-command-entry.ts:65` | `CommandInvocation.webtools.context` 类型缺少运行时已暴露的 `activeWindow()` |
| D2 | 双份类型不同步 | `webtools-plugin/declarative-v1/types.d.ts` vs `runtime-v3/manifest-v3.d.mts:40,43` | `types.d.ts` 缺失 `windowFilter` 与 `mcpTool` 声明 |
| D3 | 浅冻结不彻底 | `webtools-plugin/declarative-v1/web/bridge-client.mjs:137` | `context.activeWindow()` 返回对象仅做顶层 `Object.freeze`，嵌套 `rect` 对象仍可变 |

---

## 附录 B：验证结论修正记录

| 编号 | 原结论 | 修正后 | 证据（文件:行） |
| --- | --- | --- | --- |
| A1（原清单） | 称 `sourceApp` 来自“长标题应用”（窗口标题） | `sourceApp` 实际为进程名 `info.process_name`；写入路径经 `current_foreground_process_name()` 真实可达（非永远为 `None`，本机实测 51/51 条均非空），保留在附录 A 不降级 | `prototype/slint-launcher/src/clipboard_history.rs:18-23,167,195,241,425-428,494-524`、`%APPDATA%\Nook\clipboard-history\index.json` |
| A2（原清单推演） | 称“进程启动后 30 秒内”触发配额清空 | Windows 下 `std::time::Instant` 基于 `QueryPerformanceCounter` 自**系统开机**起算，仅在**系统开机后 60 秒内**触发 `checked_sub(60s) == None` | `prototype/slint-launcher/src/input_sim.rs:42-53` |
| B2（原清单行号） | 标注 `web-host-capabilities.ts:401-412` | 实际位于 `web-host-capabilities.ts:430-435` | `electron/plugins/web-host-capabilities.ts:430-435` |
| B4（原清单行号） | 标注 `clipboard_history.rs:413-418` | 实际位于 `clipboard_history.rs:430-435`（且 Electron 侧 `native-manager-commands.ts:135` `/^\d{1,20}\.png$/` 已拦截） | `prototype/slint-launcher/src/clipboard_history.rs:430-435`、`electron/services/native-manager-commands.ts:135` |
| C2（原清单行号） | 标注 `session.rs:1374-1376` | 实际位于 `session.rs:1381-1383` | `crates/webtools-ipc/src/session.rs:1381-1383` |
| C4（原清单语义） | 称“manifest v3 有 `dependencies` 但宿主无依赖解析/安装” | `validateDependencies` 为包内静态 `node_modules` 文件归属审计清单，宿主无联网装依赖代码；对比逆向证实 uTools 亦采用 `.upxs` 自包含打包、不提供运行时 npm 安装 | `webtools-plugin/declarative-v1/runtime-v3/manifest-v3.mjs:186-213`、`newUtools/analysis/decompiled/main.functions.json`（`readPluginInfoFromUpxs`/`unpackUpxs`） |
| `external.open`（初版文档） | 初版引用 `web-host-capabilities.ts:489-496`，且第 5.1 节仅列 `bridge-client.mjs`、`index.d.ts`、`web-plugin-runtime.ts` | 修正行号为 `web-host-capabilities.ts:515-522`；明确 `capability-methods.mjs:4,233-238` 已有校验，缺口为 `bridge-client.mjs`、`web/index.d.ts`、`web-plugin-runtime.ts`、`web-plugin-preload-client.ts` 四处 | `webtools-plugin/declarative-v1/web/capability-methods.mjs:4,233-238`、`electron/plugins/web-host-capabilities.ts:515-522`、`electron/plugins/web-plugin-runtime.ts`、`electron/plugins/web-plugin-preload-client.ts` |
| `startDrag`（初版文档） | 未注明 uTools 与 WebTools 底层实现是否同源 | 补充字节码实证：uTools 主进程通过 `event.sender.startDrag` + `nativeImage.createFromBuffer` 实现，与 WebTools `targetContents.startDrag` 同走 Electron `WebContents.startDrag` | `newUtools/analysis/decompiled/main.disasm.txt:89113-89120`、`electron/plugins/electron-plugin-host.ts:248-252` |
