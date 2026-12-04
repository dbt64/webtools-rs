# WebTools 缺陷修复与能力补齐实施计划

> **唯一输入依据**：[webtools-vs-utools-gap.md](file:///D:/SystemDefault/Desktop/webtools-rs/docs/webtools-vs-utools-gap.md)
> **源码基线**：
> - `webtools-rs`（Phase 3.5 完成态，基线 `3c21542` + Phase 0–3.5 变更；当前验收基线：Rust `216 passed / 0 failed / 22 ignored`，Electron `tests 712 / pass 712 / fail 0`，`pnpm run typecheck` 0 错）
> - `webtools-plugin`（Manifest v3 SDK `1.17.0`，基线 `57f46f1` + Phase 0–3.1 变更）
>
> **工作边界**：本计划仅排阶段、依赖、任务卡与可执行验收门槛，不包含任何时间估算，不引入输入文档之外的顺手改动。

---

## 1. 范围声明

### 1.1 纳入主计划执行的项（23 项文档条目 → 24 张任务卡）

| 来源分组 | 编号列表 | 数量 | 说明 |
| --- | --- | --- | --- |
| 附录 A：类型与契约（D 类） | `D1`, `D2`, `D3` | 3 | SDK 类型声明补齐与深冻结，作为所有插件端类型变更的前置基线 |
| 附录 A：边界校验与协商（B/C 类前置） | `B3`, `C2` | 2 | 插件 ID 校验正则对齐与跨进程能力协商复位，归入阶段 1 与契约同步收敛 |
| 附录 A：运行时崩溃与并发安全（A/B 类） | `A1`, `A2`, `A3`, `A4`, `A5`, `B1`, `B2`, `B4` | 8 | 崩溃、安全配额、卡键、订阅竞态、脏窗口上下文、粘贴并发、手势门控与边界校验修复 |
| 附录 A：开发态与窗口行为（C 类） | `C1`, `C3` | 2 | 开发态 `windowFilter` 投影与隐藏主窗激活复用逻辑修复 |
| 第 5.1 节：建议“补”的本地能力缺口 | `缺口 #1`, `缺口 #2`, `缺口 #3a`, `缺口 #3b`, `缺口 #4`, `缺口 #5`, `缺口 #6`, `缺口 #7`, `缺口 #8` | 8 项（9 张卡） | 原文档 5.1 节“建议”列明确标记为 **补** 的全部 8 项本地插件能力缺口（其中 `缺口 #3` 按权限与风险边界拆为 `缺口 #3a` 与 `缺口 #3b` 两张独立任务卡） |

### 1.2 单独列为 Backlog 的项（6 项，不混入主计划默认交付）

以下 6 项均来自 `docs/webtools-vs-utools-gap.md` 第 5.1 节，但原文档“建议”列标记为 **替代方案 / 择机补**、**择机补**、**谨慎评估**、**按需补** 或 **不急补**。按范围控制要求将其单列为 Backlog 池，仅在出现明确插件需求并通过独立评审后按需拉起；为保证全量可追溯，每项仍在第 3.4 节配备完整标准任务卡与可执行验收标准：

| 编号 | 原文档建议标注 | 归入 Backlog 理由 |
| --- | --- | --- |
| `缺口 #9` | 替代方案 / 择机补 | 底层 `system.getPixelColor` 与 `system.captureScreen` 已可用，插件可先用全屏无边框悬浮窗自建；宿主统一遮罩按高频需求触发 |
| `缺口 #10` | 择机补 | 需突破 `MAX_RESULT_BYTES = 256` 并改造 Slint 原生搜索框列表渲染协议，改动面跨 Rust UI 与 IPC |
| `缺口 #11` | 谨慎评估 | 与 Manifest v3 静态可审计模型存在张力，需先评审“受限动态关键词表”方案后再启动实现 |
| `缺口 #12` | 按需补 | 低优先级，Web 插件侧当前可用 JS 文本检索替代 |
| `缺口 #13` | 不急补 | `system.getDisplays()` 已提供 `scaleFactor` 与 `bounds` 供自行换算，提示音可用 Web Audio 替代 |
| `缺口 #14` | 按需补 | 涉及录屏权限与独立代理/缓存安全隔离，等出现明确录屏或代理自动化插件需求后再拉起 |

### 1.3 明确排除的项（不设任务卡）

| 来源 | 排除项 | 排除理由 |
| --- | --- | --- |
| 第 5.2 节 | `E1` 插件市场与签名分发 | WebTools 当前为离线优先本地工具，无在线应用中心与签名基础设施 |
| 第 5.2 节 | `E2` 宿主与插件自动更新 | 离线本地阶段未建设远程发布与 `electron-updater` 通道 |
| 第 5.2 节 | `E3` 云端数据同步 | 离线定位下已有 `storage.backup.export/import` 本地备份方案 |
| 第 5.2 节 | `E4` 宿主多语言 i18n 与异常上报 | 当前界面为中文单语且隐私优先默认无遥测上报 |
| 第 2 节（总表） | `utools.getUser` / `openPayment` / 会员商业化 API | 离线工具明确排除账号体系、会员与支付 |
| 第 6 节（双方都无） | 跨插件 pub/sub、插件间依赖、自动迁移钩子、第三方插件 i18n API | uTools 与 WebTools 均不具备，非本次对照追赶范围 |

---

## 2. 阶段划分

各阶段严格按**契约依赖顺序**编排：先锁死 SDK 类型/协议契约并冻结 `.tgz`，再修补跨进程崩溃与安全边界缺陷，最后扩展 5.1 节高价值本地能力；Backlog 独立成池，不阻塞主计划交付。

### 阶段 1：契约、类型与协商基线对齐

- **目标**：消除 SDK 双份类型漂移、Node/Web 类型遗漏、浅冻结漏洞、`host.redirect` ID 正则不一致以及跨进程能力协商不复位问题，并完成一轮 SDK `.tgz` 冻结与宿主同步，为后续阶段提供稳定契约基线。
- **包含任务**：`D1`, `D2`, `D3`, `B3`, `C2`
- **进入条件（可验证）**：
  1. `webtools-rs` 根目录下 `cargo test -p webtools-ipc -p slint-launcher` 通过（`216 passed; 0 failed`）。
  2. `webtools-rs` 根目录下 `pnpm run typecheck` 与 `pnpm test` 通过（`712 pass / 0 fail`）。
  3. `webtools-plugin` 根目录下 `pnpm test` 通过（含 `test:types` 输出 `tsc typecheck passed`）。
- **退出条件（可验证）**：
  1. `D1`, `D2`, `D3`, `B3`, `C2` 各自任务卡验收全部通过。
  2. `webtools-plugin` 完成强顺序冻结链：`pnpm test` → `pnpm run toolchain:check` → `declarative-v1` 下 `pnpm pack` 产出最新 `.tgz` → `webtools-rs` 离线同步 `pnpm install --offline` 且 `pnpm run toolchain:check` 返回退出码 `0`。
  3. 阶段 1 四件套验收门槛（见第 6.1 节）全绿。

### 阶段 2：运行时崩溃、安全边界与开发/窗口行为修复

- **目标**：修复附录 A 剩余 10 项运行时缺陷（`sourceApp` 长度崩溃、开机 60 秒配额失效、键鼠部分失败卡键、剪贴板订阅竞态、过时窗口上下文残留、粘贴无串行化、退回搜索框缺手势门控、图片文件名空切片边界漏洞、开发态遗漏 `windowFilter`、隐藏主窗激活被子窗劫持）。
- **包含任务**：`A1`, `A2`, `A3`, `A4`, `A5`, `B1`, `B2`, `B4`, `C1`, `C3`
- **进入条件（可验证）**：
  1. 阶段 1 全部退出条件已满足。
  2. `git -C D:\SystemDefault\Desktop\webtools-rs status --porcelain` 与 `git -C D:\SystemDefault\Desktop\webtools-plugin status --porcelain` 工作区状态已确认，无冲突文件。
- **退出条件（可验证）**：
  1. `A1–A5`, `B1–B2`, `B4`, `C1`, `C3` 共 10 张任务卡验收全部通过。
  2. 因 `A4` 触及 `webtools-plugin/declarative-v1/web/bridge-client.mjs`，重新执行 SDK 冻结链并离线同步至 `webtools-rs`。
  3. 阶段 2 四件套验收门槛（见第 6.2 节）全绿，Rust 单测与 Electron 单测总数严格大于进入阶段 2 前的基线。

### 阶段 3：高价值本地插件能力补齐（5.1 节建议“补”项）

- **目标**：补齐 `docs/webtools-vs-utools-gap.md` 第 5.1 节标记为“补”的全部 8 项本地效率插件能力（`#1`–`#8`，其中 `#3` 拆为 `#3a` 与 `#3b` 共 9 张任务卡），将 `V3_CAPABILITIES` 从 23 项同步扩展至 26 项，对源码中已实现后端/底层的能力仅补齐缺失层级，并完成最终 SDK `.tgz` 冻结与双仓构建验证。
- **包含任务**：`缺口 #1`, `缺口 #2`, `缺口 #3a`, `缺口 #3b`, `缺口 #4`, `缺口 #5`, `缺口 #6`, `缺口 #7`, `缺口 #8`
- **进入条件（可验证）**：
  1. 阶段 2 全部退出条件已满足（`A1–A5` / `B1–B4` / `C1–C3` / `D1–D3` 15 项附录 A 缺陷全部清零）。
  2. 第 4 节“能力表变更清单”中的 3 项新增能力（`system.file.trash`、`system.file.icon`、`plugin.storage.secrets`）与 9 个同步文件清单已就绪（已在第 8 节标记为已决策）。
- **退出条件（可验证）**：
  1. `缺口 #1`、`缺口 #2`、`缺口 #3a`、`缺口 #3b`、`缺口 #4`–`缺口 #8` 共 9 张任务卡验收全部通过。
  2. `webtools-plugin` 执行完整冻结链并离线同步至 `webtools-rs`，`pnpm run toolchain:check` 输出 `26 v3 capabilities, and 28 UI label entries strictly agree` 且退出码 `0`。
  3. 阶段 3 四件套验收门槛（见第 6.3 节）全绿，含 `pnpm run build` 成功生成主进程、渲染进程与沙箱 preload 产物。

### Backlog 阶段（独立按需池，不混入主计划默认执行）

- **目标**：按需承接第 5.1 节标记为“替代方案 / 择机补”“择机补”“谨慎评估”“按需补”“不急补”的 6 项扩展能力。
- **包含任务**：`缺口 #9`, `缺口 #10`, `缺口 #11`, `缺口 #12`, `缺口 #13`, `缺口 #14`
- **进入条件（可验证）**：阶段 3 退出条件全部满足，且对应条目已具备具体插件消费场景与前置安全评审结论（尤其 `缺口 #11` 与 `缺口 #14`）。
- **退出条件（可验证）**：被拉起的单张任务卡满足其验收命令，且整仓四件套门槛保持全绿。

---

## 3. 任务卡

> 所有任务卡均严格采用 8 个固定字段；涉及双仓联动时，均注明仓库前缀 `webtools-plugin/` 或 `webtools-rs/`。

### 3.1 阶段 1 任务卡（契约、类型与协商基线）

#### 任务卡 D1

| 字段 | 内容 |
| --- | --- |
| 编号 | `D1` |
| 标题 | 在 `node.d.mts` 中为 `CommandInvocation.webtools.context` 补齐 `activeWindow()` 类型声明 |
| 影响面 | 附录 A `D1`：`webtools-plugin/declarative-v1/node.d.mts:17` 仅声明 `current()`，缺少运行时 `electron/plugins/plugin-command-entry.ts:65` 已暴露的 `activeWindow()`，导致 TypeScript Node 插件调用 `invocation.webtools.context.activeWindow()` 编译报错。 |
| 改动文件 | `webtools-plugin/declarative-v1/node.d.mts`（`CommandInvocation.webtools.context` 接口）；`webtools-plugin/declarative-v1/tests/public-api.typecheck.ts`（新增类型断言用例）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-plugin` 执行 `pnpm run test:types`；期望：退出码 `0`，输出 `tsc typecheck passed`，且新增用例中 `invocation.webtools.context.activeWindow()` 返回类型解析为 `Promise<WindowContextInfo \| null>` 无错误。 |
| 风险 | 若返回值类型与 `web/index.d.ts:60` 的 `WindowContextInfo \| null` 引用路径不一致，会导致 `node.d.mts` 与 `web/index.d.ts` 结构漂移。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-plugin checkout -- declarative-v1/node.d.mts declarative-v1/tests/public-api.typecheck.ts`。 |

#### 任务卡 D2

| 字段 | 内容 |
| --- | --- |
| 编号 | `D2` |
| 标题 | 在 `types.d.ts` 的 `PluginManifestV3.features` 中补齐 `windowFilter` 与 `mcpTool` 声明 |
| 影响面 | 附录 A `D2`：`webtools-plugin/declarative-v1/types.d.ts:105-112` 与 `runtime-v3/manifest-v3.d.mts:40,43` 不同步，缺失 `windowFilter` 与 `mcpTool` 字段，导致引用根包类型 `PluginManifestV3` 编写 Manifest 的插件作者无法通过类型检查。 |
| 改动文件 | `webtools-plugin/declarative-v1/types.d.ts`（`PluginManifestV3.features` 元素类型，直接复用 `import('./runtime-v3/manifest-v3.mjs').WindowFilterV3` 及 `PluginFeatureV3['mcpTool']`）；`webtools-plugin/declarative-v1/tests/manifest.typecheck.ts`（新增含 `windowFilter` 与 `mcpTool` 的 `PluginManifestV3` 类型断言）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-plugin` 执行 `pnpm run test:types`；期望：退出码 `0`，输出 `tsc typecheck passed`，且 `manifest.typecheck.ts` 对 `PluginManifestV3` 同时校验 `windowFilter` 与 `mcpTool` 通过。 |
| 风险 | 若手工拷贝结构而非引用 `manifest-v3.d.mts` 导出类型，后续再次修改字段时可能重新漂移。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-plugin checkout -- declarative-v1/types.d.ts declarative-v1/tests/manifest.typecheck.ts`。 |

#### 任务卡 D3

| 字段 | 内容 |
| --- | --- |
| 编号 | `D3` |
| 标题 | 对 `context.activeWindow()` 返回对象及其嵌套 `rect` 实施深冻结 |
| 影响面 | 附录 A `D3`：`webtools-plugin/declarative-v1/web/bridge-client.mjs:137` 对 `context.activeWindow` 仅做顶层 `Object.freeze({ ...result })`，嵌套 `rect` 对象仍可变，违反 SDK 不可变对象契约。 |
| 改动文件 | `webtools-plugin/declarative-v1/web/bridge-client.mjs`（`capability()` 中 `method === 'context.activeWindow'` 分支，冻结顶层及 `result.rect`）；`webtools-plugin/declarative-v1/tests/web-client.test.mjs`（新增嵌套 `rect` `Object.isFrozen` 与写入抛错断言）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-plugin` 执行 `node --experimental-transform-types --test declarative-v1/tests/web-client.test.mjs`；期望：退出码 `0`，新增断言确认 `Object.isFrozen(info) === true` 且 `Object.isFrozen(info.rect) === true`。 |
| 风险 | 若 `result.rect` 为 `undefined` 或 `null` 时未判空直接展开，会导致空值异常。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-plugin checkout -- declarative-v1/web/bridge-client.mjs declarative-v1/tests/web-client.test.mjs`。 |

#### 任务卡 B3

| 字段 | 内容 |
| --- | --- |
| 编号 | `B3` |
| 标题 | 将 `host.redirect` 的 `pluginId` 校验规则统一为 `validPluginId`（3–128 字符、禁止 `_`） |
| 影响面 | 附录 A `B3`：`webtools-plugin/declarative-v1/web/capability-methods.mjs:187` 使用 `/^[a-z0-9][a-z0-9._-]{0,63}$/u`，允许下划线 `_` 且截断 65–128 位合法插件 ID，与 `runtime/manifest-v1.mjs:9,12` 的 `validPluginId`（3–128、仅 `[a-z0-9.-]` 且禁原型污染键）双向不一致。 |
| 改动文件 | **前置动作（先改测试数据再改正则）**：先检索 `webtools-plugin/declarative-v1/tests/web-capabilities.test.mjs` 与 `webtools-plugin/declarative-v1/tests/web-client.test.mjs` 中全部 `pluginId` fixture，列出所有含 `_` 或长度 `< 3` 的既有测试数据并先改为合法 ID（非反向拒绝用例）；随后修改 `webtools-plugin/declarative-v1/web/capability-methods.mjs`（`validateCapabilityRequest()` 中 `method === 'host.redirect'` 分支，复用 `validPluginId` 校验规则），并在 `web-capabilities.test.mjs` 中新增拒绝含 `_` 与长度 `< 3`、放行 65–128 位合法 ID 的用例。 |
| 依赖 | 无 |
| 验收 | 1) 先在 `webtools-plugin` 检索 `declarative-v1/tests/web-capabilities.test.mjs` 与 `declarative-v1/tests/web-client.test.mjs` 中全部正向 `host.redirect` 用例的 `pluginId`，确认不含 `_` 且长度在 `3–128` 之间；2) 执行 `node --experimental-transform-types --test declarative-v1/tests/web-capabilities.test.mjs declarative-v1/tests/web-client.test.mjs`；期望：退出码 `0`，含 `_` 或长度 `< 3` 的 `pluginId` 抛 `INVALID_REQUEST`，长度为 80 的合法 `pluginId` 校验通过。 |
| 风险 | 若未先排查 `web-capabilities.test.mjs` 与 `web-client.test.mjs` 中的既有 `pluginId` fixture 直接收紧正则，会导致非预期的历史测试大面积失败。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-plugin checkout -- declarative-v1/web/capability-methods.mjs declarative-v1/tests/web-capabilities.test.mjs declarative-v1/tests/web-client.test.mjs`。 |

#### 任务卡 C2

| 字段 | 内容 |
| --- | --- |
| 编号 | `C2` |
| 标题 | 重复收到 `plugin-host-capabilities-negotiate-v1` 时按本次能力集显式赋值 `active_window_negotiated` |
| 影响面 | 附录 A `C2`：`crates/webtools-ipc/src/session.rs:1381-1383` 仅在本次请求包含 `active-window-context-v1` 时置 `true`，未包含时不复位为 `false`，导致同一会话重新协商降级时残留旧状态。 |
| 改动文件 | `webtools-rs/crates/webtools-ipc/src/session.rs`（`plugin-host-capabilities-negotiate-v1` 处理分支改为 `self.active_window_negotiated = has_active_window;` 及同模块单测）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `cargo test -p webtools-ipc`；期望：退出码 `0`，单测总数从 `109 passed` 增至 `≥110 passed`、`0 failed`，新增单测覆盖“先带 `active-window-context-v1` 协商再不带该项重协商后 `active_window_negotiated == false`”。 |
| 风险 | 若存在并发重连时未带完整能力列表的旧客户端二次握手，降级后将不再收到 `activeWindow` 扩展字段（符合协商语义）。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- crates/webtools-ipc/src/session.rs`。 |

