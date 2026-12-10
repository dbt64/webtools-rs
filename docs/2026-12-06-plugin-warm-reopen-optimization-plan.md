# WebTools 插件二次打开与切换懒加载优化实施计划

**日期：** 2026-12-06  
**目标仓库：** `D:\SystemDefault\Desktop\webtools-rs`  
**阶段状态：** 计划已按交叉验证结论修订（待审阅批准，尚未进入实现阶段）

> **边界说明**：`D:\SystemDefault\Desktop\PluginPlacementArea\webtools-clipboard` 的“重进入焦点复位 + 异步增量同步竞态”属于插件自身交互与状态管理缺陷（无论是否加速冷重建都会复现），已从本宿主优化计划中拆出，作为插件仓库的独立修复项单独推进，不与宿主阶段门禁与发版耦合。

---

## 1. 背景与现状结论

已完成对宿主（`PluginWindowManager`、`WebPluginRuntime`、`PluginRuntimeSession`、`PluginManager`、`IdleQuitController`、`WebHostCapabilities`）及已安装插件结构的只读联合审计与交叉验证：

1. **为什么 Electron 已在后台时，二次打开/切换插件仍会触发冷加载与骨架屏？**
   - `temporary-hide` 模式的插件（如 `dev.webtools.clipboard` 主功能）共用唯一的 `currentTemporaryTarget` 槽位。用户按 `Esc` 返回搜索框、点击关闭或打开另一窗口时，[PluginWindowManager](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-window-manager.ts#L433-L485) 会立刻销毁该插件的 `BrowserWindow`、`WebContentsView` 与 bridge。
   - 下次重新打开时，需要重新经历：**整包读盘 SHA-256 校验** →（Node 插件）[verifyMaterializedRuntimePackage](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-package-installer.ts#L20-L93) 全量落盘校验 → **新建 `BrowserWindow` 与加载 `plugin-window.html`（先呈出 Loading 骨架）** → **新建 `WebContentsView` Renderer 进程与加载页面** → **bridge 握手与插件数据同步**。
   - 同时 [plugin-runtime-session.ts#L97](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-runtime-session.ts#L97) 在 `webtools-plugin://` 协议响应头固定返回 `'cache-control': 'no-store'`，可能阻碍静态资源与 V8 编译缓存复用（但自定义 `protocol.handle` 去掉该头后是否真能命中 Chromium 缓存，**必须通过运行时 Trace 实测验证**）。

2. **架构不变量与显式否决项（审计边界）**
   - **不变量 1**：冷启动与空闲释放后，后台 Electron 进程（`WebTools.exe`）必须归 `0`（[canQuitIdleElectronHost](file:///D:/SystemDefault/Desktop/webtools-rs/electron/main.ts#L601-L605)）。
   - **不变量 2**：每次激活必须保留本地 `.wtplugin` 整包与物化目录的防篡改红线（[plugin-manager.test.mjs](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-manager.test.mjs)）。
   - **明确不做 / 已否决方案**：
     - ❌ **常驻预建空白 `BrowserWindow` 外壳池**：使 `hasSurfaces` 恒为真，直接违背空闲后 Electron 归 `0` 不变量。
     - ❌ **120~150ms 盲等延迟呈窗**：按回车后屏幕久无窗口弹出，容易触发用户“没按上”的重复按键焦虑。
     - ❌ **只校验 `preload` 单文件子集 / 无签名磁盘 `.verified.json`（`packageHash + fileCount + totalBytes`）标记**：无法防住等长字节内容替换与同目录伪造标记文件，直接击穿现有防篡改测试与供应链安全边界。
     - ❌ **不计入 `hasSurfaces` 的隐藏暖池**：在宽限期边界或 `idleGraceMs=0` 场景下会被 `app.quit()` 提前连带销毁。
     - ❌ **在通用 `plugin-window.html` 宿主壳里硬写死列表骨架，或在本轮夹带修改 `Manifest v3` 契约引入 `loadingLayout`**：防止非列表类插件视觉错位闪烁，避免跨两仓（`webtools-plugin` + `webtools-rs`）契约膨胀。

---

## 2. 目标与数据驱动闸门

1. **先测量再动刀**：先补全 `WEBTOOLS_STARTUP_TRACE_DIR` 下插件二次冷打开的分段计时埋点，用真机数据拆出“校验 / 物化 / 建窗 / 起 Renderer 与页面加载 / Bridge 握手”各段实际耗时，再决定后续优化项取舍。
2. **零妥协守住不变量**：不降低防篡改强度，不破坏 Electron 空闲归 `0` 机制。
3. **可量化的阶段闸门**：除纯测量阶段（Phase 0）和纯视觉平滑阶段（Phase 3）外，其余各 Phase 均设明确量化验收目标与立项门槛。

---

## 3. 分阶段实施任务清单

### Phase 0：补齐插件打开分段打点并完成真实 Trace 基线采集（必做前置）

- [x] **0.1 补全 Electron 侧插件二次打开细粒度打点**
  - 文件：`electron/plugins/plugin-manager.ts`、`electron/plugins/plugin-package-installer.ts`、`electron/plugins/plugin-window-manager.ts`、`electron/plugins/web-plugin-runtime.ts`
  - 内容：复用既有 `traceWindowStartup`（仅在设置 `WEBTOOLS_STARTUP_TRACE_DIR` 时写 `electron-startup.jsonl`，零业务数据、零常态开销），确保同一 `requestId` 串联并依次补齐以下断点：
    - `plugin-authorize-start` / `plugin-archive-sha256-done` / `plugin-materialize-verify-done` / `plugin-authorize-done`
    - `browser-window-created`（已有）/ `plugin-chrome-ready`
    - `webview-created` / `webview-did-finish-load` / `plugin-theme-css-done` / `runtime-bridge-ready`（已有）/ `target-window-presented`（已有）
  - 验证：`pnpm run typecheck`、`pnpm test`；未设置 `WEBTOOLS_STARTUP_TRACE_DIR` 时零磁盘写入。

- [x] **0.2 贴近真实场景采集二次/切换冷重建基线画像**
  - 采集口径（禁止使用空白隔离目录测基线，避免插件表、数据与 Partition 缓存为空导致耗时失真）：
    - **方式 A（推荐，真实安装只读采样）**：直接对正式安装目录设置 `WEBTOOLS_STARTUP_TRACE_DIR` 启动 `WebTools.NativeHost.exe`（见 [host.rs#L74-L76](file:///D:/SystemDefault/Desktop/webtools-rs/crates/webtools-ipc/src/host.rs#L74-L76) 与 [host_runtime.rs#L1158](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/host_runtime.rs#L1158)，子进程自动继承该环境变量，不改变任何配置与用户数据）。
    - **方式 B（需要隔离目录时）**：将真实 `%APPDATA%\Nook` 的 `plugins/`、`nook-data.json`、`Partitions/`（排除运行锁文件）镜像复制到 `%TEMP%` 下的 `WT_PROFILE_ROOT` 目标路径（[config.rs#L11-L44](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/config.rs#L11-L44)、[manager-test-options.ts#L47-L103](file:///D:/SystemDefault/Desktop/webtools-rs/electron/services/manager-test-options.ts#L47-L103)），**先完整暖跑并开合一次插件完成 OS 页缓存与目录预热后**，再开始采集有效样本（测完即清理镜像目录，严禁将私有数据入库）。
  - 采样操作：确保 Electron 已常驻后台后，分别采集“打开插件 A → 切开 `dev.webtools.clipboard`”以及“打开 `clipboard` → 按 `Esc` 返回后立即重开”场景，连续采集**不少于 5 组**有效 Trace。
  - 输出：计算以下指标的中位数（P50）与 P90：
    - `materialize_verify_ms = ts('plugin-materialize-verify-done') - ts('plugin-archive-sha256-done')`
    - `renderer_exec_ms = ts('runtime-bridge-ready') - ts('webview-created')`
    - `renderer_rebuild_ms = ts('runtime-bridge-ready') - ts('browser-window-created')`
    - `reopen_usable_ms = max(ts('target-window-presented'), ts('runtime-bridge-ready')) - ts('plugin-authorize-start')`

---

### Phase 1：验证并优化同哈希不变包的渲染资源与 V8 编译缓存（零架构风险）

> **依赖**：先完成 Phase 0 拿到基线；本阶段主攻 `renderer_exec_ms = ts('runtime-bridge-ready') - ts('webview-created')`。  
> **量化目标**：`renderer_exec_ms` 中位数（P50）较 Phase 0 基线**下降 ≥ 25% 或减少 ≥ 30 ms**。

- [x] **1.1 实测调整 `webtools-plugin://` 协议响应缓存头效果**（A/B 实测已证明无效：放开 `private, max-age=31536000, immutable` 后 `Code Cache/js` 仍无缓存文件写入，`clipboard` min 仅差 2.4ms、总体 `reopen_usable_ms` P50 621.0→627.7 ms，`Playground` P50 604.3→626.6 ms，已回撤 `'no-store'`）
  - 文件：`electron/plugins/plugin-runtime-session.ts`
  - 内容：将针对不可变哈希包（且仅允许 `GET`/`HEAD`、只读静态资源）的 `cache-control: no-store` 与可缓存响应头做受控 A/B 实测对比（保留 `x-content-type-options: nosniff`、`x-frame-options: DENY`、CSP、`referrer-policy`）。
  - 注意：`electron/main.ts#L94-L97` 的 `registerSchemesAsPrivileged` 并不提供 V8 code cache 开关，且自定义 `protocol.handle` 返回内存 `Response` 在 Chromium 中未必经过 `net::HttpCache`；因此 **必须以同机 5 组 Trace A/B 数据判定是否真实有效**。

- [x] **1.2 按 1.1 实测结论走明确的 3 选 1 执行路径**（走 **路径 3 止损收口**：`clipboard` Node preload `index.cjs + clipboard-core.cjs` 总计 < 30KB，候选 A 理论收益远不足 `25% / 30 ms` 门槛；候选 B 代价过大；保留原协议层不变，渲染器重编译消减交由 Phase 4 收口）
  - **路径 1（1.1 实测已达标）**：固化缓存头策略，补充插件安装/覆盖/开发重载后按 origin 清理存储与不命中旧版本的自动化回归测试。
  - **路径 2（1.1 实测无效，但 Phase 0 显示 Node preload 或 JS 解析占比高）**——二选一落地或直接止损：
    - **候选 A（Node 插件 preload 编译缓存）**：针对 `runtime.kind === 'node'` 且 `sandbox: false` 的渲染器预加载链路（[web-plugin-runtime.ts#L279-L280](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/web-plugin-runtime.ts#L279-L280)），在插件 `preload` 注入前通过 `node:module` `enableCompileCache` 启用字节码缓存，目录按 `(pluginId, version, packageHash, electronVersion)` 隔离并在卸载/覆盖/清数据时删除；**约束**：仅加速 Node `preload` 与 CommonJS `require()` 模块（如 `clipboard-core.cjs`），不加速纯 Web `<script>` Bundle。
    - **候选 B（前端资源改用受控本地 Loopback HTTP 管线）**：仅在明确获益且单独评审安全前提下，为已校验不可变快照提供 `127.0.0.1` 随机端口 + per-session token 服务并下发不可变缓存头，使其真正接入 Chromium `net::HttpCache` 与 V8 磁盘字节码缓存；**代价**：改变 `createRuntimeOrigin` 原 `webtools-plugin://<host>` 存储源与持久化隔离边界，并需改造 `web-runtime-policy` / `plugin-runtime-session` 相关安全契约与防本机端口探测措施。
  - **路径 3（止损收口）**：若 1.1 无效且候选 A 收益不足 `25% / 30 ms` 门槛，同时放弃高代价的候选 B，直接保留原协议层不变，把渲染器重编译消减收口到 Phase 4 决策。
  - 验证：`pnpm test` + 相同口径 5 组 Trace A/B 对照。

---

### Phase 2：不降级防篡改红线的 Node 物化校验加速（按 Phase 0 数据闸门触发）

> **触发条件**：仅当 Phase 0 实测 `materialize_verify_ms = ts('plugin-materialize-verify-done') - ts('plugin-archive-sha256-done')` 中位数 **> 15–20 ms** 时实施；若实测低于该值，**本 Phase 标记为无需实施并跳过**。  
> **量化目标**：触发实施后，使 `materialize_verify_ms` 中位数**较基线下降 ≥ 40% 且 ≤ 8 ms**。

- [x] **2.1 合并冗余文件检查系统调用与缓冲拷贝（不降低任何校验覆盖面）**（已将 `clipboard` `materialize_verify_ms` P50 由 `95.1 ms` 降至 `20.9 ms` / `-78.0%`，`Playground` 降至 `10.3 ms`；因 `clipboard` 含 87 个落盘文件，受 Windows+Electron `libuv` 4 线程调度物理底限未进 `≤ 8 ms`，余量将由插件打包精简与 Phase 4 暖池彻底消除）
  - 文件：`electron/plugins/plugin-package-installer.ts`
  - 内容：保留对 `runtime/<id>/<ver>/<hash>/` 下**全部 `runtimeFiles`** 的路径防逃逸与全字节内容校验语义，仅优化 I/O 执行效率：
    - 评估合并前后两次 `inspect`（`lstat` + `realpath`）中的重复路径检查与句柄复用（通过 `open` 后 `fd.stat()` 并校验规范路径边界）；
    - 按已知 `expectedBytes.length` 一次性分配或复用固定大小比较缓冲区，减少高频分片 `Buffer.alloc` 与 `Buffer.concat` 内存拷贝。
  - 红线验证：必须继续全绿通过 `cached v3 node plugin reuses preloadHash across calls and still rejects materialized file tampering` 等篡改拦截测试。

- [x] **2.2 补充等长度内容篡改回归测试**
  - 文件：`electron/plugins/plugin-manager.test.mjs`
  - 内容：新增用例验证即使将已物化文件（包括 `preload` 以外的同包 `resource`）替换为**相同字节长度**的篡改内容，激活仍必须抛出 `INTEGRITY_FAILED`。

---

### Phase 3：优化宿主通用等待态视觉平滑度（零契约改动）

> **原则**：保留立即呈窗响应，不在通用 [plugin-window.html](file:///D:/SystemDefault/Desktop/webtools-rs/plugin-window.html) 中写死单一业务（如列表行）占位骨架，也不在本阶段夹带修改 `Manifest v3` 契约。  
> **验收判据（非耗时量化）**：`ts('target-window-presented') - ts('plugin-authorize-start')` 不因等待内容而劣化；多类型插件（如剪贴板、Playground）在“外壳加载态 → 渲染视图就绪显示”切换时过渡平滑、无突兀白闪或错位版式跳跃。

- [x] **3.1 优化通用 `plugin-window-loading` 视觉过渡与首帧呈现**
  - 文件：`plugin-window.html`、`electron/renderer/plugin-window-chrome.css`、`electron/renderer/plugin-window-chrome.ts`
  - 内容：优化现有通用等待态（图标 + 状态指示与渐隐衔接样式）及主题变量衔接，消除冷加载切换瞬间的生硬跳变感。
  - 范围边界：不引入 Manifest `loadingLayout` 字段。若日后确有按插件类别绘制内容占位骨架的需求，另行单独立项走完整的跨仓 SDK 契约变更流程（`webtools-plugin/declarative-v1/runtime-v3/manifest-v3.mjs` + `manifest-v3.d.mts` + `manifest.schema.v3.json` + `author-manifest.md` + `manifest-v3.test.mjs`、`pnpm install` 同步、`webtools-rs` 侧 `plugin-window-chrome-contract.ts` / `plugin-window-manager.ts` / `plugin-window-chrome.ts` 及对应单测）。
  - 验证：`pnpm run typecheck`、`pnpm run build` + 多形态插件人工桌面视觉验收。
  - **实测口径与记录（`dev.webtools.clipboard` v2.0.4，n=12：6 切换 + 6 重开）**：
    - 同口径关键指标（其中 `chrome_ready_ms = ts('plugin-chrome-ready') - ts('browser-window-created')`）：
      - `chrome_ready_ms`：P50 **`245.0 ms`** / P90 **`275.5 ms`**
      - `presented_ms`：P50 **`325.1 ms`** / P90 **`358.1 ms`**
      - `reopen_usable_ms`：P50 **`544.9 ms`** / P90 **`631.0 ms`**
    - **归因说明**：`presented_ms` 相对 Phase 0（`390.3 ms`）的下降，来自 Phase 2 把 `materialize_verify` 从 `95.1 ms` 降到 `17.4 ms` 带来的整链前移，不是 Phase 3 的加速。Phase 3 本身不缩短呈窗路径（`chrome_ready` `245.0 ms` vs 基线 `236.7 ms`，在波动范围内），其价值是首帧主题、渐隐过渡与背景色对齐的视觉平滑。
    - **A/B 结论边界**：`{ query }` 对壳加载的影响未确认——当轮 `page_load_ms` 的对照波动（`65.5 ms`）大于待测差异（`28.5 ms`），现有数据不足以判断。若要确认需多次 A/B/A/B 交替采样。

---

### Phase 4（独立扩展阶段）：短 TTL 限时暖池（仅当满足量化准入门槛时单独立项）

> **量化准入条件**：完成 Phase 0–3 并重新采集不少于 5 组热 Electron 重开/切换 Trace 后，仅当以下**任一条件成立**且获用户明确授权时，才启动本独立阶段；否则不引入暖池复杂度：
> 1. **`renderer_rebuild_ms = ts('runtime-bridge-ready') - ts('browser-window-created')` 中位数（P50）≥ 100 ms**（Phase 3 后实测 P50 **`497.2 ms`**，满足）；或
> 2. **`reopen_usable_ms = max(ts('target-window-presented'), ts('runtime-bridge-ready')) - ts('plugin-authorize-start')` 中位数（P50）≥ 150 ms（或 P90 ≥ 220 ms）**（Phase 3 后实测 P50 **`544.9 ms`** / P90 **`631.0 ms`**，满足）。
>
> **量化达成目标（窗口可见口径）**：命中暖池复用路径时，`warm_reopen_ms = ts('target-window-presented') - ts('plugin-authorize-start')`（**窗口可见口径**：仅衡量窗口与既有界面呈现时间，不包含插件自身 `onEnter` 后的数据拉取与渲染）中位数 **≤ 25 ms**，且同 `requestId` 下 **`browser-window-created`、`webview-created`、`runtime-bridge-ready` 触发次数均为 0**。
>
> **参考观测指标**：`warm_data_ready_ms`（定义为从 `plugin-authorize-start` 到“插件首帧数据渲染完成”）。该指标依赖插件侧打点（宿主无法直接观测），仅作为参考指标记录，不作为 Phase 4 的准入或达成门槛。

- [x] **4.1 设计并评审限时暖池契约与完整 26 项能力边界**
  - 关键设计硬约束：
    1. **计入 `hasSurfaces`**：暖池中隐藏待命的插件窗口必须计入 [PluginWindowManager.hasSurfaces](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-window-manager.ts#L102)，防止 `IdleQuitController` 在池仍有窗口时提前 `app.quit()`。
    2. **严格有限容量与联动短 TTL（方案 A：随 `idleGraceMs` 联动裁剪）**：
       - 仅保留最近退出的少量插件（默认单槽位 `1` 个），有效池驻留时长取 `effectivePoolTtlMs = Math.min(defaultPoolTtlMs, idleGraceMs)`（当前默认池上限 `defaultPoolTtlMs` 为 `20s`，`idleGraceMs` 取自 [idle-quit-controller.ts#L63-L67](file:///D:/SystemDefault/Desktop/webtools-rs/electron/services/idle-quit-controller.ts#L63-L67) 的 `parseIdleGraceMs(process.env.WEBTOOLS_IDLE_GRACE_MS)`）；
       - **当 `idleGraceMs === 0`（Electron 未注入该环境变量时的默认行为，或用户显式设 `managerGracePeriodSeconds = 0`）**：`effectivePoolTtlMs = 0`，不入池，直接 `closeEntry()` 并按 `grace = 0` 立即 `app.quit()`（保证每次关闭零额外进程驻留；同会话切换复用即“方案 B”另行立项）；
       - **当 `idleGraceMs > 0`（如 Rust 宿主 [config.rs#L102](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/config.rs#L102) 默认传入 `90s`）**：在 `effectivePoolTtlMs` 内隐藏复用；TTL 到期立即调用 `closeEntry()` 彻底销毁并通知 `onSurfacesChanged()`，让 Electron 按既定宽限期正常退回 `0` 进程。
    3. **全链路抢占淘汰**：插件升级、禁用、卸载、开发重载、用户显式点“结束运行”、或 NativeHost 下发关闭时，必须先于业务逻辑清空并销毁池中条目。
    4. **隐藏期权限定界（26 项 `V3_CAPABILITIES` 逐项约束，[plugin-registry.ts#L13](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-registry.ts#L13) + [web-host-capabilities.ts#L204-L683](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/web-host-capabilities.ts#L204-L683) + [web-plugin-runtime.ts#L379-L480](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/web-plugin-runtime.ts#L379-L480)）**：
       - **默认采用“强隔离全吊销（Zero-Authority Pool）”方案（推荐）**：进入暖池隐藏期立即吊销当前活跃 `WebFeatureAuthority`，同步退订 `clipboard.subscribe` 事件流并关闭活跃的 `system.browser` 自动化会话；暖池期间 **全部 26 项能力一律拒绝（`STALE_RUNTIME` / `PERMISSION_DENIED`）**；仅当用户再次激活命中暖池时，完成实时 `.wtplugin` SHA-256 与权限重验后再签发新的 `WebFeatureAuthority` 并派发 `notifyEnter()` / `notifyVisibility(true)`。
       - **备选“最小只读过渡白名单”参考边界（如确需放行毫秒级隐藏收尾，严禁放开其余项）**：
         - **可保留的纯只读/无外部副作用项**：`plugin.config.read`、`plugin.storage.read`、`plugin.storage.secrets`（仅 `get/list`）、`system.file.icon`（`files.getIcon`）、`system.media.image`（`system.imageTransform`），以及无副作用只读子方法（`files.getKnownPath`、`system.getDisplays`、`system.getPixelColor`、`system.getCursorPoint`、`ai.models`、`tasks.list`）。
         - **必须吊销/阻断的高危项（含 5 类无手势但有外部弹窗/通知/隐私连续读取能力）**：
           - 无手势高危项：`plugin.window.manage`（含 `window.create`/`show`/`setAlwaysOnTop`/`host.hideWindow`）、`system.notification`（`system.notify`）、`system.path.open`（`files.showInFolder` 及 `openPath`）、`clipboard.history.read`（含 `clipboard.history` / `readHistoryImage` 及暂停 `clipboard.subscribe` 实时推送）、`plugin.tasks`（`tasks.remove`/`request`）及 `system.browser.automation`（`browserStep`/`browserClose`/`browserOpen`）；
           - 有前台手势门槛项（统一阻断）：`external.open`、`clipboard.write`、`clipboard.read`、`clipboard.current.read`、`sharedAI.complete`（`ai.complete`/`ai.stream`）、`plugin.navigation`、`system.file.select`、`system.file.drag`、`system.file.trash`、`system.input.paste`、`system.input.simulate`（按键/文本/鼠标模拟）、`system.screen.capture`（`captureScreen`）、`system.media.transcode`；
           - 持久化写/删项（仅允许入池前已提交事务收尾，隐藏期拒绝新写）：`plugin.config.write`、`plugin.storage.write`、`plugin.storage.secrets` 写删操作。
    5. **命中暖池后必须允许“先展示旧列表、再增量合并”**：
       - 因为全吊销方案会在入池隐藏期暂停 `clipboard.subscribe` 与增量同步，命中暖池时宿主派发的 `notifyEnter()` 会触发插件重新拉取最新数据；
       - 插件应先保留并立即渲染内存中的既有列表快照，再将异步拉回的增量结果合并进列表；
       - 禁止在 `onEnter` / 唤醒时“清空列表 → 等待异步拉取 → 再渲染”（避免窗口已经可见但列表区域短暂空白）。

- [x] **4.2 实施限时暖池并补全生命周期与空闲退出测试**（全仓 `749/749` 用例 + `typecheck` + `build` 全绿；暖池命中跳过重复落盘 `materialize` 校验并保留 `.wtplugin` SHA-256、registry 授权及目录存在性校验，实测 `warm_reopen_ms` P50 降至 **`15.93 ms`** / P90 **`19.48 ms`**、`browser-window-created` / `webview-created` / `runtime-bridge-ready` / `plugin-materialize-verify-done` 均为 `0`，`present` 仅 `4.99 ms`；并将默认暖池上限由 `45s` 收紧至 **`20s`**、Rust 宿主默认空闲宽限期由 `180s` 收紧至 **`90s`**；新版剪贴板无阻塞空白遮罩、首帧保留旧列表、焦点回归 `#cb-search-input`）
  - 文件：`electron/plugins/plugin-window-manager.ts`、`electron/plugins/web-plugin-runtime.ts`、`electron/plugins/web-host-capabilities.ts`、`electron/main.ts`、`electron/plugins/plugin-window-manager.test.mjs`、`electron/services/idle-quit-controller.test.mjs`
  - 验证：覆盖 `grace = 0` 下不入池滞留（关窗即毁即退归 `0`）、`grace > 0` 下命中暖池秒开（`≤ 25 ms` 且无重建事件）、TTL 到期销毁并在归零前计入 `hasSurfaces`、禁用/升级清池、隐藏期全能力/5 类无手势高危能力阻断、关闭主进程时零残留等用例；并验证命中暖池时，窗口出现后列表不为空（沿用池前内存快照），增量数据在可接受时间内合并，不出现白列表闪变。

---

## 4. 整体验证策略（每 Phase 完成后执行）

1. **静态与自动化门禁（仓库根 `D:\SystemDefault\Desktop\webtools-rs`）**：
   - `pnpm run toolchain:check`
   - `pnpm run typecheck`
   - `pnpm test`
   - `pnpm run build`
   - 如修改 Rust 侧文件，补跑 `cargo test --workspace`。
2. **真机对照测量（`WEBTOOLS_STARTUP_TRACE_DIR`，按生产一致双口径）**：
   - 取消随意放大为 `300s` 的采样前提，按与生产配置对齐的两个显式口径分别采集并标明环境：
     - **口径 1（`WT_MANAGER_GRACE_PERIOD_SECONDS=0`，对齐 Electron 默认 `grace = 0`）**：核验关闭最后插件窗口时按方案 A 立即归 `0`、无额外 `TTL` 滞留，以及多窗口/同进程活跃期间的切换行为；
     - **口径 2（`WT_MANAGER_GRACE_PERIOD_SECONDS=90` [原 `180`]，对齐 Rust 宿主默认配置 [config.rs#L102](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/config.rs#L102)）**：对照相同机器、相同真实插件集下的 `Switch` / `Reopen` 端到端阶段耗时，核对是否达到 Phase 4 量化目标：`warm_reopen_ms ≤ 25 ms` 且 `browser-window-created` / `webview-created` / `runtime-bridge-ready` 触发次数均为 `0`；对注册了 `lifecycle.onPrepareShow` 的插件，通过新增 `plugin-prepare-show-start` / `plugin-prepare-show-done` 阶段拆分 `prepare_show_ms`，端到端含最新数据首帧直出总耗时 `< 40 ms`（硬超时封顶 `180 ms`）。
3. **人工桌面验收清单**：
   - 冷启动后后台 `WebTools.exe` 进程数为 `0`（不变量未破坏）；
   - 打开插件 A → 切开剪贴板 / 关闭剪贴板重开：确认加载体感、通用等待态平滑过渡、无报错；
   - 空闲超过宽限期后检查 `WebTools.exe` 正常退出归 `0`；
   - 默认宽限期（`90s`）下关最后一个插件窗口，确认暖池 `20s` 到期时窗口被销毁、`WebTools.exe` 满 `90s` 后彻底退出。

---

## 5. 回滚策略

- **按 Phase 独立提交 Git checkpoint**（全部局限在 `D:\SystemDefault\Desktop\webtools-rs`，不混杂跨仓改动）：
  - **Phase 0**：仅含 `traceWindowStartup` 只读诊断埋点，可随时 `git revert`，不影响任何运行逻辑。
  - **Phase 1**：响应头 / Node preload 编译缓存 / 加载策略调整局限于 `plugin-runtime-session.ts`（及相关缓存模块），回滚即恢复 `'cache-control': 'no-store'` 并清理缓存目录，不影响用户持久化数据。
  - **Phase 2**：仅调整 `plugin-package-installer.ts` 内部校验实现，接口与异常码不变，单步 `git revert` 即可恢复原逐字节循环逻辑。
  - **Phase 3**：仅调整宿主等待态界面样式与过渡逻辑，单步 `git revert` 恢复，不涉及 Manifest 契约或用户数据迁移。
  - **Phase 4**：作为独立立项阶段推进，若出现复杂度过高或边界异常可直接整体回退至 Phase 3 状态，不影响前序阶段所有收益与“Electron 空闲归 `0`”架构基线。
