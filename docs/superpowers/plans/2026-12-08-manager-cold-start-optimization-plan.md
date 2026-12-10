# Manager 开机首次冷启动优化实施计划（A 档）

- **日期**：2026-12-08
- **目标仓库**：`D:\SystemDefault\Desktop\webtools-rs`（不改动 `webtools-plugin`、外部插件或旧版 WPF 仓库 `HomePage`）
- **基线版本**：`20261207-230457`（基于 `7832a75` 后的工作区，当前零红基线：Rust `241 passed / 0 failed / 22 ignored`，Electron `tests 755 / pass 755 / fail 0`）
- **核心目标**：根治 `7832a75` 引入的反优化与打包/加载瓶颈，在不破坏任何架构不变量的前提下，将开机后首次打开 Manager 的软件层耗时压到最低，所有优化必须以改造前后同机实测瀑布数据为判据。

---

## 1. 不可破坏的架构与测试不变量

1. **Native 常驻，Electron 按需**：开机冷启动后未触发用户交互前，Electron（`WebTools.exe`）进程数严格为 **`0`**；不引入永久 keep-warm。
2. **所有权唯一与权限零降级**：
   - 并行预建的 `managerWindow` 在收到 NativeHost 权威 `open-page` 指令并完成所有权同步前，必须严格保持不可见（`show: false, opacity: 0`）；
   - `PluginManager.authorizeWebFeature` 无论后台水合是否完成，仍强制实时读取并校验 `.wtplugin` SHA-256 与物化完整性（由 `plugin-manager-lazy-init.test.mjs` 守门）。
3. **测试契约红线**：
   - 不得用宏观 `setTimeout` 延后 `src/App.vue` 首屏 `refreshPlugins()`（必须保持 `src/features/plugins/catalog-app-lifecycle.test.mjs` 的 `await tick()` 契约）；
   - 主进程构建 chunk 必须保持平铺在 `out/main/` 目录内（禁止产生子目录导致 `__dirname` 相对 `../preload` / `../renderer` 偏移）。
4. **实证与三态分报**：严禁只凭静态推测宣称变快；区分“构建通过”“自动化测试通过”“开机重启冷盘真机验收（需要运行时验证）”。

---

## 2. 当前实测基线（修改前）

由隔离采样脚本（镜像真机 498 KB `nook-data.json` 与 3 个已安装插件 / 38 个历史包）及 `measure-main-requires.mjs` 测得：

| 指标 | 当前基线 | 核心瓶颈 |
|---|---|---|
| `app.asar` 体积 / 文件数 | **`50.4 MB` / `6,500+` 文件** | `out/` 仅 `1.8 MB / 31` 文件；`dependencies` 混入前端构建期包与废弃孤立依赖 |
| 主进程顶层外部 `require` 耗时 | **`127.60 ms`**（28 模块） | `ajv/dist/2020.js` 单家 **`87.74 ms`**（被静态 `import` 击穿懒加载），`smol-toml` + `ffmpeg-static` + `webtools-plugin-sdk` 约 `40 ms` |
| OS 冷缓存首跑（0 插件） | **`1,228 ms`** | `spawn→mono` `349 ms` + `main-entry` `187.6 ms` + `app-ready` `282.1 ms` + `host-ready` `67 ms` + 首窗渲染 `334.5 ms` |
| OS 热缓存 + 真机 3 插件 | **`665.5 ms`** | 首窗黄金期抢跑 `plugin-archive-sha256` (`124 + 29.3 ms`) + `materialize` (`82.1 ms`)；`mounted→page-usable` 卡 **`146.1 ms`** |
| 真机 `v8-compile-cache` 目录 | **`106` 文件 / `1.6 MB`** | `main-[hash].js` 发版变名致主 chunk 100% 未命中并堆积碎文件 |

---

## 3. 分步实施任务（按依赖顺序）

### Task 1：`app.asar` 依赖瘦身（`50.4 MB` → 目标 `< 5 MB`）