---

### 3.2 阶段 2 任务卡（安全、并发与稳定性修复）

#### 任务卡 A1

| 字段 | 内容 |
| --- | --- |
| 编号 | `A1` |
| 标题 | 三端统一 `sourceApp` 长度约束为 UTF-8 ≤256 字节并在采集端安全截断 |
| 影响面 | 附录 A `A1`：`clipboard_history.rs:167,195,241,503-524` 经 `current_foreground_process_name()` 写入进程名；Electron `native-manager-commands.ts:88` 校验 UTF-16 `length <= 128`，而 SDK `protocol.mjs:141` 校验 UTF-8 `<= 256B`，导致 ≥86 汉字的进程名通过 Electron 校验后在 `encodeMessage` 抛错并触发 `WebPluginBridge.fatal` 关闭插件窗口。 |
| 改动文件 | `webtools-rs/prototype/slint-launcher/src/clipboard_history.rs`（`current_foreground_process_name()` 增加 UTF-8 字符边界安全截断 ≤256B）；`webtools-rs/electron/services/native-manager-commands.ts`（`parseClipboardHistoryEntry()` 第 88 行改为校验 `Buffer.byteLength(value.sourceApp, 'utf8') <= 256` 并对超长值降级丢弃/截断而非透传）；`webtools-rs/electron/services/native-manager-commands.test.mjs`（新增 90 汉字 `sourceApp` 边界用例）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `cargo test -p slint-launcher clipboard_history` 与 `node --experimental-transform-types --test electron/services/native-manager-commands.test.mjs electron/plugins/web-plugin-bridge.test.mjs`；期望：均退出码 `0`，90 个中文字符（270 字节 UTF-8）在 Rust 端被截断至 ≤256B 合法 UTF-8，且 Electron 端拒绝未截断的 270B `sourceApp` 不再触发 `WebPluginBridge.fatal`。 |
| 风险 | 截断时若直接按字节切片未对齐 UTF-8 字符边界会触发 Rust panic，必须使用 `char_indices()` 按字符边界截断。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- prototype/slint-launcher/src/clipboard_history.rs electron/services/native-manager-commands.ts electron/services/native-manager-commands.test.mjs`。 |

#### 任务卡 A2

| 字段 | 内容 |
| --- | --- |
| 编号 | `A2` |
| 标题 | 修复 `TextThroughputBudget::try_consume` 在系统开机 60 秒内 `checked_sub` 返回 `None` 导致配额清空的漏洞 |
| 影响面 | 附录 A `A2`：`prototype/slint-launcher/src/input_sim.rs:42-53` 在 Windows 开机后 60 秒内 `now.checked_sub(Duration::from_secs(60))` 返回 `None`，`.unwrap_or(now)` 使 `cutoff == now` 立即清零历史记录，令 `type_text` 60 秒 12,000 字符配额完全失效。 |
| 改动文件 | `webtools-rs/prototype/slint-launcher/src/input_sim.rs`（`TextThroughputBudget::try_consume()`：仅在 `if let Some(cutoff) = now.checked_sub(...)` 时按 `cutoff` 清理过期条目，返回 `None` 时保留全部条目；补充边界单测验证窗口不足 60 秒时不清空计数）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `cargo test -p slint-launcher input_sim`；期望：退出码 `0`，新增单测通过，且连续写入超过 `TYPE_TEXT_WINDOW_MAX_CHARS` 时即使 `now.checked_sub(60s)` 不可用仍返回 `false`。 |
| 风险 | 单测中无法直接构造早于开机 60 秒的 `Instant::now()`，需将时间差/窗口比较提取为纯函数或允许注入起始时间基准以便确定性测试。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- prototype/slint-launcher/src/input_sim.rs`。 |

#### 任务卡 A3

