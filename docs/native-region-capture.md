# NativeHost 区域截图 · Phase 0A-1 / 0A-2

## 调用范围（Phase 0A-2 已接入 SDK 1.20.0）

Electron 主进程通过 `createElectronPluginHost(...).regionCapture` 持有原生区域截图服务，并在 Phase 0A-2 中通过 `webtools-plugin-sdk@1.20.0` 受控暴露给 Manifest v3 Node Runtime 插件（`system.captureRegion` 与 `system.releaseCapture`，复用既有 `system.screen.capture` 权限）：

- **纯 Web Runtime 边界**：纯 Web 插件无本地文件读取路径，调用 `system.captureRegion` 返回 `NOT_AVAILABLE`；仅 Manifest v3 `runtime.kind === 'node'` 的 Web 窗口（带 Node Preload）与 Node Command 可调用。
- **来源与手势约束**：MCP、定时任务及重定向链路（`redirectDepth >= 1`）严禁触发区域截图；区域截图只消费原始前台手势/主动命令激活，绝不消费或链式复用 `CaptureFollowUpGrant`。
- **限定用途后续授权与不可逆取消终态（`CaptureFollowUpGrant`）**：仅当可信用户主动触发的 Node Command 在有效预算内完成可信 V2 序列（`INTERACTION_STARTED → SELECTION_CONFIRMED → CAPTURE_COMPLETED` + 有效 PNG）后，宿主在主进程私有内存签发五元组绑定（`pluginId / featureId / runtimeGeneration / captureId / invocationId`）的后续授权；取消、超时、撤权均为不可逆终态，任何矛盾或迟到 `captured` 均回收临时文件并拒绝签发授权，绝不凭空补发 25s 续命。状态机严格限定 `GrantActive -> Consumed`（`clipboard.write`）或 `GrantActive -> TryingRedirect -> Consumed / FallbackClipboardOnly / Revoked`（`host.redirect`，仅宿主不可伪造内部 Symbol 标记的前置业务拒绝允许回退一次复制兜底）。
- **统一绝对截止时间、非阻塞挂起与 `v2` IPC 延期**：普通非截图命令维持 30s；交互前准备与延期协商不无条件暂停普通计算计时，收到原生 `INTERACTION_STARTED` 后由 `ExecutionBudget` 暂停普通计算计时并受 `210s` 硬墙钟、`165s` 交互护栏、`25s` 后置计算与 `6s` 清理预留约束，所有边界均主动比对单调时钟绝对截止时间；Rust IPC 保留 `v1` 兼容并协商 `feature-invoke-interactive-defer-v2` / `feature-invoke-defer-v2`（`remainingBudgetMs` `1..=210_000`，锚定最初发送 `started_at + 210s` 并回传 `grantedRemainingMs` 供 Electron 向下钳制），配合 `pending_feature_invokes` 与 `slint-launcher` 非阻塞挂起，等待期间照常处理排队命令与入站请求；协商失败显式拒收不吞错。
- **跨独立命令共享防抖限流（`RegionCaptureRateLimiter`）**：宿主进程内按稳定身份（`pluginId + featureId`）共享 150ms 防抖与 45 次/60s 滚动限流（权限、来源与真实手势校验全部通过后原子检查与占位），每次调用的手势、后续授权、执行预算与资源归属保持独立。
- **受控资源归属与失败保留重试（`CaptureResourceRegistry`）**：内部 `release()` 留在宿主主进程，绝不序列化给插件；严格区分调用方失权与物理文件删除（仅成功或确认 `ENOENT` 移除记录），同一记录并发释放共享单次 Promise，对 `EBUSY/EPERM` 等可恢复错误有限退避重试，失败后保留待清理记录供命令退出、崩溃、窗口关闭、撤权、卸载与宿主退出有界重试（不误报成功，不记录敏感路径）。

## 宿主内部调用与 V2 控制帧协议

1. 调用 `capture({ hideWindow, signal, interactionBudgetMs, onInteractionStarted, onSelectionConfirmed, onCancelled })`。Web 窗口调用仅允许隐藏调用者所属插件窗口，Node Command 不隐藏任何窗口；服务保留原可见性与焦点，成功、取消和异常后恢复。并行请求返回 `CAPTURE_BUSY`（能力层映射 `LIMIT_EXCEEDED`）。
2. 复用 NativeHost 可执行文件的独立运行模式 `--capture-region`。stdin 兼容 `WT_REGION_V1\n` 与 `WT_REGION_V2:<budgetMs>\n`（`1000..=165000`）；stdout 仅传输纯净 PNG 字节流；stderr 独立传输结构化控制帧 `WT_REGION_EVT_V2:INTERACTION_STARTED` / `SELECTION_CONFIRMED`（早于 PNG 编码立即 flush，用于启动 25s 后置计算计时）/ `CAPTURE_COMPLETED` / `CANCELLED`。
3. Windows 下使用会话级互斥、Per-Monitor DPI v2 和虚拟桌面物理像素。冻结一帧至内存，左键拖动并松开确认，Esc、右键、切换应用、显示配置改变或到达交互上限时取消。整个虚拟桌面上限 64 MP，选区单边上限 16384，编码后上限 20 MiB。
4. 选区 PNG 由主进程独占创建在用户数据目录的 `temp/captures/region-<uuid>.png`。结果经 SDK 严格校验后返回 `{ status: 'captured', captureId, filePath, width, height }` 或 `{ status: 'cancelled' }`。正常消费后立即释放，30 分钟启动清扫兜底。

## Phase 0A-2-R2 边界处理