- **前置依赖**：无（需用户明确批准清理废弃孤立文件与依赖）。
- **改动文件**：
  1. `package.json`：
     - 将已被 Vite 编译进 `out/renderer/` 的前端构建期依赖 `@lucide/vue`、`vue` 从 `dependencies` 移至 `devDependencies`（约减 `29.6 MB / 4,000+` 文件）；
     - **（待用户确认）** 从 `dependencies` 移除确认零引用的 `pinyin-pro`（`0.86 MB`）与仅被废弃文件引用的 `@modelcontextprotocol/sdk`（连带 `zod` / `hono` / `jose` / `express-rate-limit` 约减 `10.5 MB / 1,800` 文件）；
     - 保留 `ffmpeg-static`（`electron/plugins/media-transcode.ts` 仍在用，位于 `asarUnpack`）、`ajv`、`smol-toml`、`yauzl`、`webtools-plugin-sdk`。
  2. **（待用户确认）** 删除孤立无调用文件 `electron/plugins/plugin-mcp-service.ts`（当前 MCP 服务已迁至 Rust `crate::mcp_server` + Electron `NativeMcpGateway` + `McpToolExecution`，全仓 `git grep PluginMcpService` 零调用）。
  3. 执行 `pnpm install --offline` 刷新 `pnpm-lock.yaml`（严格不升级任何保留依赖的版本）。
- **验证方式**：
  - [ ] `pnpm run typecheck && pnpm test && pnpm run build` 全绿；
  - [ ] 使用 `electron-builder --win --x64 --dir` 临时目录打包，核对 `resources\app.asar` 体积与内部文件数显著下降且 `app.asar.unpacked\node_modules\ffmpeg-static\ffmpeg.exe` 完整存在；
  - [ ] 核对 `scripts/verify-plugin-runtime-packaged.mjs`（含 `yauzl` / Node 插件依赖校验）或全仓单测无回归。
- **回滚方式**：还原 `package.json`、`pnpm-lock.yaml` 与 `electron/plugins/plugin-mcp-service.ts`，重跑 `pnpm install --offline`。

---

### Task 2：修复主进程“假懒加载”并实测取舍 `v8-compile-cache`

- **前置依赖**：Task 1。
- **改动文件**：
  1. `electron/plugins/mcp-tool-execution.ts`：
     - 将第 4 行顶层静态 `import { compileToolSchema } from './mcp-tool-schema.ts'` 改为 `run()` 实际校验工具入参/出参时动态 `const { compileToolSchema } = await import('./mcp-tool-schema.ts')`；
     - 消除 `electron-vite build` 的 `(!) mcp-tool-schema.ts is dynamically imported by package-validator.ts but also statically imported by mcp-tool-execution.ts` 警告，确保 `ajv/dist/2020.js`（`87.74 ms`）彻底移出冷启主链。
  2. `electron/plugins/mcp-agent-config.ts`：
     - 将第 4 行顶层 `import { parse, stringify } from 'smol-toml'` 改为仅在解析/写入 `.toml` 配置时动态 `await import('smol-toml')`。
  3. `electron/plugins/media-transcode.ts`：
     - 将第 5 行顶层 `import ffmpeg from 'ffmpeg-static'` 改为 `transcodeMedia()` 内按需动态 `const { default: ffmpeg } = await import('ffmpeg-static')`。
  4. `electron/plugins/package-validator.ts` / 其余主进程重依赖核查：
     - 检查构建后 `out/main` 顶层剩余外部 `require` 清单，若 `yauzl` 或 `webtools-plugin-sdk` 的包校验子模块（`package-v1/v2/v3.mjs`）仅在安装/校验插件时触发，评估改为按需动态导入（不破坏同步 `ManifestV2ValidationError` / `ManifestV3ValidationError` 语义）。
  5. `electron.vite.config.ts`、`electron/bootstrap.ts`、`electron/services/compile-cache.ts` & `electron/services/compile-cache.test.mjs`：
     - 评估并实测两种配置在同机上的冷/热启耗时与缓存文件数：
       - **方案 2A**：主进程主入口稳定 chunk 命名（平铺在 `out/main/`，不带跨发版失效 `[hash]`，如 `chunkFileNames: '[name].js'`），同机测开启 `v8-compile-cache` 的缓存文件数与收益；
       - **方案 2B**：移除 `bootstrap.ts` 启动期 `enableHostCompileCache()` 碎文件读写，合并主入口减少异步 `import('./main.ts')` 一跳。
     - 以实测数据决定保留 2A 或 2B，并同步更新 `compile-cache.test.mjs`（无论哪一种，保留“主进程产物全部平铺于 `out/main/`、不含子目录偏移”防回归测试）。