| 字段 | 内容 |
| --- | --- |
| 编号 | `A3` |
| 标题 | `keyboard_tap` 调 `SendInput` 部分成功时补发已按下修饰键与主键的 `KEYEVENTF_KEYUP` |
| 影响面 | 附录 A `A3`：`prototype/slint-launcher/src/input_sim.rs:166-184,206-219` 在 `0 < sent < inputs.len()` 时直接返回 `Err`，已按下的 `Ctrl`/`Alt`/`Shift`/`Win` 修饰键未释放，造成系统级卡键。 |
| 改动文件 | `webtools-rs/prototype/slint-launcher/src/input_sim.rs`（拆分 `send_inputs_with_count` 返回已发送条数；在 `keyboard_tap()` 检测到 `sent < inputs.len()` 时提取 `inputs[..sent]` 中尚未配对抬起的按下键，逆序构造 `KEYEVENTF_KEYUP` 列表补发；新增纯逻辑单测验证部分发送时的补发序列）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `cargo test -p slint-launcher input_sim`；期望：退出码 `0`，新增纯逻辑单测验证对 `[Ctrl↓, Shift↓, A↓, A↑, Shift↑, Ctrl↑]` 在 `sent = 1, 2, 3, 4, 5` 五种部分失败截断点下生成的补偿抬起序列精确匹配未抬起按键集合。 |
| 风险 | 若补偿 `SendInput` 调用本身也受 UIPI 拒绝，仍须保留原始错误返回并记录告警日志，避免死循环重试。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- prototype/slint-launcher/src/input_sim.rs`。 |

#### 任务卡 A4

| 字段 | 内容 |
| --- | --- |
| 编号 | `A4` |
| 标题 | 修复剪贴板订阅三端状态机的并发首订竞态与 SDK 失败吞错失步 |
| 影响面 | 附录 A `A4`：`electron/main.ts:195-205` 在订阅者 A 的 `syncNativeClipboardSubscription(true)` 未落定前，订阅者 B 看到 `wasEmpty = false` 直接假成功返回；若 A 失败则 B 永远收不到事件。同时 `webtools-plugin/declarative-v1/web/bridge-client.mjs:44-58` 的 `.catch` 吞掉退订/订阅错误，导致 `clipboardSubscribed` 与宿主状态脱节。 |
| 改动文件 | `webtools-rs/electron/main.ts`（将 `subscribeClipboardHistory` / `unsubscribeClipboardHistory` 抽离为可单测状态机模块或在 `electron/services/` 新增/复用到既有模块，共享 `inFlightSubscribePromise` 串行化状态迁移，A 失败时 B 同样收到拒绝或重尝试，并在退订时等待在途订阅完成）；`webtools-rs/electron/plugins/web-plugin-runtime.ts`（确保运行时订阅/退订生命周期与主进程状态机一致）；`webtools-plugin/declarative-v1/web/bridge-client.mjs`（`syncClipboardSubscription()` 失败后保持 `clipboardSubscribed` 真实态并在下一次订阅/状态变化或微任务重试时重同步，不丢失重调度标志）；`webtools-plugin/declarative-v1/tests/web-client.test.mjs` 与 `webtools-rs` 对应单测。 |
| 依赖 | `D3`（同修改 `bridge-client.mjs`，顺序修改避免冲突） |
| 验收 | **硬约束**：`A4` 完成前不允许单独发布 `webtools-plugin` 的新 `.tgz`；`A4` 涉及三端，必须在同一次提交内完成宿主 + SDK + 运行时改动。验证命令：在 `webtools-plugin` 执行 `node --experimental-transform-types --test declarative-v1/tests/web-client.test.mjs` 且在 `webtools-rs` 执行对应剪贴板订阅状态机单测；期望：退出码 `0`，新增用例覆盖：① 并发首订 A/B 当底层订阅失败时 A、B 均失败且订阅表清空；② 首次订阅失败后再次调用 `onChange` 可重新发起 `clipboard.subscribe`；③ 订阅在途期间全部退订最终向原生侧发送 `enabled: false`。 |
| 风险 | 串行化锁若未在 `finally` 释放会导致后续所有剪贴板订阅永久挂起；若宿主与 SDK 分批发布 `.tgz` 会造成版本错配期间订阅状态失步。 |
| 回滚 | 分别执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- electron/main.ts electron/plugins/web-plugin-runtime.ts`（及新增单测）与 `git -C D:\SystemDefault\Desktop\webtools-plugin checkout -- declarative-v1/web/bridge-client.mjs declarative-v1/tests/web-client.test.mjs`。 |

#### 任务卡 A5

| 字段 | 内容 |
| --- | --- |
| 编号 | `A5` |
| 标题 | 唤起桌面或原窗口销毁时将 `last_active_window_slot` 清空为 `None` |
| 影响面 | 附录 A `A5`：`prototype/slint-launcher/src/app.rs:1357-1369` 与 `visual.rs:1488-1508` 中 `record_last_active_window` 仅写入 `Some(info)` 永不清空，原窗口关闭或用户从桌面唤起时仍返回过时的外部窗口信息。 |
| 改动文件 | `webtools-rs/prototype/slint-launcher/src/visual.rs`（修改 `record_last_active_window(hwnd)`：当目标无效/属于桌面壳层/不可解析时写入 `None`，并增加 `clear_last_active_window()` 与 `last_active_window_json()` 读前 `IsWindow` 有效性校验）；`webtools-rs/prototype/slint-launcher/src/app.rs`（第 1357–1369 行唤起入口在无有效外部窗口时显式调用清空）；同模块单测。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `cargo test -p slint-launcher visual`；期望：退出码 `0`，新增单测验证写入有效窗口信息后，传入无效句柄 `0` 或触发清除后 `last_active_window_json()` 返回 `None`。 |
| 风险 | 从 Electron Manager 自身点击唤起插件时（见 `plugin-window-manager.ts:832` 注释），需区分“自身/宿主窗口不覆盖”与“外部窗口已销毁/桌面唤起应清空”，避免误清刚记录的外部编辑器窗口。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- prototype/slint-launcher/src/visual.rs prototype/slint-launcher/src/app.rs`。 |

#### 任务卡 B1

| 字段 | 内容 |
| --- | --- |
| 编号 | `B1` |
| 标题 | 为 `PasteUnified` 的写剪贴板、切焦与发送 `Ctrl+V` 链路增加全局串行互斥锁 |
| 影响面 | 附录 A `B1`：`prototype/slint-launcher/src/app.rs:2635-2678` 每次收到 `PasteUnified` 直接 `thread::spawn` 并发执行 `paste_target.rs:109-165`，快速连点粘贴会导致剪贴板写入、窗口切焦与 `Ctrl+V` 互相交错覆盖。 |
| 改动文件 | `webtools-rs/prototype/slint-launcher/src/paste_target.rs`（新增静态全局 `Mutex<()>` 串行化 `activate_and_paste` 临界区，或在 `app.rs` 以单工作者有序队列替代无界 `thread::spawn`）；`webtools-rs/prototype/slint-launcher/src/app.rs`（`SurfaceRequest::PasteUnified` 调度点改为串行通道/加锁执行）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `cargo test -p slint-launcher paste_target`；期望：退出码 `0`，新增并发单测在多线程同时提交 2 次粘贴任务时断言临界区执行区间互不重叠（先完成第 1 次再进入第 2 次）。 |
| 风险 | 若使用单队列且对列无上限，恶意或异常高频调用可能堆积；需配合队列上限或丢弃/拒绝策略防止内存与延迟累积。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- prototype/slint-launcher/src/paste_target.rs prototype/slint-launcher/src/app.rs`。 |

#### 任务卡 B2

| 字段 | 内容 |
| --- | --- |
| 编号 | `B2` |
| 标题 | 为 `host.returnToLauncher` 补齐 `hasForegroundGesture()` 门控并经 `PluginWindowManager` 统一隐藏窗口 |
| 影响面 | 附录 A `B2`：`electron/plugins/web-host-capabilities.ts:430-435` 未校验 `hasForegroundGesture()`，后台插件可静默抢夺桌面焦点拉起搜索框；同时 `electron/main.ts:1241-1244` 直接调用 `target.hide()` 绕过了 `PluginWindowManager` 状态管理。 |
| 改动文件 | `webtools-rs/electron/plugins/web-host-capabilities.ts`（`case 'host.returnToLauncher'` 增加 `if (!this.deps.effects.hasForegroundGesture()) return fail('USER_CANCELLED')`）；`webtools-rs/electron/plugins/plugin-window-manager.ts`（提供受管窗口隐藏入口供 `returnToLauncher` 复用）；`webtools-rs/electron/main.ts`（第 1241–1244 行改为调用 `PluginWindowManager` 隐藏方法后再 `returnToNativeLauncher()`）；`webtools-rs/electron/plugins/web-host-capabilities.test.mjs`（新增无手势拒绝对断言）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs electron/plugins/plugin-window-manager.test.mjs`；期望：退出码 `0`，无前台手势调用 `host.returnToLauncher` 返回 `USER_CANCELLED`，有手势时通过 `PluginWindowManager` 正确更新窗口可见状态并触发回调。 |
| 风险 | 若有插件在非用户点击的异步回调（超过 5 秒手势窗口）中调用 `returnToLauncher()` 将被拒绝，符合安全边界。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- electron/plugins/web-host-capabilities.ts electron/plugins/plugin-window-manager.ts electron/main.ts electron/plugins/web-host-capabilities.test.mjs`。 |

#### 任务卡 B4

| 字段 | 内容 |
| --- | --- |
| 编号 | `B4` |
| 标题 | 修复 `clipboard_history.rs` 中 `is_safe_image_file_name(".png")` 对空数字前缀误判为 `true` 的漏洞 |
| 影响面 | 附录 A `B4`：`prototype/slint-launcher/src/clipboard_history.rs:430-435` 中 `stem.bytes().all(...)` 在 `stem` 为空切片（输入 `".png"`）时返回 `true`（虽 Electron `native-manager-commands.ts:135` 已拦截，但 Rust 侧单点防御存在漏洞）。 |
| 改动文件 | `webtools-rs/prototype/slint-launcher/src/clipboard_history.rs`（`is_safe_image_file_name()` 增加 `!stem.is_empty() && stem.len() <= 20` 校验并补充单测）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `cargo test -p slint-launcher clipboard_history`；期望：退出码 `0`，新增断言确认 `is_safe_image_file_name(".png") == false`、`is_safe_image_file_name("123.png") == true`、`is_safe_image_file_name("../1.png") == false`。 |
| 风险 | 极低，与 Electron 侧 `/^\d{1,20}\.png$/` 规则完全对齐。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- prototype/slint-launcher/src/clipboard_history.rs`。 |

#### 任务卡 C1

| 字段 | 内容 |
| --- | --- |
| 编号 | `C1` |
| 标题 | 在 `PluginDevelopment.nativeProjection()` 中透传 `windowFilter` 字段并补齐非 `node-command` 投影核验 |
| 影响面 | 附录 A `C1`：`electron/plugins/plugin-development.ts:105-118` 中 `nativeProjection()` 仅投影 `node-command` 且遗漏 `windowFilter` 字段，导致开发者在 `pnpm dev` 开发态调试依赖窗口过滤（`windowFilter`）或 Web 窗口 Feature 时，原生搜索框无法复现安装态行为。 |
| 改动文件 | `webtools-rs/electron/plugins/plugin-development.ts`（`nativeProjection()` 按与生产投影一致的规则补齐 `windowFilter` 透传，并按 `runtime.kind` 正确投影 `web-bundle` 与 `node-command` Feature）；`webtools-rs/electron/plugins/plugin-development.test.mjs`（新增 `windowFilter` 与 `web` 开发态投影单测）。 |
| 依赖 | `D2`（确保 Manifest v3 `windowFilter` 类型一致） |
| 验收 | 在 `webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/plugin-development.test.mjs`；期望：退出码 `0`，新增单测确认开发态投影输出对象包含原 Manifest 声明的 `windowFilter` 字段，且 `web-bundle` Feature 不再被无条件丢弃返回 `null`。 |
| 风险 | 开发态扩展投影后需确保 `parseFeatureProjectionV2` 字段白名单与 Rust 端反序列化 schema 完全匹配。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- electron/plugins/plugin-development.ts electron/plugins/plugin-development.test.mjs`。 |

#### 任务卡 C3