- 截图结果由拿到交付结果的路径负责清理。若取消先使交付失败，宿主继续观察底层 Promise，回收已经就绪或稍后返回的 PNG。撤权、异常和取消均不能签发后续授权。
- Electron 在向 Rust 申请延期前记录本地单调时刻，以 `min(原截止, 请求发出时刻 + grantedRemainingMs)` 更新硬截止。保守扣除整个往返时间，跨进程只传递相对时长。重新计算交互余量后再启动截图。
- 交互取消先检查硬截止和交互截止，到期即超时，普通计算预算归零。只有在截止前取消才恢复原剩余计算时间。

## Phase 0A-3 通用内置功能重定向与后续授权裁决

- 宿主已将原内联于 `electron/main.ts` 的 `redirectFeature` 抽离为生产服务 `electron/services/feature-redirect.ts`（`createFeatureRedirectHandler`），由 `main.ts` 与测试共用。
- 目标解析经可信 `FeatureRegistry.resolve` 按 `feature.sourceKind` 与 `resolvedEntry` 分发，仅对已注册支持的内置处理器放行（当前为 `key === 'translation'`，对应 `{ pluginId: 'webtools.translation', featureId: 'translate-text' }`），未知内置项明确前置拒绝，绝不依据来源插件 ID/命令名/标题硬编码放行。
- 内置翻译在分发前复核 `builtinTranslationLifecycle.isEnabled()`、窗口就绪状态、文本非空白、`<= 20,000` UTF-16 与 `<= 32,768` UTF-8（绝不走 `launcher-input` 300 字符上限，拒绝 `files`/`directories`），通过既有 `openTranslation2Window` 复用/恢复最小化窗口、取消旧翻译并推送 `translation2:opened`。
- 普通 `runtime-v3` 重定向启用 `strictContext: true`（不因目标同时接受 `none` 而静默清空不匹配上下文）并校验 `activate()` 返回值（`cancelled` 视作未完成）。
- `WebHostCapabilities` 在 `host.redirect` 严格分层（Phase 0A-3-R1 已移除 `BridgeWireError` 旁路）：无论底层抛出普通 `Error` 还是 SDK `BridgeWireError`，均统一先按最高优先级控制状态（超时/取消/撤权）与宿主私有不可伪造 Symbol `isPreDispatchRedirectRejection` 裁决；仅明确打标的分发前拒绝才允许 `CaptureFollowUpGrant` 退回 `FallbackClipboardOnly`（映射对外 `NOT_AVAILABLE` / `LIMIT_EXCEEDED` / `CONTEXT_NOT_ACCEPTED`，且绝不透传私有 Symbol）；跨越分发边界后（即便抛出 `BridgeWireError('NOT_AVAILABLE' | 'LIMIT_EXCEEDED' | 'CONTEXT_NOT_ACCEPTED')`）、触发 `redirect` 限流或宿主未提供 `redirectFeature` 服务时，一律撤销后续授权并对外归一化为不可回退错误（如 `INTERNAL_ERROR`），确保插件端连自动复制请求都不发出。

## 验证

- `node --experimental-transform-types --test electron/services/feature-redirect.test.mjs` 验证内置翻译冷启动/复用/恢复/>300 字符/无文本打开、禁用含滞后回退、分发后普通 Error 与 SDK `BridgeWireError` 同名回退码（`NOT_AVAILABLE`/`LIMIT_EXCEEDED`/`CONTEXT_NOT_ACCEPTED`）在 Node 贯穿真实 `deliverTranslateResult` 与 Web Bridge 路径下均转为 `INTERNAL_ERROR`（0 次复制请求、0 次写入、授权撤销）、限流与缺分发服务防护、未知内置项、v3 严格上下文与 `cancelled` 处理。
- `node --experimental-transform-types --test --test-name-pattern R2 electron/plugins/execution-budget.test.mjs electron/plugins/r1-02-cancel-terminal.test.mjs electron/services/interactive-invoke-defer.test.mjs` 验证同一轮取消与交付、延期回包延迟、取消截止边界及宿主超时结果。

- `cargo test --locked -p slint-launcher region_capture` 验证物理坐标、跨负原点反向拖动、像素和 PNG、资源边界、互斥、取消及 V2 请求头解析。
- `cargo test --locked -p webtools-ipc --test interactive_invoke_defer` 验证 `v1`/`v2` 协商、>180s 剩余预算核准、非阻塞并发出站、重复/错配拒绝、取消与迟到 ACK 丢弃。
- `cargo build --locked -p webtools-ipc --example interactive_defer_peer && node --experimental-transform-types --test electron/services/r1-01-real-pipe-defer.test.mjs` 验证真实 Rust `HostSession` + Windows Named Pipe + 生产 `NativeManagerClient` 跨越 35.5s 不断管、等待期独立入站与 Launcher 排队操作提前完成、后续请求、取消与优雅关闭。
- `node --experimental-transform-types --test electron/services/native-region-capture.test.mjs electron/services/interactive-invoke-defer.test.mjs electron/plugins/r1-02-cancel-terminal.test.mjs electron/plugins/region-capture-rate-limiter.test.mjs electron/plugins/region-capture-integration.test.mjs electron/plugins/plugin-command-entry.test.mjs electron/plugins/capture-follow-up-grant.test.mjs electron/plugins/execution-budget.test.mjs electron/plugins/capture-resource-registry.test.mjs` 验证取消不可逆终态、删除失败退避重试与保留清理、跨独立命令共享防抖限流、主动截止时间检查、21 项授权矩阵与 7 种命名空间组合。
- 在真实桌面窗口中仍需人工实机验证混合 100%/150% DPI 双屏、竖屏、负坐标跨屏拖动、快速重复热键、Esc 和切走应用，以及窗口恢复实际焦点。