- **验证方式**：
  - [ ] `pnpm run build` 输出中 **零** `dynamically imported ... but also statically imported` 警告；
  - [ ] 运行 `measure-main-requires.mjs`，确认 `out/main` 启动入口顶层不再包含 `ajv`、`smol-toml`、`ffmpeg-static`，总外部 `require` 耗时从 `127.60 ms` 大幅下降（目标 `< 35 ms`）；
  - [ ] 同机对比方案 2A vs 2B 的 `mono→main-entry` 与总呈窗耗时并记录真实数字；
  - [ ] `pnpm run typecheck`、`pnpm test` 全绿。
- **回滚方式**：还原上述 4–6 个文件即可独立回退。

---

### Task 3：消除首窗黄金期后台抢跑与 `146 ms` 渲染等待

- **前置依赖**：Task 2。
- **改动文件**：
  1. `electron/main.ts`：
     - **推迟后台水合与 4 项全量投影（L1671-1684）**：不再在 `electron-host-ready` 后 `setTimeout(..., 0)` 立即执行 `syncNativeWebsiteProjection()` 与 `pluginManager.hydrateInstalledPackages()`；改为封装幂等函数 `schedulePostStartupBackgroundWork()`：
       - 一旦首次目标窗口完成 `presentPluginWindow`（即 `target-window-presented` 之后）立即调度执行；
       - 若为无首窗纯预热会话（如仅唤起 Launcher 预热），设置 `400 ms` 兜底定时器（`.unref()`，不阻塞空闲退出），一旦收到首窗打开请求则取消兜底定时器改等首次呈窗后触发。
     - **消除 `markManagerRendererReady` 的 Pipe 串行阻塞（L790-800）**：`managerRendererReady = true` 后立即并行调用 `deliverPendingNativeIntent()` 与 `nativeManagerClient.request('manager-renderer-ready', {})`，不再阻塞等 Rust Pipe 回包才通知前端切页（失败仍保留原有错误处理）。
  2. `electron/plugins/plugin-manager.ts`、`electron/plugins/plugin-catalog.ts`、`electron/ipc/plugin-catalog-handlers.ts`、`src/shared/ipc.ts`、`electron/preload.ts`、`src/App.vue`：
     - **堵住隐蔽触发链**：当前 `App.vue:147` 挂载即调 `refreshPlugins()` → `pluginCatalog.list()` → `pluginManager.list()` → **`await this.ensureHydrated()`**，即使挪走了 `setTimeout(0)`，该路径仍会在 `mounted` 瞬间同步引爆 38 个历史包的孤儿扫描与 `.wtplugin` 校验；
     - 改造为：`PluginManager.list(options?: { hydrate?: boolean })` 默认 `hydrate = true` 保持全部既有单测与调用方语义不变；新增快速快照模式（`hydrate: false`，直接返回已加载的 `registry.json` 内存记录，不读 `.wtplugin`）；
     - `PluginCatalog.list(session, options?: { fast?: boolean })` 在首窗初始渲染尚未进入插件管理页时（`App.vue` 首次 `onMounted` 请求）走快速快照，保证 `App.vue` `onMounted` 在 1 个微任务内立即完成（**严格满足 `catalog-app-lifecycle.test.mjs` 的 `await tick()` 契约**）；
     - 进入插件管理页（`showPluginCenter()` / `selectPluginDetail()`）、响应 `select-plugin` / `open-plugin` / `open-feature` 意图、或后台水合完成后刷新时走完整 `list()`（`hydrate: true`），确保插件详情页、MCP 工具数与 `webFeatures` 始终完整准确。
  3. 补充单测（`electron/plugins/plugin-manager-lazy-init.test.mjs` 及/或 `electron/plugins/plugin-catalog.test.mjs`）：
     - 断言 `list({ hydrate: false })` 在 `deferPackageValidation: true` 下 0 次读取 `.wtplugin`，且 `list()` 默认行为仍完整水合；
     - 断言 `catalog-app-lifecycle.test.mjs` 全部通过且无回归。
- **验证方式**：
  - [ ] 运行 `profile-manager-cold-start.mjs --with-plugins`（带真机 3 插件 + 498 KB `nook-data.json`）：
    - 确认 `plugin-archive-sha256-done` 与 `plugin-materialize-verify-done` **全部发生在 `target-window-presented` 之后**（呈窗前为 0 次）；
    - 对比 `manager-renderer-mounted → manager-page-usable` 耗时从 `146.1 ms` 显著回落；
  - [ ] `pnpm run typecheck && pnpm test` 全绿。