| 字段 | 内容 |
| --- | --- |
| 编号 | `C3` |
| 标题 | 修复标准主窗隐藏且存在 `detachedChild` 时再次激活主 Feature 优先弹出子窗而非主窗的逻辑 |
| 影响面 | 附录 A `C3`：`electron/plugins/plugin-window-manager.ts:841-846`（文档附录 A 标注原行号 `847-852`，见第 7 节待确认）在 `entry.window` 隐藏且存在 `detachedChild` 时强行前置 `detachedChild`，导致用户再次激活主 Feature 无法唤回主窗口。 |
| 改动文件 | `webtools-rs/electron/plugins/plugin-window-manager.ts`（激活已就绪主 Feature 分支改为始终展示并聚焦 `entry.window`，不再以 `detachedChild` 劫持主窗激活）；`webtools-rs/electron/plugins/plugin-window-manager.test.mjs`（新增“主窗隐藏 + 存在 `detachedChild` 时再次激活主 Feature 唤出主窗”单测）。 |
| 依赖 | 无 |
| 验收 | 在 `webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/plugin-window-manager.test.mjs`；期望：退出码 `0`，新增单测验证主窗隐藏且 `detachedChild` 存活时，重新激活主 Feature 调用的是主窗 `presentWindow`/`focus` 而非 `detachedChild`。 |
| 风险 | 若旧插件依赖“在主窗隐藏后重新按主快捷键仅唤出悬浮子窗”的隐式行为，此修复后需改用声明式 `windowStyle: 'floating'` 或子窗显式管理（剪贴板 2.0.0 已切为 `floatingDirect`，不受影响）。 |
| 回滚 | 执行 `git -C D:\SystemDefault\Desktop\webtools-rs checkout -- electron/plugins/plugin-window-manager.ts electron/plugins/plugin-window-manager.test.mjs`。 |

---

### 3.3 阶段 3 任务卡（5.1 节建议“补”的能力缺口 #1–#8）

#### 任务卡 缺口 #1

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #1` |
| 标题 | 补齐 `external.open` 的 SDK 浏览器端命名空间与宿主 Preload/Runtime 参数接线 |
| 影响面 | 第 5.1 节 `#1`：`capability-methods.mjs:4,233-238` 协议校验与 `web-host-capabilities.ts:515-522`、`electron-plugin-host.ts:171` 后端已实现，但 `bridge-client.mjs`、`web/index.d.ts`、`web-plugin-runtime.ts`、`web-plugin-preload-registration.ts`、`web-plugin-preload-client.ts` 未接出 `external` 命名空间，导致 Web 插件无法按类型安全方式调用 `external.open(url)`（当前下游剪贴板插件 `webtools-clipboard/web/src/App.vue:609` 只能使用临时类型断言绕行）。 |
| 改动文件 | **仅补缺失接线层（不重写已有协议校验与后端）**：`webtools-plugin/declarative-v1/web/bridge-client.mjs`（`capability()` 返回 `undefined` 列表加入 `'external.open'`，`publicClient` 按 `namespaces.includes('external')` 挂出 `external: Object.freeze({ open: (url, options) => capability('external.open', { url }, options) })`）；`webtools-plugin/declarative-v1/web/index.d.ts`（`WebToolsConnection` 新增 `readonly external?: { open(url: string, options?: WebToolsCallOptions): Promise<void> }`）；`webtools-rs/electron/plugins/web-plugin-runtime.ts`（`additionalArguments` 按 `authority.isCurrent('external.open')` 传入 `'--webtools-plugin-external'`）；`webtools-rs/electron/plugins/web-plugin-preload-registration.ts`（解析 `'--webtools-plugin-external'` 推入 `capabilityNamespaces`）；`webtools-rs/electron/plugins/web-plugin-preload-client.ts`（`capabilityNamespaces` 联合类型与白名单过滤加入 `'external'`）；配套更新 `web-client.test.mjs`、`web-public-api.typecheck.ts`、`web-plugin-preload-client.test.mjs`、`web-plugin-preload-registration.test.mjs`、`web-plugin-runtime.test.mjs`。 |
| 依赖 | `D1`, `D2`, `D3`, `A4`（先完成阶段 1/2 对 `bridge-client.mjs` 与类型文件的修改再接出命名空间） |
| 验收 | 1) `webtools-plugin` 执行 `pnpm test`（含 `web-public-api.typecheck.ts` 与 `web-client.test.mjs`），退出码 `0`；2) 冻结 `.tgz` 并同步至 `webtools-rs` 后执行 `node --experimental-transform-types --test electron/plugins/web-plugin-preload-client.test.mjs electron/plugins/web-plugin-preload-registration.test.mjs electron/plugins/web-plugin-runtime.test.mjs`，退出码 `0`，断言获授 `external.open` 权限的插件拿到 `conn.external.open`，未授权插件 `conn.external === undefined`；3) `pnpm run build` 成功构建沙箱 preload。 |
| 风险 | 忘记同步修改 `web-plugin-preload-registration.ts` 或忘记重跑 `scripts/build-sandbox-preload.mjs` 会导致运行时 `conn.external` 依旧为 `undefined`。 |
| 回滚 | 回退上述 5 个源码文件及测试文件并重新执行 `pnpm run build`。 |

#### 任务卡 缺口 #2

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #2` |
| 标题 | 复用 `system.file.select` 扩展 `mode: 'open' \| 'save'` 及保存对话框参数（`defaultPath` / `filters` / `title`） |
| 影响面 | 第 5.1 节 `#2`：对应 `utools.showSaveDialog` 与 `showOpenDialog` 过滤器能力；当前 `files.select` 仅支持 `{ kind, multiple }`，且无原生保存对话框 API，导出/截图/笔记插件无法让用户选择保存路径。 |
| 改动文件 | **权限决策：不新增能力，权限校验仍为 `system.file.select`；`save` 模式只返回用户选定的目标路径（`string \| null`），不写文件，实际写文件仍需 `storage.files.write`（或 Node 侧授权路径）。** 改动文件：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts`（扩展 `files.select` 支持 `mode?: 'open' \| 'save'`，其中 `open` 模式补齐可选 `filters`/`title`，`save` 模式支持 `defaultPath`/`filters`/`title` 且返回 `string \| null`）；`webtools-plugin/declarative-v1/web/bridge-client.mjs` & `web/index.d.ts`（更新 `files.select()` 重载/入参类型与返回值类型）；`webtools-rs/electron/plugins/electron-plugin-host.ts`（扩展 `choosePaths` 支持 `open` 模式传入 `title`/`filters`，并在 `mode === 'save'` 时经 `withHostDialog` 调用 `dialog.showSaveDialog` 仅返回 `filePath ?? null`，不执行任何磁盘写操作）；`webtools-rs/electron/plugins/web-host-capabilities.ts`（`case 'files.select'` 保持 `this.check(signal, 'system.file.select')` 与前台手势门控，按 `mode` 分发）；`webtools-rs/electron/plugins/web-plugin-preload-client.ts`（沿用 `'files.select'` 无超时豁免）；配套双仓单测。 |
| 依赖 | `缺口 #1`（共用 SDK 协议与 preload 变更节奏，顺序避免 `web-plugin-preload-client.ts` 冲突） |
| 验收 | `webtools-plugin` 执行 `node --experimental-transform-types --test declarative-v1/tests/web-capabilities.test.mjs declarative-v1/tests/web-client.test.mjs` 与 `pnpm run test:types`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs electron/plugins/web-plugin-preload-client.test.mjs`；期望：均退出码 `0`，`mode: 'save'` 取消返回 `null`、确认返回 `string` 且不写磁盘文件，非法 `filters`（含路径分隔符或超长扩展名）被 `INVALID_REQUEST` 拒绝，未授 `system.file.select` 返回 `PERMISSION_DENIED`。 |
| 风险 | 若误在 `save` 模式中执行文件创建或写入，将越权突破只选路径的权限边界；同时需校验 `defaultPath` 不含控制字符与非法穿越片段。 |
| 回滚 | 回退上述 SDK 与宿主改动文件，重新打包 `.tgz` 并同步。 |

#### 任务卡 缺口 #3a

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #3a`（同一 `缺口 #3` 拆成两个独立任务之一：`showItemInFolder`） |
| 标题 | 复用 `system.path.open` 补齐资源管理器定位选中文件 `files.showInFolder` |
| 影响面 | 第 5.1 节 `#3`（非破坏性部分）：对应 `utools.shellShowItemInFolder`；当前文件搜索、剪贴板文件项与下载管理插件无法在资源管理器中定位选中本地文件。**按权限与风险边界，`缺口 #3` 拆分为 `缺口 #3a`（定位，复用 `system.path.open`，无手势）与 `缺口 #3b`（回收站，新增 `system.file.trash`，强制手势）两张任务卡独立实施。** |
| 改动文件 | **不新增能力，复用现有 `system.path.open` 权限与本地路径安全校验（非破坏性，不加 `hasForegroundGesture()` 手势门控）**：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts`（新增 `files.showInFolder` 请求/结果校验，拒绝 UNC/ADS/`..`/控制字符）；`webtools-plugin/declarative-v1/web/bridge-client.mjs` & `web/index.d.ts`（在 `files` 命名空间暴露 `showInFolder(path, options?)`）；`webtools-rs/electron/plugins/electron-plugin-host.ts`（封装 `shell.showItemInFolder(path)`）；`webtools-rs/electron/plugins/web-host-capabilities.ts`（新增 `case 'files.showInFolder'`：仅校验 `system.path.open` + 路径合法性 + 速率限制，不要求手势）；配套双仓单测。 |
| 依赖 | `缺口 #2`（同在 `files` 命名空间与 `electron-plugin-host.ts` 变更） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs`；期望：退出码 `0`，覆盖 UNC 路径/`..`/控制字符返回 `INVALID_REQUEST`，未授 `system.path.open` 返回 `PERMISSION_DENIED`，合法本地路径在无手势情况下亦可在桩测试中准确调用 `showItemInFolder`。 |
| 风险 | 若未复用与 `files.openPath` 一致的本地路径白名单校验，可能允许通过 UNC 路径触发外部 SMB 探针。 |
| 回滚 | 回退上述 SDK 与宿主改动文件并同步 `.tgz`。 |

#### 任务卡 缺口 #3b

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #3b`（同一 `缺口 #3` 拆成两个独立任务之二：`shellTrashItem`） |
| 标题 | 新增 `system.file.trash` 能力并补齐移入回收站 `files.trash`（强制手势门控、禁止永久删除） |
| 影响面 | 第 5.1 节 `#3`（破坏性部分）：对应 `utools.shellTrashItem`；当前文件管理与清理类插件无法将本地文件安全移入系统回收站。**按权限与风险边界，`缺口 #3` 拆分为 `缺口 #3a` 与 `缺口 #3b` 独立实施，避免与非破坏性定位能力混用权限。** |
| 改动文件 | **新增能力 `system.file.trash`（同步第 4 节能力表 9 个文件；权限分组归入 `windows`「文件与窗口」）**：1) 能力表同步 9 文件见第 4 节（含 `manifest-v3.mjs`、`manifest-v3.d.mts`、`manifest.schema.v3.json`、`plugin-registry.ts`、`web-feature-authority.ts`、`src/shared/plugin-contracts.ts`、`src/shared/capability-labels.ts` 4 组常量、`src/features/plugins/PluginManagerView.vue` `permissionGroups` 渲染核验、`scripts/sync-plugin-toolchain.mjs` 断言）；2) 协议与接线：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts`、`bridge-client.mjs`、`web/index.d.ts`（在 `files` 命名空间暴露 `trash(path, options?)`，拒绝 UNC/ADS/`..`/控制字符与盘符根目录）；`webtools-rs/electron/plugins/web-plugin-runtime.ts`（`--webtools-plugin-files` 条件加入 `authority.isCurrent('system.file.trash')`）；`webtools-rs/electron/plugins/electron-plugin-host.ts`（仅封装 Electron `shell.trashItem(path)`，绝不回退 `fs.rm`/`unlink` 永久删除）；`webtools-rs/electron/plugins/web-host-capabilities.ts`（新增 `case 'files.trash'`：校验 `system.file.trash` + **必须校验 `hasForegroundGesture()`** + 速率限制）；配套双仓单测。 |
| 依赖 | `缺口 #3a`（复用同一本地路径校验工具并顺序修改 `files` 命名空间） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs electron/plugins/web-plugin-runtime.test.mjs` 与 `pnpm run toolchain:check`；期望：退出码 `0`，断言：① 无前台手势返回 `USER_CANCELLED`；② 盘符根目录（如 `C:\`）与 UNC/`..` 返回 `INVALID_REQUEST`；③ 未授 `system.file.trash` 返回 `PERMISSION_DENIED`；④ 合法路径仅调用 `shell.trashItem`，不调用任何永久删除 API。 |
| 风险 | 属于破坏性文件操作；若漏加 `hasForegroundGesture()` 或漏拦盘符根目录，存在后台静默误删风险。 |
| 回滚 | 回退上述能力表 9 文件、协议与宿主改动文件并重新同步 `.tgz`。 |

