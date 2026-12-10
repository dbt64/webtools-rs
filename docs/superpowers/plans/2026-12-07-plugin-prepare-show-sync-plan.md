# 通用插件呈窗前准备机制（`lifecycle.onPrepareShow`）实施计划

- **日期**：2026-12-07
- **关联主仓库**：`D:\SystemDefault\Desktop\webtools-rs`
- **关联 SDK 仓库**：`D:\SystemDefault\Desktop\webtools-plugin\declarative-v1`
- **示例验证插件仓**：`D:\SystemDefault\Desktop\PluginPlacementArea\webtools-clipboard`
- **前序基线**：Phase 4 限时暖池已完成（暖池 `20s` / 宽限期 `90s`，宿主仅呈窗 `warm_reopen_ms` P50 `15.93 ms`）

---

## 1. 背景与目标

### 1.1 根因定位
当前平台在以下 3 个环节存在通用协同缺口，导致**所有需异步对齐状态的有状态插件**（剪贴板、历史/书签/待办/AI 会话同步等）都无法同时做到“无加载遮罩”和“首帧即完整最新状态”：
1. **宿主先亮窗、后通知，且无同步回执**：[plugin-window-manager.ts](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-window-manager.ts#L917-L920) 在暖池唤醒时依次执行 `resumeFromPool()` → `notifyEnter()` → `presentWindow()`；冷启动/重建时（[L1081-L1107](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-window-manager.ts#L1081-L1107)）在 `bridge.ready` 后立即 `setVisible(true)` 并推送 `notifyEnter()`。插件异步拉取动作尚未返回，窗口已暴露给用户。
2. **暖池安全撤权产生时间差**：[web-plugin-runtime.ts](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/web-plugin-runtime.ts#L585-L606) 的 `suspendToPool()` 在隐藏期严守 Zero-Authority Pool 原则吊销 `authority` 并退订订阅，隐藏期间产生的新状态需要在再次激活后重新对齐。
3. **SDK 缺乏“呈窗前状态对齐”契约**：[index.d.ts](file:///D:/SystemDefault/Desktop/webtools-plugin/declarative-v1/web/index.d.ts#L53-L60) 的 `lifecycle.onEnter / onShow` 均为无回执单向事件。

### 1.2 设计目标与约束
- **通用平台收益**：通过 `webtools-plugin-sdk/web` 暴露统一原语 `conn.lifecycle.onPrepareShow(handler)`，所有未来插件均可一行接入，无需各自手写阻塞遮罩与超时逻辑。
- **不破坏架构不变量**：
  - 暖池隐藏期（`POOLED`）仍然 **100% 吊销权限与事件订阅**，绝不放松为后台静默窃听；
  - 不扩张 `CAPABILITIES_V3` 敏感权限闭集（`lifecycle.prepareSubscribe` / `lifecycle.prepareComplete` 与既有 `lifecycle.subscribe` 一样为内建生命周期原语，无需弹窗授权）；
  - **严格有界放行**：宿主等待回执设定硬超时上限（默认 `180 ms`），任意异常或超时立即放行呈窗并由插件后台补齐，绝不阻塞 Electron 窗口打开或导致 NativeHost 一直显示“正在打开窗口…”卡死；
  - **零侵入向后兼容**：未注册 `onPrepareShow` 的已有及无状态插件 `0 ms` 额外等待，旧宿主与旧 Preload 白名单互不崩坏。

---

## 2. 跨端架构与时序设计

### 2.1 Wire 协议扩展（闭集严格校验）
沿用 `tasks.trigger` + `tasks.complete` 同款经审计握手模式：
1. 新增 Host -> Client 事件：`lifecycle.prepareShow`
   - Payload（strict `exact` 校验）：
     `{ prepareId: string, featureId: string, generation: number, entryCount: number }`
   - `prepareId` 格式同 `executionId`（UUID 或 bounded 1..128 字符），`entryCount >= 1`、`generation >= 1`。
2. 新增 Client -> Host 能力方法（加入 `CAPABILITY_METHODS`）：
   - `lifecycle.prepareSubscribe`（payload 必须为 `null`）：插件声明已注册 `onPrepareShow`；
   - `lifecycle.prepareComplete`（payload `exact(['prepareId'])`）：插件通知宿主本次准备与本地 DOM 更新已提交。
3. 类型扩展：
   - SDK 新增 `PluginPrepareShowEvent = Readonly<{ prepareId: string; featureId: string; generation: number; entryCount: number }>` 或透传 `{ featureId, generation, entryCount }` 给开发者回调 `handler(event)`，`prepareId` 仅由 `bridge-client` 内部闭环回收，不暴露给插件业务层以防误用/伪造。

### 2.2 冷启动与暖池统一时序
1. **冷启动 / 重建路径**：
   - `PluginWindowManager.open()` 在 `runtime.openAuthority(...)` 完成后，子视图 `view` 仍处于 `setVisible(false)`（或外壳 `loading: true` 状态）；
   - 先置 `runtime.state = 'READY'` 并签发完整 `authority`（保证 `onPrepareShow` 内部可合法调用 `clipboard.history`、`storage`、`config` 等能力）；
   - **注册竞态消除**：插件在 `onMounted` 同步阶段（`await conn.ready` 之前）调用 `conn.lifecycle.onPrepareShow(...)`。`bridge-client` 收到 `ready` 后在同一微任务内立即发送 `lifecycle.prepareSubscribe`；Main 端先通过一次轻型同步栅栏（或短暂让出事件循环接收紧随 `hello` 到达的 `prepareSubscribe`）确认已订阅，随后执行 `prepareForShow()`：
     - 若已注册：下发 `lifecycle.prepareShow`（先发 `notifyEnter` 状态或带同一 `entryCount`），等待 `prepareComplete` 或 `180 ms` 超时后，再执行 `owned.loading = false` → `owned.runtime.setVisible(true)` → `notifyVisibility(true)`；
     - 若未注册：直接跳过等待，立即可见。
2. **暖池唤醒路径**：
   - `resumeFromPool()` 恢复 `READY` 与新 `authority`（此时窗口仍隐藏、`window.isVisible() === false`）；
   - 在调用 `presentWindow(pooled.window)` **之前**：执行 `await pooled.runtime.prepareForShow()`：
     - `prepareShowSubscribed` 在上次运行期已经确立，零竞态；
     - 宿主发 `lifecycle.prepareShow` → 插件拉取隐藏期增量、更新响应式状态并 `await nextTick()` 提交 DOM → 发回 `lifecycle.prepareComplete`；
     - 宿主收到回执（或超时 `180 ms`、或窗口中途被关闭抢占时立即取消）后调用 `presentWindow()`，第一帧呈屏即展示完整最新数据！
   - 若在 `prepareForShow` 异步等待期间插件被卸载/禁用/窗口关闭/`suspendToPool` 发生，`waitForPrepareShow` 立即终止且 `open()` 拒绝或清理，绝不呈出陈旧/已销毁窗口。

---

## 3. 分阶段实施任务（严格按依赖顺序）

### Task 1：扩展 `webtools-plugin-sdk` 协议与 `lifecycle.onPrepareShow`
- **依赖**：无（最先执行）
- **改动文件（`D:\SystemDefault\Desktop\webtools-plugin\declarative-v1`）**：
  - `web/protocol.mjs`、`web/protocol.d.mts`：校验并声明 `HostMessage` 的 `'lifecycle.prepareShow'` 事件 schema（`exact(payload, ['prepareId', 'featureId', 'generation', 'entryCount'])`）。
  - `web/capability-methods.mjs`、`web/capability-methods.d.mts`：加入 `'lifecycle.prepareSubscribe'` 与 `'lifecycle.prepareComplete'` 到 `CAPABILITY_METHODS` 闭集与参数/返回值校验规则。
  - `web/bridge-client.mjs`：
    - 订阅 `facade.onEvent('lifecycle.prepareShow', ...)`（兼容老 Preload `try/catch` 降级）；
    - 在 `lifecycle` 上提供 `onPrepareShow(listener)`（最多允许 4 个回调，注册首个时调用 `capability('lifecycle.prepareSubscribe', null)`；收到事件后并发或串行 `await` 所有当前回调执行完，无论回调成功还是抛错（捕获记错但不崩桥），始终发送 `capability('lifecycle.prepareComplete', { prepareId })` 防止宿主白等满超时）。
  - `web/index.d.ts`：补充 `lifecycle.onPrepareShow(listener: (event: Omit<PluginLifecycleEvent, 'phase'>) => void | Promise<void>): () => void` 类型声明（或复用 `PluginLifecyclePrepareEvent`）。
  - `tests/`：新增/补充 SDK protocol、capability-methods、bridge-client 单测（覆盖注册/注销、异步回调完结回执、回调抛错仍安全发回执、老 Preload 降级不崩溃）。
- **验证**：在 `D:\SystemDefault\Desktop\webtools-plugin\declarative-v1` 运行全量 `npm test` / typecheck；重新同步 `D:\SystemDefault\Desktop\webtools-rs` 本地依赖快照并运行 `pnpm run toolchain:check`。

### Task 2：更新宿主 Preload 白名单与 `WebPluginBridge`
- **依赖**：Task 1
- **改动文件（`D:\SystemDefault\Desktop\webtools-rs`）**：
  - [electron/plugins/web-plugin-preload-client.ts](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/web-plugin-preload-client.ts#L67)：事件白名单放行 `'lifecycle.prepareShow'`；`dispose()` 时不保留孤立状态。
  - [electron/plugins/web-plugin-bridge.ts](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/web-plugin-bridge.ts#L196-L220)：扩展 `publishEvent` 重载允许推送 `'lifecycle.prepareShow'`（严格透传 schema）。
  - `electron/plugins/web-plugin-preload-client.test.mjs`、`electron/plugins/web-plugin-bridge.test.mjs`：补充 `'lifecycle.prepareShow'` 白名单、发送校验及非法 payload 拒绝测试。
- **验证**：`pnpm run typecheck` + `node --experimental-transform-types --test electron/plugins/web-plugin-preload-client.test.mjs electron/plugins/web-plugin-bridge.test.mjs`。

### Task 3：在 `WebPluginRuntime` 实现有界 `prepareForShow` 握手与生命周期防御
- **依赖**：Task 2
- **改动文件（`D:\SystemDefault\Desktop\webtools-rs`）**：
  - [electron/plugins/web-plugin-runtime.ts](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/web-plugin-runtime.ts)：
    - RuntimeInstance 新增 `prepareShowSubscribed?: boolean` 与 `pendingPrepareShow?: { id: string; resolve: (completed: boolean) => void; timer?: ReturnType<typeof setTimeout> }`。
    - `dispatchCapability` 处理 `'lifecycle.prepareSubscribe'`（置 `runtime.prepareShowSubscribed = true` 并若存在已触发未结束阶段保持一致）与 `'lifecycle.prepareComplete'`（核对 `this.active === runtime && runtime.state === 'READY'` 及 `pendingPrepareShow.id === request.payload.prepareId` 后立刻 settle）。
    - 新增方法 `async prepareForShow(timeoutMs = 180): Promise<'completed' | 'skipped' | 'timeout' | 'aborted'>`：
      - 若未订阅 `prepareShowSubscribed`、未处于 `'READY'` 或 view 已销毁，直接返回 `'skipped'`；
      - 生成 `prepareId = randomUUID()`，记录 `entryCount`（若尚未计入本次 enter 则按 `runtime.entryCount || 1`）；
      - 在 `this.active === runtime && runtime.state === 'READY'` 下发送 `lifecycle.prepareShow`；
      - 与超时 `timeoutMs`、`suspendToPool()`、`performCloseRuntime()` 竞争 settle，返回结构化结果并清理 `pendingPrepareShow`。
    - 在 `suspendToPool()`（`POOLED` 态）和 `performCloseRuntime()`（`CLOSING`）中确保强制 settle 任何悬挂的 `pendingPrepareShow`（返回 `'aborted'`），防止挂起。
    - 冷启动竞态辅助：在 `openAuthority` `bridge.ready` 完成后、且尚未返回给 `PluginWindowManager` 前，做一次极轻的 `await runtime.bridge.ping` / microtask 同步（仅在 `bridge` 侧无额外成本 `< 1ms`），保证同步注册在 `await conn.ready` 前的 `lifecycle.prepareSubscribe` 已被 Main 接收。
  - [electron/plugins/web-plugin-runtime.test.mjs](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/web-plugin-runtime.test.mjs)：
    - 新增测试：已订阅 `prepareShow` 收到回执立刻放行；未订阅零等待跳过；超时 `180ms` 自动兜底放行不阻塞；中途 `suspendToPool`/`closeRuntime`/`authority.revoke` 立即 `'aborted'` 退出且不抛未捕获异常；非法或过期 `prepareId` 不会错误放行当前会话。
- **验证**：`pnpm run typecheck` + `node --experimental-transform-types --test electron/plugins/web-plugin-runtime.test.mjs`。

### Task 4：接入 `PluginWindowManager` 呈窗屏障与诊断 Trace
- **依赖**：Task 3
- **改动文件（`D:\SystemDefault\Desktop\webtools-rs`）**：
  - [electron/plugins/plugin-window-manager.ts](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-window-manager.ts)：
    - **暖池唤醒分支（L917-L923）**：
      `pooled.runtime.resumeFromPool(...)` → `pooled.runtime.notifyEnter()` → `traceStage('plugin-prepare-show-start')` → `await pooled.runtime.prepareForShow()` → `traceStage('plugin-prepare-show-done')` → 校验 `!pooled.closing && !pooled.window.isDestroyed() && this.windows.get(identity) === pooled && authority.isCurrent()` → 再执行 `presentWindow()` 与聚焦。
    - **冷启/重建分支（L1081-L1107）**：
      `Promise.all([shellPresentation, runtimeOpening])` 完成后、在 `owned.loading = false` 与 `owned.runtime.setVisible(!owned.search.visible)` **之前**：触发 `owned.runtime.notifyEnter()`（或先 `prepareForShow` 再显影）→ `await owned.runtime.prepareForShow()` → 再切 `owned.loading = false`、`setVisible(!owned.search.visible)` 与最终聚焦。
      （注意验证冷启时 `notifyVisibility(true)` 与 `onEnter`/`onShow` 时序，防止 `onShow` 晚到导致剪贴板重复拉两次。）
  - [electron/plugins/plugin-window-manager.test.mjs](file:///D:/SystemDefault/Desktop/webtools-rs/electron/plugins/plugin-window-manager.test.mjs)：
    - 新增断言：暖池命中时 `prepareForShow()` 必定在 `presentWindow()` 之前调用完成；若在等待 `prepareForShow()` 期间窗口被关闭/升级驱逐，不再调用 `presentWindow()`；冷启时 `prepareForShow()` 必定在 `setVisible(true)` 之前执行完成。
  - [docs/2026-12-06-plugin-warm-reopen-optimization-plan.md](file:///D:/SystemDefault/Desktop/webtools-rs/docs/2026-12-06-plugin-warm-reopen-optimization-plan.md)：补充 `plugin-prepare-show-*` trace 口径说明及端到端含数据就绪时的 `warm_reopen_ms` 目标口径备注。
- **验证**：`pnpm run typecheck` + `node --experimental-transform-types --test electron/plugins/plugin-window-manager.test.mjs`。

### Task 5：升级 `webtools-clipboard` 两段同步并接入 `onPrepareShow`
- **依赖**：Task 1–4
- **说明**：需解决 `webtools-clipboard` 依赖本地新版 SDK 的方式——开发验收期通过 `npm pack` 生成本地 SDK `.tgz` 或临时 `file:` 指向以接入新增 `onPrepareShow`（如后续准备发版可同步发布 `webtools-plugin-sdk@1.18.0`）。
- **改动文件（`D:\SystemDefault\Desktop\PluginPlacementArea\webtools-clipboard`）**：
  - `web/src/sync-controller.ts` & `tests/clipboard-sync-controller.test.mjs`：
    - `syncHistory(options?: { deferImages?: boolean })`：当 `deferImages === true` 时，图片条目仍按顺序入库并推高 `lastSyncedSeq`（记录 `degraded: true` 标记占位或保存缩略提示，随后由既有 `scheduleImageHydration` 异步读取原图落盘），保证文本/文件/最新图片条目元信息在 `~5–15 ms` 内瞬间就绪，`onPrepareShow` 绝不被大图 I/O 拖进 `180 ms` 超时。
  - `web/src/App.vue` & `web/src/components/FloatingClipboardView.vue`：
    - 在 `onMounted` `await conn.ready` **之前** 同步注册 `conn.lifecycle.onPrepareShow(...)`：执行重置滚动条、`selectedId` 归位首条（若未手动改选）、重置焦点到 `#cb-search-input`，并 `await syncHostClipboardHistory({ deferImages: true })` → `await nextTick()`。
    - 严禁重新引入「正在同步剪贴板历史...」空白阻塞遮罩；同时在 `onEnter` / `onShow` 中保留对已触发 `onPrepareShow` 的去重窗口，避免同一次唤醒跑两遍重复拉取。
    - 保留已有全部后台实时监听与悬浮窗同步行为。
- **验证**：`pnpm run typecheck && pnpm test && pnpm run build && pnpm run validate` 全部通过，打包生成新版 `webtools-clipboard-2.0.5.wtplugin`（不覆盖旧 `.wtplugin`）。

### Task 6：全量验证、双口径 CDP 实机压测与再打包
- **依赖**：Task 1–5 全部完成
- **执行项**：
  1. SDK 仓全量测试通过；
  2. `webtools-rs` 运行 `pnpm run toolchain:check && pnpm run typecheck && pnpm test && pnpm run build`、`cargo test --workspace` 全绿；
  3. 用隔离打包脚本跑一遍端到端（Named Pipe + CDP）：
     - 验证在暖池隐藏期往 Pipe 模拟写入新剪贴板条目 `4`（原本插件不知情）；
     - 唤醒剪贴板窗口后，在 **`presented` 到达后 0 ms 的首个 CDP snapshot** 中直接断言：
       - **第 1 行就是 `4`**（而不是先看见 `1、2、3` 等一会才变成 `4、1、2、3`）；
       - `hasSyncOverlay === false`（无任何「正在同步...」空白遮罩）；
       - `activeElement.id === 'cb-search-input'`；
     - 统计新 `warm_reopen_ms`（拆出 `sha_ms` / `auth_ms` / `prepare_show_ms` / `present_call_ms`）并汇报真实 P50/P90；
  4. 更新 [docs/phase4-manual-acceptance.md](file:///D:/SystemDefault/Desktop/webtools-rs/docs/phase4-manual-acceptance.md)，并走 `pnpm run package:win` 生成安装包（不自动 `git push`）。

---

## 4. 整体验证判据

| 层次 | 验收命令 / 场景 | 过关判据 |
| --- | --- | --- |
| SDK 契约 | `D:\SystemDefault\Desktop\webtools-plugin\declarative-v1` `npm test` | 全部通过，且不影响老宿主/老 Preload 兼容性测试 |
| 工具链一致性 | `pnpm run toolchain:check` | 退出码 0（`V3_CAPABILITIES` 仍保持 26 项零膨胀） |
| 宿主静态与单测 | `pnpm run typecheck && pnpm test && pnpm run build` + `cargo test --workspace` | 全部 0 失败 |
| 剪贴板插件 | `pnpm run typecheck && pnpm test && pnpm run build && pnpm run validate` | 全部通过 |
| 隔离端到端实测 | 隐藏期新增剪贴板条目 `4` → 唤醒剪贴板 `0ms` 首帧快照 | 第一帧即包含 `4`、首条选中、无遮罩、总耗时 `< 40 ms`、`win/webview/bridge` 为 `0/0/0` |
| 兜底安全边界 | Mock 插件 `onPrepareShow` 挂死 5s / 隐藏期调用权限 / 半途 Esc 或升级 | `180 ms` 准时超时放行不假死；隐藏期依然全能力拒绝；半途关闭不再呈窗 |

---

## 5. 回滚策略

1. **三仓各自独立、职责解耦**：
   - 若仅剪贴板侧发现体验回退，只需安装旧 `.wtplugin` 即可恢复原行为；
   - 若宿主侧出现呈窗延迟风险，`PluginWindowManager` 与 `WebPluginRuntime` 仅围绕 `prepareForShow()` 单一耦合点，单次 `git revert` 即可恢复原零等待呈窗，同时 SDK `onPrepareShow` 在无宿主下发事件时自动退化为无害 no-op（不影响已安装插件启动）。
2. **协议兼容性**：新增 `lifecycle.prepareShow` 事件与 `lifecycle.prepareSubscribe` / `prepareComplete` 方法均为可选扩展；未调用 `onPrepareShow` 的全部既有插件走原热路径，零性能损失。