- **回滚方式**：还原 `main.ts`、`plugin-manager.ts`、`plugin-catalog.ts`、`App.vue` 与对应 IPC/单测变更。

---

### Task 4：“直接打开 Manager”路径并行建窗（折叠 Pipe 握手与建窗串行）

- **前置依赖**：Task 3。
- **改动文件**：
  1. `crates/webtools-ipc/src/host.rs`：
     - `HostOptions` 新增 `pub initial_surface_hint: Option<&'static str>`（默认 `None`）；当为 `Some("manager")` 时注入环境变量 `WEBTOOLS_INITIAL_SURFACE=manager`，否则移除该环境变量；仍保留 `WEBTOOLS_ELECTRON_HOST_ONLY=1` 防止任何场景下未授权自动弹窗。
  2. `prototype/slint-launcher/src/host_runtime.rs` & `prototype/slint-launcher/src/app.rs`：
     - 仅在 `open_manager_page()` 首次冷拉起 Electron（当前无存活 `HostRuntime`）时传递 `initial_surface_hint: Some("manager")`；
     - `prewarm_manager_if_needed()`、打开翻译窗、呼出独立插件窗等路径均保持 `None`（绝不白建 Manager 窗口浪费内存）。
  3. `electron/main.ts`：
     - 在 `app.whenReady()` 中 `await dataStoreLoad` 完成后，若 `nativeManaged && process.env.WEBTOOLS_INITIAL_SURFACE === 'manager'`，设置 `awaitingInitialNativeManagerIntent = true` 并立即调用 `createWindow()`，使 `BrowserWindow` 创建与 `index.html` 加载与 `connectNativeHost()`、`pluginHost.manager.initialize()`、`synchronizeNativeOwnership()` 并行推进；
     - 在 `window.once('ready-to-show', ...)` 中增加守卫：当 `awaitingInitialNativeManagerIntent || pendingNativeIntent` 时**严禁直接 `show()`**；仅当收到权威 `open-page` 指令并完成 `waitForNativeIntentAcknowledgement` 后清除标志并由 `presentPluginWindow(managerWindow)` 展示；
     - 若启动后收到的是非 Manager 指令（如竞态下先到 `open-translation` / `feature-invoke` / `shutdown-manager`）或 Pipe 连接失败，立即清除标志并关闭/销毁未呈现的预建窗口（遵循唯一 Ownership 与可干净退出）。
  4. 新增 Rust 与 Electron 单测：
     - Rust：验证 `HostOptions` 仅在显式设 `initial_surface_hint = Some("manager")` 时设置 `WEBTOOLS_INITIAL_SURFACE=manager`，预热路径不设置；
     - Electron：验证并行预建窗在未收到权威指令前保持隐藏（不抢显），收到 `open-page` 后复用该已加载窗口且不重复新建 `BrowserWindow`。
- **验证方式**：
  - [ ] 跑 `profile-manager-cold-start.mjs`（模拟透传 `WEBTOOLS_INITIAL_SURFACE=manager`）验证 `manager-window-created` 提前至 `data-store-loaded` 之后，且 `target-request-received → target-window-presented` 延迟显著压缩；
  - [ ] 跑 Rust `cargo test -p webtools-ipc -p slint-launcher` 与 Electron `pnpm test` 全绿；
  - [ ] 验证纯预热模式（不带 hint）绝不创建 `managerWindow`，空闲到期后正常退出归 `0`。
- **回滚方式**：移除 `initial_surface_hint` 与 `WEBTOOLS_INITIAL_SURFACE` 分支，恢复 `open-page` 收到后再 `createWindow()`。

---

### Task 5：修复 `prefetch.rs` 抢盘缺陷并实测评估预读方案