#### 任务卡 缺口 #4

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #4` |
| 标题 | 新增 `system.file.icon` 能力并补齐本地文件/应用图标查询 `files.getIcon`（32×32 PNG ≤64 KB、60 次/分钟限流） |
| 影响面 | 第 5.1 节 `#4`：对应 `utools.getFileIcon` / `getFileIconAsync`；当前文件管理、剪贴板文件卡片类插件无法获取文件或可执行程序的系统图标。 |
| 改动文件 | **新增能力 `system.file.icon`（同步第 4 节能力表 9 个文件；不要求手势；授权文案明确写「读取本地文件图标」；权限分组归入 `windows`「文件与窗口」）**：1) 能力表同步 9 文件见第 4 节；2) 协议与接线：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts`（新增 `files.getIcon` 入参 `{ path }` 校验与返回 PNG DataURL 长度 `<= 65536` 字节校验）；`webtools-plugin/declarative-v1/web/bridge-client.mjs` & `web/index.d.ts`（在 `files` 命名空间暴露 `getIcon(path, options?)`）；`webtools-rs/electron/plugins/web-plugin-runtime.ts`（`--webtools-plugin-files` 条件加入 `authority.isCurrent('system.file.icon')`）；`webtools-rs/electron/plugins/electron-plugin-host.ts`（封装 `app.getFileIcon(path, { size: 'normal' })`，必要时 `resize({ width: 32, height: 32 })` 统一输出 `32×32` PNG DataURL，并在编码后校验单次大小 `<= 64 KB`）；`webtools-rs/electron/plugins/web-host-capabilities.ts`（新增 `case 'files.getIcon'`：校验 `system.file.icon` + 本地路径校验 + `this.rate('file.icon', 60)` 限流 60 次/分钟，不要求手势）；配套双仓单测。 |
| 依赖 | `缺口 #3b`（共用 `files` 命名空间与能力表同步批次） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs electron/plugins/web-plugin-runtime.test.mjs` 与 `pnpm run toolchain:check`；期望：退出码 `0`，断言：① 非法路径返回 `INVALID_REQUEST`；② 合法路径在无手势下返回 `32×32` `data:image/png;base64,...` 且字节数 `<= 64 KB`（超 64 KB 被拦截）；③ 同窗 1 分钟内第 61 次调用返回 `LIMIT_EXCEEDED`；④ `src/shared/capability-labels.ts` 中授权文案包含「读取本地文件图标」。 |
| 风险 | 高频对大目录逐项拉图标仍可能增加主进程短时 I/O，需严格执行 60 次/分钟限流与 64 KB 单次上限。 |
| 回滚 | 回退上述能力表 9 文件、协议与宿主改动文件并同步 `.tgz`。 |

#### 任务卡 缺口 #5

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #5` |
| 标题 | 新增 `plugin.storage.secrets` 能力并基于宿主 `SecretStore` 补齐加密 KV `storage.secrets.{get,set,delete,list}` |
| 影响面 | 第 5.1 节 `#5`：对应 `utools.dbCryptoStorage`；当前宿主已有 `electron/services/secret-store.ts`（Windows DPAPI / Electron `safeStorage`）但仅内部用于 AI 凭据，插件无法安全存放 API Token / SSH 密钥等敏感配置。 |
| 改动文件 | **新增能力 `plugin.storage.secrets`（同步第 4 节能力表 9 个文件；授权文案写「安全存储凭据与密钥」；权限分组归入 `data`「数据与后台」；配额：单键 ≤4 KB，总 ≤64 KB；复用宿主 `SecretStore` / DPAPI 按插件命名空间隔离）**：1) 能力表同步 9 文件见第 4 节；2) 协议与接线：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts`（新增 `storage.secrets.get` / `set` / `delete` / `list` 校验，限定键名格式与单键值 UTF-8 `<= 4096` 字节）；`webtools-plugin/declarative-v1/web/bridge-client.mjs` & `web/index.d.ts`（在 `storage` 下暴露 `secrets.{get,set,delete,list}`）；`webtools-rs/electron/plugins/plugin-store.ts`（基于 `SecretStoreCore` 复用 DPAPI 加密引擎，按插件 ID 独立命名空间/文件隔离，强制单键 `<= 4 KB`、单插件总量 `<= 64 KB` 超限抛 `LIMIT_EXCEEDED`，在 `deletePrivateData(id)` 时同步清理密文，明确排除在明文 `storage.backup.export` 之外）；`webtools-rs/electron/plugins/web-host-capabilities.ts`（新增 4 个分支，统一校验 `plugin.storage.secrets` 权限）；`webtools-rs/electron/plugins/electron-plugin-host.ts`（注入 `SecretCipher`）；配套 `plugin-store.test.mjs`、`secret-store-core.test.mjs`、`web-host-capabilities.test.mjs` 单测。 |
| 依赖 | `D1`, `D2`, `D3`（契约基线就绪）；`缺口 #4`（同批次完成 23 → 26 能力表收敛） |
| 验收 | `webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/plugin-store.test.mjs electron/services/secret-store-core.test.mjs electron/plugins/web-host-capabilities.test.mjs` 与 `pnpm run toolchain:check`；`webtools-plugin` 执行 `pnpm test`；期望：均退出码 `0`，断言：① `get/set/delete/list` 全链路通过；② 插件 A 无法读取或列举插件 B 的同名密文键；③ 单键 `> 4 KB` 或累计 `> 64 KB` 返回 `LIMIT_EXCEEDED`；④ 落盘文件不含明文值且 `storage.backup.export` 不导出密文；⑤ `deletePrivateData` 卸载插件时同步清除密文；⑥ DPAPI 不可用时返回 `NOT_AVAILABLE` 而非回退明文；⑦ `capability-labels.ts` 授权文案为「安全存储凭据与密钥」。 |
| 风险 | 若误将插件密文混入共享 AI 的 `SecretStore` 同一文件且前缀校验不严，存在跨插件或与宿主 AI 密钥冲突风险；必须独立按插件 ID 隔离存储文件。 |
| 回滚 | 回退上述能力表 9 文件与加密存储读写入口（不影响现有宿主 AI `SecretStore` 数据文件）。 |

#### 任务卡 缺口 #6

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #6` |
| 标题 | 补齐深色模式查询（`host.info()` 扩展）与白名单语义系统路径查询（`files.getKnownPath`） |
| 影响面 | 第 5.1 节 `#6`：对应 `utools.isDarkColors` 与 `utools.getPath`；当前自绘 Canvas/WebGL 插件无法在 JS 侧直接查询当前是否为深色主题，导出类插件也无法查询桌面/下载/文档等标准目录。 |
| 改动文件 | **复用现有 `host.info` 与 `PluginThemeController`**：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts`（扩展 `HostInfo` 增加 `isDarkColors: boolean`，新增 `files.getKnownPath` 仅允许白名单枚举 `'desktop' \| 'downloads' \| 'documents' \| 'pictures' \| 'temp'`）；`webtools-plugin/declarative-v1/web/bridge-client.mjs` & `web/index.d.ts`（更新 `HostInfo` 类型并在 `files` 命名空间暴露 `getKnownPath(name)`）；`webtools-rs/electron/main.ts`（`getHostInfo()` 从 `pluginTheme` / `nativeTheme.shouldUseDarkColors` 填充 `isDarkColors`）；`webtools-rs/electron/plugins/electron-plugin-host.ts`（封装 `app.getPath(name)` 白名单映射）；`webtools-rs/electron/plugins/web-host-capabilities.ts`（`host.info` 返回 `isDarkColors`，新增 `case 'files.getKnownPath'` 权限校验）；配套双仓单测。 |
| 依赖 | `缺口 #4`（同在 `files` 命名空间追加方法，顺序避免冲突） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs electron/plugins/plugin-theme-controller.test.mjs`；期望：退出码 `0`，`host.info()` 返回布尔字段 `isDarkColors`，`files.getKnownPath('downloads')` 返回路径字符串，传入白名单外的 `'userData'` 或 `'appData'` 被 `INVALID_REQUEST` 拒绝。 |
| 风险 | 若暴露 Electron `app.getPath('userData')` 或 `'exe'`，会破坏“纯 Web 插件不暴露宿主内部目录”的隔离约束，因此必须以严格闭集白名单限定语义名。 |
| 回滚 | 回退上述 SDK 与宿主改动文件并同步 `.tgz`。 |

#### 任务卡 缺口 #7

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #7` |
| 标题 | 基于现有 Bridge 事件通道补齐流式 AI 补全 `ai.stream` 与共享 AI 模型列表查询 `ai.models` |
| 影响面 | 第 5.1 节 `#7`：对应 `utools.ai(params, onChunk)` 与 `utools.allAiModels`；当前仅有阻塞式单次 `ai.complete`，AI 翻译、写作与代码解释类插件长文本首字延迟高，且无法展示当前可用模型。 |
| 改动文件 | **扩展现有 `SharedAIService` / `OpenAICompatibleAdapter` 与 WebPluginBridge 事件通道**：`webtools-rs/electron/services/openai-compatible-adapter.ts`（新增 `completeStream(request, onChunk)` 解析 OpenAI 兼容 SSE 流并支持 `AbortSignal` 取消）；`webtools-rs/electron/services/shared-ai-service.ts`（新增 `streamCompletion` 与脱敏模型列表查询 `listConfiguredModels()`——绝不返回 API Key 或内部 URL 凭据）；`webtools-plugin/declarative-v1/web/protocol.mjs` & `.d.mts`（新增 `ai.chunk` / `ai.stream-end` 桥接事件校验）；`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts`（新增 `ai.streamStart`、`ai.streamCancel`、`ai.listModels` 校验）；`webtools-plugin/declarative-v1/web/bridge-client.mjs` & `web/index.d.ts`（在 `ai` 命名空间暴露 `stream(input, onChunk, options)` 与 `models(options)`）；`webtools-rs/electron/plugins/web-plugin-preload-client.ts`（事件白名单加入 `ai.chunk`）；`webtools-rs/electron/plugins/web-plugin-runtime.ts` & `web-host-capabilities.ts` & `electron-plugin-host.ts`（接线流式会话、限流、窗口关闭自动中止流）；配套 `shared-ai-service.test.mjs`、`web-host-capabilities.test.mjs`、`web-client.test.mjs`。 |
| 依赖 | `缺口 #1`（共用 `web-plugin-preload-client.ts` 与 `web-plugin-runtime.ts`） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/services/shared-ai-service.test.mjs electron/plugins/web-host-capabilities.test.mjs electron/plugins/web-plugin-runtime.test.mjs`；期望：退出码 `0`，桩 SSE 服务逐块推送 3 个 chunk 均按序到达 `onChunk`，`AbortSignal` 中断后服务端停止消费且不泄漏定时器，`ai.models()` 返回脱敏模型描述符且序列化文本不含测试 API Key。 |
| 风险 | 窗口关闭或插件切走时若未取消在途 HTTP 流，会造成连接与后台定时器泄漏，必须在 `WebPluginRuntime.performCloseRuntime()` 与 `WebFeatureAuthority.onRevoke()` 挂钩中止信号。 |
| 回滚 | 回退上述服务、协议与运行时改动文件并重建沙箱 preload。 |

#### 任务卡 缺口 #8

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #8` |
| 标题 | 补齐当前资源管理器目录 `context.currentFolder()` 与当前浏览器 URL `context.currentBrowserUrl()` 查询 |
| 影响面 | 第 5.1 节 `#8`：对应 `utools.readCurrentFolderPath` 与 `utools.readCurrentBrowserUrl`；当前仅在唤起上下文被动传递 `explorer-selection`，终端直达目录、网页收藏/二维码类插件无法主动获取当前资源管理器路径或浏览器标签页地址。 |
| 改动文件 | **在现有 `activeWindow` 跨进程通道与权限边界上扩展原生探针**：`webtools-rs/prototype/slint-launcher/src/visual.rs`（新增 Win32 COM `IShellWindows` 查询当前前台 Explorer 目录与只读 UI Automation 读取主流浏览器地址栏 URL，设严格超时与非目标进程快速返回 `None`）；`webtools-rs/crates/webtools-ipc/src/session.rs`（新增 `plugin-active-folder-v1` 与 `plugin-active-browser-url-v1` IPC 请求及能力协商标记）；`webtools-rs/electron/services/native-manager-client.ts` & `native-manager-protocol.ts`（补齐对应客户端请求方法与协商标记）；`webtools-rs/electron/main.ts` & `electron-plugin-host.ts` & `web-host-capabilities.ts`（接出 `context.currentFolder` 与 `context.currentBrowserUrl`，复用 `activeWindow` 边界与速率限制）；`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts` & `bridge-client.mjs` & `web/index.d.ts`（在 `context` 命名空间暴露方法）；配套双仓单测。 |
| 依赖 | `C2`（跨进程能力协商复位机制就绪）, `A5`（`last_active_window_slot` 有效性清理就绪） |
| 验收 | `webtools-rs` 执行 `cargo test -p webtools-ipc -p slint-launcher` 与 `node --experimental-transform-types --test electron/services/native-manager-client.test.mjs electron/plugins/web-host-capabilities.test.mjs`；`webtools-plugin` 执行 `pnpm test`；期望：均退出码 `0`，IPC 协议与非目标进程返回 `null` 的自动化用例全绿；**真机对真实 Explorer 窗口与 Chrome/Edge 窗口读取路径/URL 标注为“需要运行时验证”**。 |
| 风险 | Windows UI Automation 在不同浏览器版本或管理员提权窗口（UIPI）下可能超时或返回空，必须在独立工作线程设严格超时（如 ≤500ms）且失败降级返回 `None`，不得阻塞 Slint 主 UI 线程。 |
| 回滚 | 回退上述 Rust/IPC/Electron/SDK 文件，重新打包 `.tgz` 并运行四件套验证。 |

---

### 3.4 Backlog 任务卡（5.1 节 #9–#14，按需触发，不混入主计划默认执行）

#### 任务卡 缺口 #9（Backlog）

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #9` |
| 标题 | 在现有 `getPixelColor` / `captureScreen` 之上补齐宿主交互式取色器与区域框选截图遮罩层 |
| 影响面 | 第 5.1 节 `#9`：对应 `utools.screenColorPick` 与 `utools.screenCapture`；当前已有底层像素取色与按屏抓图，但缺少宿主内置的交互式放大镜取色 UI 与区域框选截图 UI。 |
| 改动文件 | **仅补宿主级交互式遮罩窗与协议方法（复用底层 `captureScreen` / `getPixelColor`）**：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts` & `bridge-client.mjs` & `web/index.d.ts`（新增 `system.pickScreenColor` 与 `system.captureScreenRegion`）；`webtools-rs/electron/plugins/electron-plugin-host.ts` & `web-host-capabilities.ts`（创建覆盖目标显示器的只读全屏透明选区 `BrowserWindow`，处理 ESC 取消返回 `null` 与选定返回色值/裁剪 PNG DataURL）；`webtools-rs/electron/plugins/web-plugin-preload-client.ts`（交互期间豁免 30s 短超时）。 |
| 依赖 | `缺口 #6`（主题与显示器查询稳定）, `A5`（窗口上下文干净） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs electron/plugins/web-plugin-preload-client.test.mjs`；期望：退出码 `0`，桩交互测试覆盖取消返回 `null`、确认返回合法 `#RRGGBB` / PNG DataURL 与无手势返回 `USER_CANCELLED`；多屏不同 DPI 缩放下的框选精度标注为“需要运行时验证”。 |
| 风险 | 多显示器混合 DPI（100%/150%/200%）下透明全屏窗坐标与截图像素易错位。 |
| 回滚 | 回退上述遮罩窗模块及协议/SDK 改动文件。 |

#### 任务卡 缺口 #10（Backlog）

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #10` |
| 标题 | 扩展 Slint 主搜索框多条动态结果协议与列表渲染（替代单一 256B QuickResult） |
| 影响面 | 第 5.1 节 `#10`：对应 `utools.onMainPush`；当前仅有插件窗内 `results.*` 与 `node-command` 256B QuickResult，计算器、汇率、词典类插件无法向原生主搜索框实时推送多条图文动态结果。 |
| 改动文件 | **在现有 `FeatureProjectionV2` 与 `results.*` 数据结构上扩展主搜索框推送层**：`webtools-rs/crates/webtools-ipc/src/session.rs`（新增主搜索框查询分派与多条结果返回消息，设定单插件条数与总字节上限）；`webtools-rs/prototype/slint-launcher/src/app.rs` & `search.rs` & `panel_model.rs`（渲染插件推送的动态列表项并处理选中回调）；`webtools-rs/electron/services/native-manager-client.ts` & `electron/plugins/node-command-execution.ts`（桥接动态查询与超时熔断）；`webtools-plugin/declarative-v1/node.d.mts` & `runtime-v3/manifest-v3.mjs`（声明动态推送入口与返回结构）。 |
| 依赖 | `C1`（开发态投影一致）, `C2`（能力协商复位）, `D1`（Node 类型基线） |
| 验收 | `webtools-rs` 执行 `cargo test -p webtools-ipc -p slint-launcher` 与 `pnpm test`；`webtools-plugin` 执行 `pnpm test`；期望：退出码 `0`，新增单测验证单次推送条数超限被截断/拒绝、插件查询超时不阻塞原生搜索结果返回、选中动态项能正确回传给对应插件处理。 |
| 风险 | 若插件同步耗时未设严格防抖与短超时（如 ≤150ms），会直接拖慢原生主搜索框击键响应。 |
| 回滚 | 回退 IPC 扩展、Slint 列表渲染分支与 SDK 声明。 |

#### 任务卡 缺口 #11（Backlog）

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #11` |
| 标题 | 设计并实现受限的“动态关键词表”API（不突破 Manifest v3 静态权限边界） |
| 影响面 | 第 5.1 节 `#11`：对应 `utools.setFeature` / `removeFeature` / `getFeatures`；当前所有 Feature 与入口词均静态声明在 `manifest.json`，书签/工作区/脚本聚合类插件无法按用户数据动态增删检索入口词。 |
| 改动文件 | **仅允许为 Manifest 已声明的静态 Feature 动态挂载受限关键词条目，不允许运行时篡改权限或新增未声明入口**：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts` & `bridge-client.mjs` & `web/index.d.ts`（新增 `features.setDynamicKeywords` / `removeDynamicKeywords` / `listDynamicKeywords`）；`webtools-rs/electron/plugins/plugin-store.ts`（持久化每插件动态关键词表并设条数上限）；`webtools-rs/electron/plugins/feature-registry.ts` & `electron/services/native-plugin-projection-publisher.ts`（合并静态 Feature 与动态关键词表重推至原生搜索框）；`webtools-rs/electron/plugins/web-host-capabilities.ts`（接线并校验目标 `featureId` 必属本插件已声明 Feature）。 |
| 依赖 | `C1`（投影链路一致）, `D2`（Manifest v3 类型一致） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/feature-registry.test.mjs electron/services/native-plugin-projection-publisher.test.mjs electron/plugins/web-host-capabilities.test.mjs`；期望：退出码 `0`，验证：① 合法已声明 `featureId` 可增删动态关键词并反映到投影；② 尝试为不存在的 `featureId` 注册或修改 `requiredCapabilities` 返回 `INVALID_REQUEST`；③ 超出条数上限返回 `LIMIT_EXCEEDED`。 |
| 风险 | 若未限制动态关键词总量或未做冲突去重，恶意或故障插件可能污染主搜索框全局匹配排序。 |
| 回滚 | 回退动态关键词持久化与投影合并逻辑，恢复纯静态 Manifest Feature 投影。 |

#### 任务卡 缺口 #12（Backlog）

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #12` |
| 标题 | 补齐子输入框全选 `subInput.select` 与页面内查找 `host.findInPage` / `stopFindInPage` |
| 影响面 | 第 5.1 节 `#12`：对应 `utools.subInputSelect` 与 `utools.findInPage` / `stopFindInPage`；当前 `subInput` 已覆盖 7 个方法但缺全选，且长文档/日志查看插件无原生页面内查找高亮。 |
| 改动文件 | **在现有 `subInput` 路由与 `WebPluginRuntime` 上补齐缺失方法**：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts` & `bridge-client.mjs` & `web/index.d.ts`（新增 `subInput.select` 与 `host.findInPage` / `host.stopFindInPage`）；`webtools-rs/electron/plugins/web-plugin-runtime.ts`（`pluginSearchAction` 增加 `case 'subInput.select'`，并封装当前 `view.webContents.findInPage` / `stopFindInPage`）；`webtools-rs/electron/plugins/plugin-window-manager.ts`（转发子输入框全选动作至插件窗 chrome）；`webtools-rs/electron/plugins/web-host-capabilities.ts`（新增校验与分发）；配套双仓单测。 |
| 依赖 | `D3`（SDK 稳定）, `C3`（窗口激活管理稳定） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-plugin-runtime.test.mjs electron/plugins/web-host-capabilities.test.mjs`；期望：退出码 `0`，空查找词被 `INVALID_REQUEST` 拒绝，合法查找调用正确转发 `webContents.findInPage` 与 `stopFindInPage`，`subInput.select` 触发对应 UI 动作。 |
| 风险 | `findInPage` 仅允许作用于调用插件自身 `WebContentsView`，绝不可跨窗口调用。 |
| 回滚 | 回退上述 SDK 与运行时改动文件并同步 `.tgz`。 |

#### 任务卡 缺口 #13（Backlog）

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #13` |
| 标题 | 补齐多屏 DIP↔物理像素换算辅助与系统提示音 `system.beep` |
| 影响面 | 第 5.1 节 `#13`：对应 `utools.screenToDip*` / `dipToScreen*` 与 `utools.shellBeep`；当前 `system.getDisplays()` 已提供 `scaleFactor` 与 `bounds`，但缺少直接坐标换算辅助方法与系统提示音接口。 |
| 改动文件 | **基于 Electron `screen.screenToDipPoint` / `dipToScreenPoint` 与 `shell.beep` 薄封装**：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts` & `bridge-client.mjs` & `web/index.d.ts`（在 `system` 命名空间新增 `screenToDipPoint`、`dipToScreenPoint`、`beep`）；`webtools-rs/electron/plugins/electron-plugin-host.ts` & `web-host-capabilities.ts`（封装 `screen` 换算方法与带频率限流的 `shell.beep()`）；配套双仓单测。 |
| 依赖 | `缺口 #1`（确认 `system` 命名空间接线结构一致） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs`；期望：退出码 `0`，非有限坐标值返回 `INVALID_REQUEST`，`system.beep()` 受限流保护且正常转发至宿主桩实现。 |
| 风险 | 无速率限制的 `shell.beep()` 可能造成蜂鸣骚扰，必须接入 `this.rate()` 频控。 |
| 回滚 | 回退上述 SDK 与宿主改动文件并同步 `.tgz`。 |

#### 任务卡 缺口 #14（Backlog）