- **前置依赖**：Task 1（`app.asar` 瘦身后才能准确测预读真实收益）。
- **改动文件**：
  1. `prototype/slint-launcher/src/app.rs`：
     - 将 `prefetch_cancelled: Arc<AtomicBool>` 存入 `LauncherApp` 结构体；
     - 在 `ensure_manager()` 拉起 Electron 前**第一时间**执行 `self.prefetch_cancelled.store(true, Ordering::Relaxed)`，彻底杜绝开机高 I/O 窗口下与正在启动的 Electron 抢盘。
  2. `prototype/slint-launcher/src/prefetch.rs`：
     - 补齐 `collect_targets` 遗漏的 Chromium 冷启关键资源：`resources.pak`、`chrome_100_percent.pak`、`chrome_200_percent.pak`、`d3dcompiler_47.dll`（并同步更新单测 `collects_expected_targets_in_order_without_duplicates`）；
     - 评估并实测对比 Windows 原生 `SEC_IMAGE` 映射 + `PrefetchVirtualMemory`（针对 `.exe`/`.dll`）与纯顺序读在清 Standby List 冷缓存下的冷启收益（零 Electron 进程）；
     - **以实测数据做最终取舍**：若清缓存 A/B 对比有稳定净收益则保留，否则在 `config.rs` 中默认关闭预读（保留配置项可手动开关），绝不保留负优化或无收益的后台扫盘。
  3. 新增 Rust 单测：验证 `ensure_manager` 调用立即将 `prefetch_cancelled` 置为 `true`。
- **验证方式**：
  - [ ] `cargo test --manifest-path 'D:/SystemDefault/Desktop/webtools-rs/Cargo.toml' -p webtools-ipc -p slint-launcher` 全部通过且无新警告；
  - [ ] 产出新 `win-unpacked` 后在清 Standby List 条件下（或隔离冷缓存）对比预读开/关的 `spawn→mono` 与 `main-entry→app-ready` 真实毫秒数。
- **回滚方式**：还原 `app.rs` 与 `prefetch.rs` 即可独立回退。

---

### Task 6：全链路同机量化验收、零红门禁与交付打包（按需）

- **前置依赖**：Task 1–5 全部完成。
- **验收步骤**：
  1. **同机对比报表**（使用相同 498 KB `nook-data.json` + 真机 3 插件镜像）：
     - [ ] `app.asar` 大小与文件数前后对比；
     - [ ] `measure-main-requires.mjs` 分模块耗时前后对比；
     - [ ] `profile-manager-cold-start.mjs`（工况 A 0 插件 + 工况 B 真机 3 插件）全瀑布各阶段毫秒数前后对比。
  2. **三端/全仓自动化零红门禁（贴完整原文数字，严禁截断）**：
     - [ ] `pnpm --dir 'D:/SystemDefault/Desktop/webtools-rs' run toolchain:check`
     - [ ] `pnpm --dir 'D:/SystemDefault/Desktop/webtools-rs' run typecheck`
     - [ ] `pnpm --dir 'D:/SystemDefault/Desktop/webtools-rs' test`
     - [ ] `pnpm --dir 'D:/SystemDefault/Desktop/webtools-rs' run build`
     - [ ] `cargo test --manifest-path 'D:/SystemDefault/Desktop/webtools-rs/Cargo.toml' -p webtools-ipc -p slint-launcher`
     - [ ] `git status --short` 核对变更仅限计划内文件。
  3. **正式安装包与真机开机冷盘验收**（获用户确认后执行 `pnpm run package:win`）：
     - [ ] 交付新版 `WebTools-Setup-0.1.0.exe` 及 `checksums.sha256`；
     - [ ] 附人工实机验收清单（冷启动任务管理器 `WebTools.exe = 0` → 重启电脑后首次右键托盘/搜索框打开 Manager 体感计时 → 切入插件管理/设置/MCP 核验功能正常 → 关闭全部窗口等待宽限期确认 Electron 干净退出归 `0`）。

---

## 4. 风险与待确认事项

1. **待用户批准清理清单（Task 1）**：是否确认删除零引用的孤立文件 `electron/plugins/plugin-mcp-service.ts`，并从 `package.json` `dependencies` 移除 `@modelcontextprotocol/sdk` 与 `pinyin-pro`？
2. **开机冷盘与 Windows Defender 首扫的物理下限**：未签名 `235 MB` `WebTools.exe` 在刚重启电脑时的磁盘冷读 + 安全软件实时首扫仍属于 OS 物理底限；A 档完成后可消除所有软件层自残与串行等待，真实开机重启体感需在装包后**运行时验证**。若实机重启后仍希望进一步消除物理底限体感，后续可再单独评估 B 档（托盘菜单打开瞬间预热）。