| 字段 | 内容 |
| --- | --- |
| 编号 | `缺口 #14` |
| 标题 | 补齐受控桌面捕获源枚举与 `system.browser` 代理/清缓存方法 |
| 影响面 | 第 5.1 节 `#14`：对应 `utools.desktopCaptureSources`、`setUBrowserProxy`、`clearUBrowserCache`；当前已有 `system.browser.{open,step,close}`，但录屏插件无法枚举桌面源，自动化插件无法单独设置代理或清理浏览器会话缓存。 |
| 改动文件 | **在现有 `system.browser` 与 `system.screen.capture` 权限模型上补齐缺失操作**：`webtools-plugin/declarative-v1/web/capability-methods.mjs` & `.d.mts` & `bridge-client.mjs` & `web/index.d.ts`（新增 `system.getDesktopCaptureSources` 与 `system.browser.setProxy` / `clearCache`）；`webtools-rs/electron/plugins/electron-plugin-host.ts` & `web-host-capabilities.ts`（封装 `desktopCapturer.getSources` 并限制缩略图尺寸，限定 `setProxy` 仅作用于插件隔离的自动化 session 分区，限定 `clearCache` 仅清插件自有自动化 session）；配套双仓单测。 |
| 依赖 | `缺口 #9`（复用屏幕捕获安全校验）, `D2`（Manifest 能力声明同步） |
| 验收 | `webtools-plugin` 执行 `pnpm test`；`webtools-rs` 执行 `node --experimental-transform-types --test electron/plugins/web-host-capabilities.test.mjs`；期望：退出码 `0`，验证：① `setProxy` 拒绝非法代理协议或控制字符；② `clearCache` 仅调用插件隔离分区而非宿主默认 `session.defaultSession`；③ 未授 `system.screen.capture` 调用 `getDesktopCaptureSources` 返回 `PERMISSION_DENIED`。 |
| 风险 | 若 `setProxy` 或 `clearCache` 误作用在 `session.defaultSession`，会影响 Manager 及其他插件的网络与登录态，必须强绑定插件独立 partition。 |
| 回滚 | 回退上述 SDK 与宿主改动文件并同步 `.tgz`。 |

---

## 4. 能力表变更清单（23 → 26 项）

阶段 3 将 Manifest v3 能力闭集由现有 **23 项** 增至 **26 项**（`INSTALLED_PLUGIN_CAPABILITIES` 同步由 **25 项** 增至 **28 项**，即 `26 ∪ {manager.page, network.domains}`）。

### 4.1 新增的 3 项能力明细

| # | 新增能力 ID | 来源任务 | 授权文案要求 | 权限分组（`PLUGIN_PERMISSION_GROUPS` / `PluginManagerView.vue` `permissionGroups`） | 运行期约束 |
| --- | --- | --- | --- | --- | --- |
| 1 | `system.file.trash` | `缺口 #3b` | 移入回收站（明确说明仅移入回收站、不永久删除） | `windows`（文件与窗口） | 破坏性操作，必须加 `hasForegroundGesture()` 门控；只允许 `shell.trashItem`，禁止永久删除 |
| 2 | `system.file.icon` | `缺口 #4` | 读取本地文件图标 | `windows`（文件与窗口） | 不要求手势；仅返回 `32×32` PNG DataURL，单次 `≤64 KB`，限流 `60 次/分钟` |
| 3 | `plugin.storage.secrets` | `缺口 #5` | 安全存储凭据与密钥 | `data`（数据与后台） | 复用宿主 `SecretStore`（DPAPI）按插件命名空间隔离；单键 `≤4 KB`，总 `≤64 KB` |

> 注：`缺口 #2`（`files.select` 扩展 `mode: 'open' | 'save'`）复用 `system.file.select`、`缺口 #3a`（`files.showInFolder`）复用 `system.path.open`，均不新增能力项。

### 4.2 必须同步的 9 个文件

| # | 仓库 | 文件路径 | 同步内容 |
| --- | --- | --- | --- |
| 1 | `webtools-plugin` | `declarative-v1/runtime-v3/manifest-v3.mjs` | `CAPABILITIES_V3` 新增 3 项（23 → 26） |
| 2 | `webtools-plugin` | `declarative-v1/runtime-v3/manifest-v3.d.mts` | `PluginCapabilityV3` 联合类型新增 3 项（23 → 26） |
| 3 | `webtools-plugin` | `declarative-v1/manifest.schema.v3.json` | `$defs.capability.enum` 新增 3 项（23 → 26） |
| 4 | `webtools-rs` | `electron/plugins/plugin-registry.ts` | `V3_CAPABILITIES` 新增 3 项（23 → 26） |
| 5 | `webtools-rs` | `electron/plugins/web-feature-authority.ts` | `WebCapability` 与 `IMPLEMENTED_WEB_CAPABILITIES` 新增 3 项（23 → 26） |
| 6 | `webtools-rs` | `src/shared/plugin-contracts.ts` | `INSTALLED_PLUGIN_CAPABILITIES` 新增 3 项（25 → 28） |
| 7 | `webtools-rs` | `src/shared/capability-labels.ts` | 4 组常量全部补齐：`PLUGIN_CAPABILITY_CONSENT_NAMES`、`PLUGIN_CAPABILITY_LABELS`、`PLUGIN_CAPABILITY_DESCRIPTIONS`、`PLUGIN_PERMISSION_GROUPS`（每组 28 项，无遗漏无重复） |
| 8 | `webtools-rs` | `src/features/plugins/PluginManagerView.vue` | 核验 `permissionGroups`（`const permissionGroups = PLUGIN_PERMISSION_GROUPS`）渲染分组归属正确（`system.file.trash`/`system.file.icon` 在 `windows` 组，`plugin.storage.secrets` 在 `data` 组） |
| 9 | `webtools-rs` | `scripts/sync-plugin-toolchain.mjs` | 自动断言 `CAPABILITIES_V3(26) = schemaV3(26) = V3_CAPABILITIES(26) = IMPLEMENTED_WEB_CAPABILITIES(26)`，且 `INSTALLED_PLUGIN_CAPABILITIES(28) = 26 ∪ {manager.page, network.domains}` 以及 4 组 UI 常量均为 `28` |

---

## 5. 依赖图

约定：`A → B` 表示 **A 必须先于 B 完成**；虚线标注 `[下游消费方，不在本计划新增编号]` 表示受本计划前置产出的外部影响关系。

```text
【阶段 1：契约与协商基线】                  【阶段 2：安全与稳定性】                   【阶段 3：本地能力补齐】                  【Backlog（按需）】

D1 (node.d.mts activeWindow) ──────────┬──────────────────────────────────────────────────────────────────────────► 缺口 #10 (主搜索框多条推送)
                                       │
D2 (types.d.ts windowFilter/mcpTool) ──┼──► C1 (开发态投影 windowFilter) ─────────────────────────────────────────► 缺口 #10, 缺口 #11
                                       │
D3 (activeWindow 嵌套 rect 深冻结) ────┼──► A4 (剪贴板订阅三端状态机) ──► 缺口 #1 (external.open 接线) ──► 缺口 #2 (files.select open/save)
                                       │                                        │                                      │
B3 (host.redirect pluginId 正则) ──────┤                                        │                                      ▼
                                       │                                        ├──► 缺口 #7 (ai.stream & models)     缺口 #3a (files.showInFolder)
C2 (协商 active_window_negotiated 复位)┼───────────────────────────────────┐    │                                      │
                                       │                                   │    ├──► 缺口 #13 (DPI换算/beep)           ▼
                                       └───────────────────────────────────┼────┼──► 缺口 #3b (files.trash +新能力) ──► 缺口 #4 (files.getIcon +新能力)
                                                                           │    │                                      │
【阶段 2 无跨任务前置的独立项】                                              │    ▼                                      ▼
A1 (sourceApp UTF-8 ≤256B 三端统一)                                         │  [下游消费方，非本计划编号]                 缺口 #5 (storage.secrets +新能力)
A2 (input_sim 开机 60s 配额修复)                                            │  剪贴板插件移除 App.vue:609                 │
A3 (keyboard_tap 部分失败补 KEYUP)                                          │  external 临时类型断言                      ▼
B1 (PasteUnified 全局串行互斥)                                              │                                          缺口 #6 (isDarkColors/getKnownPath)
B2 (returnToLauncher 手势门控+托管隐藏)                                      │                                          │
B4 (is_safe_image_file_name 空切片漏洞)                                     │                                          ▼
C3 (隐藏主窗激活不被 detachedChild 劫持) ───────────────────────────────────┼─────────────────────────────────────────► 缺口 #9 (交互取色/框选遮罩) ──► 缺口 #14
                                                                           │                                          │
                                                                           │                                          └──► 缺口 #12 (subInput.select/findInPage)
                                                                           ▼
A5 (last_active_window_slot 失效清空) ─────────────────────────────► 缺口 #8 (currentFolder/currentBrowserUrl)
```

### 两条必须严格遵守的硬先后约束

1. **`D1 / D2 / D3`（含 SDK `.tgz` 冻结同步）→ 任何插件端类型改造**：
   - 在 `D1`（`node.d.mts` 补 `activeWindow()`）、`D2`（`types.d.ts` 补 `windowFilter` / `mcpTool`）、`D3`（`activeWindow().rect` 深冻结）完成并通过 `pnpm run test:types` 与 `pnpm pack` 同步 `.tgz` 之前，禁止对任何外部或示范插件执行 TypeScript 类型升级或移除插件侧兼容性类型补丁。
2. **`缺口 #1`（`external.open` 浏览器端接线 + SDK `.tgz` 冻结同步）→ 剪贴板插件移除 `App.vue:609` 临时类型断言**：
   - 当前 `D:\SystemDefault\Desktop\PluginPlacementArea\webtools-clipboard\web\src\App.vue:609` 存在临时断言 `(host as (WebToolsConnection & { external?: { open?: (targetUrl: string) => Promise<void> } }) | null)?.external`。
   - 必须先完成 `缺口 #1`（补齐 `bridge-client.mjs`、`web/index.d.ts`、`web-plugin-runtime.ts`、`web-plugin-preload-registration.ts`、`web-plugin-preload-client.ts` 五处接线，冻结 SDK `.tgz` 并同步宿主），下游剪贴板插件随后才可安全删除该类型断言并改为 `host?.external?.open(url)`（该下游插件清理不列入本计划任务编号，仅作依赖顺序标注）。

---

## 6. 每阶段的验收门槛

所有命令均在对应仓库根目录的 PowerShell 下执行；**禁止在跑 `cargo test` 时设置 `$ErrorActionPreference = 'Stop'`**。

### 6.1 阶段 1 验收门槛（契约、类型与协商基线）

| 检查项 | 执行仓库与命令 | 期望输出 | 失败判定 |
| --- | --- | --- | --- |
| SDK 全量单测与类型检查 | `webtools-plugin`: `pnpm test` | 退出码 `0`；所有测试 `fail 0`；末尾输出 `tsc typecheck passed` | 任一单测失败或 `tsc` 报类型错误 |
| SDK 工具链同步校验 | `webtools-plugin`: `pnpm run toolchain:check` | 退出码 `0`，无版本漂移报错 | 退出码非 `0` |
| SDK 冻结打包与宿主同步 | `webtools-plugin/declarative-v1`: `pnpm pack`；随后 `webtools-rs`: `pnpm install --offline` 且 `pnpm run toolchain:check` | 产出新 `.tgz` 且 `webtools-rs` `toolchain:check` 输出 `23 v3 capabilities, and 25 UI label entries strictly agree`，退出码 `0` | 打包失败、离线安装失败或校验不一致 |
| Rust 四件套 — `cargo test` | `webtools-rs`: `cargo test -p webtools-ipc -p slint-launcher` | 退出码 `0`；`webtools-ipc` ≥ `110 passed, 0 failed`；总计 ≥ `217 passed, 0 failed` | 任一用例 `FAILED` 或编译错误 |
| Electron 四件套 — `typecheck` | `webtools-rs`: `pnpm run typecheck` | 退出码 `0`，0 错 | 出现任一 TS/Vue 错误 |
| Electron 四件套 — `test` | `webtools-rs`: `pnpm test` | 退出码 `0`；`pass >= 712`，`fail 0` | `fail > 0` 或测试进程异常退出 |
| Electron 四件套 — `build` | `webtools-rs`: `pnpm run build` | 退出码 `0`，生成 `out/` 及沙箱 preload 产物 | 构建中断或产物缺失 |

### 6.2 阶段 2 验收门槛（安全、并发与稳定性修复）

> **A4 发布与提交硬约束**：`A4` 完成前**不允许单独发布 `webtools-plugin` 的新 `.tgz`**；`A4` 涉及三端，必须在**同一次提交**内完成宿主（`electron/main.ts`）+ SDK（`bridge-client.mjs`）+ 运行时（`web-plugin-runtime.ts`）改动并成对同步验证。

| 检查项 | 执行仓库与命令 | 期望输出 | 失败判定 |
| --- | --- | --- | --- |
| A4 三端原子同步硬约束 | 核查 `A4` 对应的 `webtools-rs` 与 `webtools-plugin` 改动已同步完成且未提前单独发布 `.tgz` | 宿主 + SDK + 运行时三端代码与单测齐备后再执行 `.tgz` 打包 | 在 `A4` 三端未齐备前单独打 `webtools-plugin` 新 `.tgz` |
| SDK 变更同步（`A4` 完成后） | `webtools-plugin`: `pnpm test` → `pnpm run toolchain:check` → `declarative-v1` `pnpm pack`；`webtools-rs`: `pnpm install --offline` → `pnpm run toolchain:check` | 全流程退出码 `0`，`tsc typecheck passed` | 任一步骤退出码非 `0` |
| Rust 四件套 — `cargo test` | `webtools-rs`: `cargo test -p webtools-ipc -p slint-launcher` | 退出码 `0`；覆盖 `A1`/`A2`/`A3`/`A5`/`B1`/`B4` 新增单测，总计 ≥ `223 passed, 0 failed` | 任一用例失败或未新增对应回归用例 |
| Electron 四件套 — `typecheck` | `webtools-rs`: `pnpm run typecheck` | 退出码 `0`，0 错 | 出现任一类型错误 |
| Electron 四件套 — `test` | `webtools-rs`: `pnpm test` | 退出码 `0`；覆盖 `A1`/`A4`/`B2`/`C1`/`C3` 新增单测，`pass >= 717`，`fail 0` | `fail > 0` |
| Electron 四件套 — `build` | `webtools-rs`: `pnpm run build` | 退出码 `0` | 构建失败 |

### 6.3 阶段 3 验收门槛（高价值本地能力补齐 #1–#8）

| 检查项 | 执行仓库与命令 | 期望输出 | 失败判定 |
| --- | --- | --- | --- |
| SDK 最终冻结链与 26/28 能力表强一致校验 | `webtools-plugin`: `pnpm test` → `pnpm run toolchain:check` → `declarative-v1` `pnpm pack`；`webtools-rs`: `pnpm install --offline` → `pnpm run toolchain:check` | 全流程退出码 `0`，`webtools-rs` 输出 `26 v3 capabilities, and 28 UI label entries strictly agree`（断言 `26 = 26 = 26` 且 `28 = 26 ∪ {manager.page, network.domains}`） | 任一步骤退出码非 `0` 或能力数非 `26 / 28` |
| Rust 四件套 — `cargo test` | `webtools-rs`: `cargo test -p webtools-ipc -p slint-launcher` | 退出码 `0`；覆盖 `缺口 #8` IPC 与探针单测，`0 failed` | 任一用例失败 |
| Electron 四件套 — `typecheck` | `webtools-rs`: `pnpm run typecheck` | 退出码 `0`，0 错 | 出现任一类型错误 |
| Electron 四件套 — `test` | `webtools-rs`: `pnpm test` | 退出码 `0`；覆盖 `缺口 #1`、`#2`、`#3a`、`#3b`、`#4`–`#8` 新增单测，`pass >= 726`，`fail 0` | `fail > 0` |
| Electron 四件套 — `build` | `webtools-rs`: `pnpm run build` | 退出码 `0`，主进程、渲染进程与 `scripts/build-sandbox-preload.mjs` 产物均更新 | 任一构建目标失败 |

---

## 7. 风险与假设

### 7.1 计划依赖的假设

1. **Phase 3.5 已完成且已就位**：本机 `%APPDATA%\Nook\plugins\registry.json` 中 `dev.webtools.clipboard` 为 `2.0.0 / enabled: true / status: active`，且宿主已移除旧 spool 双写与 `isLegacyPinscreen` 特判，不再存在 1.0.8 兼容分支牵扯。
2. **离线工具链可自洽**：`webtools-plugin` 与 `webtools-rs` 均在离线环境中通过本地 `pnpm pack` 生成 `.tgz` 并以 `pnpm install --offline` 同步，不依赖外部 npm registry。
3. **基于现有脏工作树增量推进**：两仓当前均包含 Phase 0–3.5 未提交改动；本计划假设执行阶段直接在其上增量修改或先由用户授权 checkpoint 后推进，不执行 `reset`/`stash`。
4. **工具链版本固定**：沿用 Node ≥22.7、pnpm 9.15.9、Rust/Cargo 与当前 `pnpm-lock.yaml` 锁定的 Electron 版本，不升级底层依赖。

### 7.2 可能阻塞的外部因素

1. **Windows UIPI 与浏览器版本变化（影响 `缺口 #8`、`A3`）**：管理员权限进程或新版 Chrome/Edge UI Automation 树结构变化可能导致 `currentBrowserUrl` 探针取不到地址栏或 `SendInput` 补偿按键被拒绝；需在设计期接受优雅降级返回 `None`/错误，并在真机手工复核。
2. **多显示器混合 DPI 与桌面合成器差异（影响 `缺口 #9`、`缺口 #13`）**：无头单元测试无法替代多屏 125%/150%/200% 缩放下的真实窗口焦点与坐标对齐验证，相关项交付时必须安排真机人工验收。
3. **沙箱 Preload 产物遗漏重建（影响 `缺口 #1`、`缺口 #2`、`缺口 #7`）**：修改 `web-plugin-preload-client.ts` 或 `web-plugin-preload-registration.ts` 后，若仅跑 `pnpm test` 未跑 `pnpm run build`（含 `scripts/build-sandbox-preload.mjs`），运行期实际加载的仍是旧 preload 产物。
4. **能力闭集变更的权限迁移兼容（影响 `缺口 #3b/#4/#5`）**：新增 `system.file.trash`、`system.file.icon`、`plugin.storage.secrets` 后，已安装旧版本插件不会自动获得新权限，需经安装或 Manager 权限面板显式授权；9 个能力表同步文件若有任一遗漏，`scripts/sync-plugin-toolchain.mjs` 将直接阻断验收。

---

## 8. 待确认（不自行修改 `docs/webtools-vs-utools-gap.md`）

以下 3 条记录保留原问题作为背景；按规则不自行修改 `docs/webtools-vs-utools-gap.md`：

1. **【待确认】`缺口 #1`（`external.open`）源码实际缺少 5 处而非 4 处**：
   - `docs/webtools-vs-utools-gap.md` 第 5.1 节 `#1` 与附录 B 列出了 4 处文件：`bridge-client.mjs`、`web/index.d.ts`、`web-plugin-runtime.ts`、`web-plugin-preload-client.ts`。
   - 实际核查源码发现，宿主还需修改第 5 处 `electron/plugins/web-plugin-preload-registration.ts:20-26`（负责解析 `argv` 中的 `--webtools-plugin-*` 并推入 `capabilityNamespaces`）。本计划已在 `缺口 #1` 任务卡中补全该文件；是否后续同步补记入 gap 文档待确认。
2. **【待确认】`C3` 在 `plugin-window-manager.ts` 中的行号已随 Phase 3.5 前移 6 行**：
   - `docs/webtools-vs-utools-gap.md` 附录 A 标注 `C3` 位于 `electron/plugins/plugin-window-manager.ts:847-852`；Phase 3.5 移除 `isLegacyPinscreen` 后，实际 `detachedChild` 分支已位于 `L841-846`。本计划按实际行号编排；是否同步更新 gap 文档待确认。
3. **【已决策】阶段 3 新增方法的 `V3_CAPABILITIES` 权限归属策略**：
   - **原问题背景**：`缺口 #2`（保存对话框）、`缺口 #3`（`showItemInFolder` / `shellTrashItem`）、`缺口 #4`（`getFileIcon`）、`缺口 #5`（加密 KV `storage.secrets`）分别复用现有能力还是新增独立 `V3_CAPABILITIES` 常量，需在进入阶段 3 前拍板确认。
   - **已决策结论（已写入第 3.3 节任务卡与第 4 节能力表变更清单）**：
     - 决策 1（`缺口 #2`）：复用 `system.file.select`，扩展 `mode: 'open' | 'save'`，不新增能力；`save` 模式只返回路径不写文件。
     - 决策 2（`缺口 #3`）：拆成两项——`缺口 #3a`（`showItemInFolder`）复用 `system.path.open`（非破坏性、无手势）；`缺口 #3b`（`shellTrashItem`）新增 `system.file.trash`（破坏性、强制 `hasForegroundGesture()`、仅移入回收站禁止永久删除）。
     - 决策 3（`缺口 #4`）：新增 `system.file.icon`（32×32 PNG DataURL ≤64 KB、60 次/分钟限流、无手势、授权文案「读取本地文件图标」）。
     - 决策 4（`缺口 #5`）：新增 `plugin.storage.secrets` 与 `storage.secrets.{get,set,delete,list}`（复用宿主 `SecretStore` DPAPI 按插件隔离、单键 ≤4 KB / 总 ≤64 KB、授权文案「安全存储凭据与密钥」）。
     - 能力总数由 23 项增至 26 项（`INSTALLED_PLUGIN_CAPABILITIES` 由 25 项增至 28 项），统一同步第 4.2 节所列 9 个文件。

---

## 9. 交付前自检

### 9.1 附录 A 全部 15 项覆盖核查

- 逐项核对：`A1` ✅、`A2` ✅、`A3` ✅、`A4` ✅、`A5` ✅、`B1` ✅、`B2` ✅、`B3` ✅、`B4` ✅、`C1` ✅、`C2` ✅、`C3` ✅、`D1` ✅、`D2` ✅、`D3` ✅
- 覆盖总数：`15 / 15`
- **缺失项**：`无（0 项）`

### 9.2 第 5.1 节全部 14 项覆盖核查

- 主计划（阶段 3）：`缺口 #1` ✅、`缺口 #2` ✅、`缺口 #3a` + `缺口 #3b`（完整覆盖 `缺口 #3`）✅、`缺口 #4` ✅、`缺口 #5` ✅、`缺口 #6` ✅、`缺口 #7` ✅、`缺口 #8` ✅（8 项缺口，9 张任务卡）
- Backlog（独立池）：`缺口 #9` ✅、`缺口 #10` ✅、`缺口 #11` ✅、`缺口 #12` ✅、`缺口 #13` ✅、`缺口 #14` ✅（6 项）
- 覆盖总数：`14 / 14`
- **缺失项**：`无（0 项）`

### 9.3 溯源与可执行性核查

- 无法追溯到 `docs/webtools-vs-utools-gap.md` 编号的任务数：**`0`**（全部 30 张任务卡均精确对应附录 A 15 项 + 5.1 节 14 项，其中 `缺口 #3` 显式拆为 `缺口 #3a` 与 `缺口 #3b`；5.2 节 `E1–E4` 已在第 1.3 节明示排除并写清理由）。
- 拥有可执行验收命令与期望输出的任务占比：**`30 / 30（100%）`**。
- 约束复核：全文任务目标与验收均采用可判定动词（无模糊动词、无时间估算），未修改任何代码、测试、配置及 `docs/webtools-vs-utools-gap.md`。
