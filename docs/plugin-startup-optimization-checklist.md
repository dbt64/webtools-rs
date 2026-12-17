# WebTools 启动性能与项目修复清单

审查基于 2026-12-12 的 `38ceb94` 和当时的工作区。修改前已保存本地回退点 `8919af9`。勾选表示已有代码实现，实机验证和性能验收单独记录。

## 执行结果与范围（2026-12-17）

本轮以修复第 3 节的 12 个问题、保留已有启动优化为范围。S1 按原始清单 `8919af9` 的分场景基线定义结束。第 4 节是可选维护建议，不作为修复验收条件。

| 阶段 | 工作 | 完成条件 |
|---|---|---|
| 1. 固定测试版本 | P1-4 固定仓库内 SDK，阶段 D 升至 1.18.1。 | 发行包来源与校验步骤见 [README](../README.md#L38)。 |
| 2. 修复稳定性问题 | 5 项 P1 和 7 项 P2 已实现。 | 第 3 节分别说明桌面验证与自动化测试覆盖范围。 |
| 3. 建立基线并逐项对照 | S1 完成。使用原统计脚本复算历史记录，四组各 30 次。 | 120 次均成功，统计值与第 2 节基线一致。首键 A/B 为独立实验，已停止，只有基线版 1 个有效样本，无法比较版本。 |
| 4. 按测量结果选做 | 已采纳 S4 核心优化和 S2 显式声明。S3、S5、S6、S7 保留现状，依据见第 2 节。 | 保留阶段 E 的性能与焦点差距记录，不追加首键实验。 |

本次统一回归使用 `1a7e270` 加工作区焦点修复和测试。工具链与类型检查通过，Rust 340 项通过、22 项忽略。Node 首轮 786/787 通过，P1-4 外部作者安装用例因当前镜像缺少 `yauzl@3.4.0` 离线索引失败。单独将该进程的 `npm_config_registry` 指向已有缓存的 `https://registry.npmjs.org/` 后，原用例离线复测通过。未更改全局源或跳过安装校验。下文耗时均为历史发行版测量值。

## 1. 已有优化，后续保留

| 状态 | 现有做法 | 代码入口 |
|---|---|---|
| [x] | 主进程启用 V8 编译缓存，构建产物使用稳定的 chunk 文件名。 | [bootstrap.ts](../electron/bootstrap.ts)、[构建配置](../electron.vite.config.ts) |
| [x] | Rust 低优先级预读 Electron、ASAR、注册表等文件，启动时取消预读以减少磁盘竞争。 | [prefetch.rs](../prototype/slint-launcher/src/prefetch.rs) |
| [x] | 搜索当前选中普通插件功能时预热 Electron。鼠标悬停另有 45 ms 防抖。 | [app.rs](../prototype/slint-launcher/src/app.rs#L1207) |
| [x] | 并行加载数据、翻译状态和连接命名管道。Manager 入口支持提前创建隐藏窗口。 | [main.ts](../electron/main.ts#L900) |
| [x] | 首次请求优先处理目标插件，延后全量插件包加载和投影同步。 | [main.ts](../electron/main.ts#L849)、[plugin-manager.ts](../electron/plugins/plugin-manager.ts#L294) |
| [x] | 复用已验证的包快照，Node 插件落盘文件采用有限并发校验，每次激活仍校验归档和授权。 | [plugin-manager.ts](../electron/plugins/plugin-manager.ts#L119)、[安装器](../electron/plugins/plugin-package-installer.ts) |
| [x] | 插件外壳和执行视图并行加载。外壳可以先显示，内容准备完成后再切换，避免旧帧闪现。 | [plugin-window-manager.ts](../electron/plugins/plugin-window-manager.ts#L1099) |
| [x] | 符合条件的窗口进入暖池，撤销旧授权，唤醒时重发授权。暖池保留时间为 20 秒与空闲宽限期中的较小值。 | [main.ts](../electron/main.ts#L1075)、[运行时](../electron/plugins/web-plugin-runtime.ts#L685) |
| [x] | Rust 默认传入 90 秒空闲宽限期。窗口、暖池、任务和会话都释放后才开始退出倒计时。 | [config.rs](../prototype/slint-launcher/src/config.rs#L95)、[退出控制器](../electron/services/idle-quit-controller.ts) |

## 2. 插件启动优化

### 第一批，先测量，再分别验证 S2 和 S6

- [x] **S1 分场景建立基线。** 用 `WEBTOOLS_STARTUP_TRACE_DIR` 和[启动追踪](../electron/services/window-startup.ts)记录 Rust 收到激活、创建进程、外壳创建起止、窗口可见、插件内容首帧、首次可交互和握手结果。分别记录进程是否已启动、目标插件是否首次打开、是否命中暖池。现有 [cold/warm 标记](../electron/main.ts#L459) 仅表示此前是否呈现过目标。
  - 以 `requestId` 关联请求，用进程 ID 和启动时间关联早于请求的预热事件。跨进程用 `unixMs` 对齐时间线。进程内耗时分别用 Rust `Instant` 和 Electron `performance.now()`，禁止将两个进程的单调时间直接相减。记录时钟跳变异常，不记录输入或剪贴板内容。
- [x] **S2 消除未订阅插件的等待。** SDK 1.19.0 提供可选的 [markInitialized](plugin-development.md#L30)。插件在异步挂载和首屏监听器注册后调用，只有当前实例明确声明无需回调才提前结束等待。已有订阅优先于迟到声明。
  - 已订阅时等待匹配的 `prepareId` 回执，保留超时保护。旧 SDK 或未明确上报的实例沿用现有有界等待。覆盖 Vue `onMounted`、动态导入后注册、旧实例迟到回执、超时、关闭、取消及暖池恢复，检查旧帧、闪烁和重复进入。

**S2 隔离测量**　[冷启调用](../electron/plugins/plugin-window-manager.ts#L1163) 传入 120 ms 订阅等待和 260 ms 回执超时，[运行时](../electron/plugins/web-plugin-runtime.ts#L632) 将订阅定时器上限设为 100 ms。Node 中使用 SDK 和宿主运行时、模拟窗口与 IPC，30 对无回调样本的等待 P50 / P95 从 107.95 / 115.06 ms 降至 0.52 / 0.82 ms。仅测准备等待，未测整窗或真实框架渲染。剪贴板和批量重命名已有回调，仍执行准备流程。

**其他选做项的判断**　复核阶段 D 的记录，以下项目不改产品行为。

| 项目 | 决定依据 |
|---|---|
| S3 | 30 次冷启窗口创建 P50 为 30.19 ms，最大 49.64 ms。即使全计作独占等待也低于 80 ms 试验门槛。 |
| S5 | 冷启与进程已运行首开的归档读取 P50 分别为 6.54、7.28 ms。没有冷盘收益证据，暂不增加搜索时的额外读盘。 |
| S6 | 30 次四包水合压力样本中，前台排队期间后续后台包抢先进入的次数为 0。调整队列顺序无法缩短在途校验。 |
| S7 | 受控连续重开不能代表日常命中率和内存开销。保留 20 秒上限和 90 秒默认宽限期。 |

- [ ] **S6 减少后台任务抢占。** [后台加载](../electron/plugins/plugin-manager.ts#L378)已逐包让出事件循环，仍与前台授权共用[串行队列](../electron/plugins/managed-fs.ts#L8)。先区分前台耗时来自正在处理的包，还是尚未开始的后台请求。仅在后一种情况下尝试让后台提交下一包前先检查前台等待情况。
  - 不打断在途校验，不越过安装、更新、禁用、授权撤销等状态变更。保持同一插件的操作顺序。验证连续打开插件时前台排队 P95、后台最终完成时间和禁用后无法激活。若等待主要来自在途任务，优先评估 S4。

### 第二批，按基线结果选择

- [x] **S4 核心优化。** 完成授权分段计时、SDK V3 单遍 ZIP 校验和 Node preload 路径检查去重。运行目录检查与独立的本地数据目录准备并行，保留授权复查、路径校验和撤销处理。Session 获取仅 1.76 ms，暂不与 preload 并行。
- [ ] **S5 从进程预热扩展到目标包预读。** 保持已有进程预热时机。仅在选中目标稳定后，以 100–150 ms 作为试验起点，复用 [Rust 低优先级预读](../prototype/slint-launcher/src/prefetch.rs)，只将一个已安装插件的归档读入系统页缓存，目标切换即取消。不执行插件代码，不提前授权，不跳过激活校验。分别对比冷缓存和热缓存下的命中率、额外读盘量、输入延迟和首次交互时间。快捷键直达单独测试，无可重复收益时不启用。
- [ ] **S7 按数据调整保留时间。** 先通过 P1-5 的暖池权限回归。保留 20 秒上限与 90 秒默认宽限期作为对照，分开统计暖池命中率、仅复用 Electron 的比例、空闲内存和实际退出时间。只有收益明显才调整，内存紧张时优先回收闲置窗口，始终保留空闲退出机制。

### 条件试验，默认暂缓

- [ ] **S3 提前创建通用插件外壳。** 当前[外壳与执行视图已经并行加载](../electron/plugins/plugin-window-manager.ts#L1124)。建议只在 S1 测得普通插件冷启时，外壳创建给首次可交互增加的独占等待中位数达到 **80 ms** 后试验。该值是试验门槛，尚无端到端实测。计算时扣除与视图加载重叠的耗时，单列窗口交接和插件准备等待。
  - 可扩展 [Rust 启动提示](../prototype/slint-launcher/src/host_runtime.rs#L929)，只为明确的普通窗口请求预建一个隐藏外壳。命令、`frameless`、`floatingDirect` 和类型不明的请求绕过预建。授权后再次核对目标、样式和尺寸。取消、目标变化、超时、授权失败和退出时销毁未使用的外壳。验收焦点、残留窗口数、内存和空闲退出时间。

## 启动目标：双口径定义

暖池命中按 P50 分别验收。内部 trace 用于判断启动逻辑是否退化，外部可见用于评估用户等待窗口出现的时间。两项都是硬门槛，不能用外部耗时对比内部的 25 ms 目标。

| 口径 | 指标名 | 起点 | 终点 | 当前值 | 目标 |
|---|---|---|---|---|---|
| 内部 trace | `warm_reopen_ms` | `plugin-authorize-start` | `target-window-presented` | **35.54 ms**（阶段 E 60 次合计，剥离 `prepare` 为 26.59 ms）；阶段 B2 为 42.32 ms，S1 为 63.50 ms（2026-12-12），暖池计划 Phase 4 为 15.93 ms（2026-12-06） | ≤ 25 ms |
| 外部可见 | `visibleMs`（验收定义） | Rust 提交激活 | Windows 窗口显示事件 `EVENT_OBJECT_SHOW` | **27.17 ms**（阶段 E 60 次合计）；阶段 B2 为 31.71 ms，S1 为 54.53 ms（事件复算） | ≤ 80 ms |

**术语对照**：本文件的「阶段 1–4 / S1–S7」与 [暖池计划](2026-12-06-plugin-warm-reopen-optimization-plan.md) 的「Phase 0–4」是两份独立文档，编号不通用。

| 文档 | 编号范围 | 内容 |
|---|---|---|
| 本文件（2026-12-12） | 阶段 1–4、S1–S7 | 全项目审查修复（5×P1、7×P2）与启动性能优化 |
| [暖池计划](2026-12-06-plugin-warm-reopen-optimization-plan.md)（2026-12-06） | Phase 0–4 | 打点、缓存 A/B、物化校验、窗口视觉、限时暖池 |

引用历史数据时必须带文档名，例如「暖池计划 Phase 4 的 15.93 ms」，不得简写为「Phase 4」，避免与本文件的阶段编号混淆。

**15.93 ms 与 63.50 ms 的差异说明**：两者公式相同，测量时期和参数不同。

| 项 | 暖池计划 Phase 4 | S1 |
|---|---|---|
| 日期 | 2026-12-06 | 2026-12-12 |
| 暖池 TTL | 45 s | 20 s |
| 空闲宽限期 | 180 s | 90 s |
| 插件版本 | 2.0.4 | 2.0.9 |

TTL 只决定池条目何时过期，不影响命中耗时；插件版本不影响已加载视图。因此该差值反映两次测量之间的宿主代码变更，不来自参数或插件差异。

[呈现流程](../electron/services/window-startup.ts#L65)在窗口交接、设置不透明度之后记录 `target-window-presented`，随后才调用 `window.show()` 和 `window.focus()`。Windows 显示事件可能早于该埋点。两者都没有直接测量 DWM 合成完成时间，不能用固定帧数换算。

## S1 分场景实测数据

Windows 发行构建，剪贴板插件，每组 30 次。四组的失败、取消、未完成和 `clockErrors` 均为 0。下表单位为 ms。

| 场景 | 窗口可见 P50 | P95 | 打开完成 P50 | P95 |
|---|---|---|---|---|
| ① Electron 冷启 | 625.5 | 720 | 972.5 | 1114 |
| ② 搜索框选中 | 373 | 406 | 687.5 | 794 |
| ③ 已运行首开 | 347 | 390 | 706 | 836 |
| ④ 暖池命中 | 72 | 83 | 77 | 89 |

表中沿用 [S1 统计脚本](../scripts/summarize-plugin-startup.mjs#L52) 的字段定义。窗口可见（`visibleMs`）从 Rust 提交激活算到 `target-window-presented`，打开完成（`openedMs`）算到 `plugin-window-opened`。暖池的 72 ms 是脚本代理值，外部验收以独立采集的 Windows 显示事件为准。

### S1 后续优化：Rust 事件即时唤醒

阶段 B 使用 Windows 发行构建和剪贴板插件 2.0.9。与 S1 相比，快捷键测试入口至暖池窗口显示的 P50 从 79.60 ms 降至 41.64 ms，缩短 47.7%。这段时间包含 Rust 提交激活之前的事件等待。

- [x] 热键激活、窗口交接及同步回执请求入队后立即唤醒 Slint UI 线程，合并重复调度并防止重入。
- [x] 保留 25 ms 定时器，继续处理失焦判断、窗口维护及事件兜底。
- [x] 冷启动和暖池各复测 30 次。暖池命中 30/30，窗口和视图重建均为 0。
- [x] 暖池外部可见 P50 从 54.53 ms 降至 40.44 ms，符合 ≤ 80 ms 目标。
- [ ] 暖池内部 `warm_reopen_ms` P50 从 63.50 ms 降至 49.51 ms，目标仍为 ≤ 25 ms。
- [ ] 首帧焦点 28/30，目标仍为 30/30。打开完成后内容区焦点为 30/30。
- [x] 非聚焦悬浮窗回归通过，原生交接和回退路径均保持静默显示。

### S1 后续优化：Overlapped Named Pipe 与暖池恢复精简

- [x] `crates/webtools-ipc` 主通信管道的客户端和服务端统一使用 Win32 `FILE_FLAG_OVERLAPPED` 事件驱动，替换 `PeekNamedPipe` 和 `PIPE_NOWAIT` 轮询，补齐分片、超时、双向读写、取消和断连测试。
- [x] 暖池恢复时复用同功能、同包哈希的窗口图标，标题未变化时跳过重设。`authToResume` P50 从 4.54 ms 降至 1.17 ms，缩短 74.2%。
- [x] 冷启动和暖池各复测 30 次。暖池快捷键测试入口至显窗 P50 降至 33.20 ms，较 S1 累计缩短 58.3%。外部可见 P50 降至 31.71 ms，通过 ≤ 80 ms 验收。
- [ ] 暖池内部 `warm_reopen_ms` P50 降至 42.32 ms，逐次剥离 `prepare` 后宿主耗时 P50 为 33.27 ms，仍高于 25 ms 目标。本机独立测得 `sleep(2 ms)` P50 为 2.535 ms。剩余交接耗时集中在 `EVENT_OBJECT_SHOW` 至 `target-window-presented` 的 15.54 ms，具体来源待拆解。
- [ ] 首帧焦点 27/30，继续保留 30/30 验收要求。打开完成后 DOM 焦点 30/30。

### 阶段 C：启动分段诊断（2026-12-13）

Windows 隔离发行构建，剪贴板 2.0.9、批量重命名 1.0.2。每组 30 次成功打开，下列耗时为 P50。诊断期间未修改产品行为，批次间波动不计作优化收益。

- [x] S1 交接拆解。外部可见 25.80 ms。显窗事件至呈现按 B2 口径为 9.92 ms，高精度计时为 10.71 ms。其中前台切换 4.77 ms，回执至 Electron 恢复执行 4.00 ms，同步隐藏和恢复透明度逐次合计 0.86 ms。
- [ ] 暖池内部 31.64 ms，剥离准备回调后 24.02 ms。内部 ≤ 25 ms 门槛仍包含准备回调。
- [ ] 首帧焦点 23/30，目标 30/30。7 次失焦均在下一帧恢复。首帧内容正确、打开完成后 DOM 焦点、退订与恢复均为 30/30，无窗口或视图重建。
- [x] S4 前置测量。已运行首开授权 118.29 ms，其中 V3 校验 95.48 ms，实际 materialize 14.32 ms。授权后 Session 获取 1.91 ms，resolveNodePreload 26.35 ms。旧指标包含 V3 校验，同进程后台初验与前台缓存命中的配对差值为 94.36 ms。优先评估归档校验与路径检查。
- [x] 视图拆解。webview-created 至 runtime-bridge-ready 为 405.32 ms。loadURL 至 preload 首行 204.03 ms，preload 执行 35.44 ms，其后至 dom-ready 157.88 ms。协议实际处理合计 2.67 ms，另组 Chromium 录制中样式计算及布局为 92.44 ms。
- [x] S6 前置测量。正常首开排队 0.13 ms。两包、四包水合压力组分别等待 120.83、88.65 ms，扣除在途包仅余 0.16、0.14 ms。60 次均无后续包抢占，暂缓调度改造。
- [ ] S2 继续暂缓。两款插件均注册准备回调，本轮成功样本 skipped 为 0。
- [ ] 稳定性待查。两包压力组另有 1 次在首个协议响应后约 19.98 s 打开失败。另有 5 个 Electron 进程停在 electron-main-entry，未形成激活记录。两类异常分开跟踪。

### 阶段 D：S4 核心优化与回归

Windows 发行版，剪贴板 2.0.9、批量重命名 1.0.2。正式 120 次，另补采冷启、暖池各 30 次，合计 180 次全部打开成功，无取消、未完成或时钟错误。未复现阶段 C 的两类稳定性异常。下列对照为阶段 C → D 的 P50。

- [x] SDK 1.18.1（来源提交 `2988ff9`）。核心校验 88.55 → 11.53 ms，V3 总校验 95.48 → 17.90 ms，`resolveNodePreload` 26.35 → 16.06 ms。已运行首开 `openedMs` 636 → 538 ms，快捷键冷启 884.5 → 756 ms。
- [x] 四包水合压力下前台排队 88.65 → 11.41 ms，缩短 87.1%。S6、S2、S3、S5、S7 继续暂缓。
- [ ] 暖池内部目标仍为 ≤ 25 ms。原组 21 次无可观察 rAF，保持显示器唤醒后补采的内部耗时为 35.13 ms，外部可见 27.79 ms。首帧焦点 22/30，目标仍为 30/30，打开后 DOM 焦点 30/30。
- [ ] 继续观察冷启 `openedMs` P95 波动。阶段 C 为 936 ms，阶段 D 原组 1007 ms，补采 921 ms。

### 阶段 E：暖池首帧焦点定位与交接恢复

Windows 发行构建，剪贴板 2.0.9，保持显示器唤醒，连续两组各 30 次（合计 60 次暖池 + 60 次配套冷启）全部打开成功，无取消、未完成或时钟错误。

- [x] 隔离探针定位根因：`WM_SETFOCUS` 到达顶层 `Chrome_WidgetWin_1` 时，Chromium 默认将焦点切回顶层外壳 `webContents`，导致已聚焦的插件 `WebContentsView` 短暂失焦。
- [x] 在 [plugin-window-manager.ts](../electron/plugins/plugin-window-manager.ts#L588) 暖池交接路径监听一次性外壳 `focus` 事件，在回调退出或 [window-startup.ts](../electron/services/window-startup.ts#L52) 原生交接回执到达后立即恢复插件内容区焦点，并保证关闭/撤权/搜索栏可见/非聚焦悬浮窗下不误抢焦。
- [x] 小探针 DOM 失焦持续时间 P50 从 7.45 ms 降至 1.40 ms（-81.2%）；正式连续两组暖池首帧焦点从 22/30（73.3%）提升至 **57/60（95.0%）**，打开完成后 DOM 焦点 60/60，首帧内容正确 60/60，窗口/视图/Bridge 重建均为 0。
- [x] 暖池性能无明显退化：外部 Windows 显窗 P50 降至 **27.17 ms**（通过 ≤ 80 ms），打开完成 P50 降至 **43 ms**，内部 `warm_reopen_ms` 为 **35.54 ms**（剥离 `prepare` 为 26.59 ms）；非聚焦悬浮窗（真实 Win32 `WS_EX_NOACTIVATE` 与 Electron `focusable: false`）回归全部通过。
- [ ] 首帧焦点 57/60 仍未达到 60/60 硬验收，暂以当前方案理性止损：剩余 3 次失焦均落在约 1.40 ms 的跨进程归还窗口内并在下一帧（约 17 ms）全部恢复，受限于 Chromium 双 `WebContents` 的 `WM_SETFOCUS` 切换边界，不为此引入延迟显窗或重构整套外壳。
- [ ] 暖池内部 `warm_reopen_ms` ≤ 25 ms 目标继续保留记录。

### 验收方法

同一机器、发行构建、相同插件版本和隔离配置，分别测 Web 窗口插件和 Node 窗口插件。每组至少 30 次，分别报告中位数、P95、失败和取消次数。首次安装后首次运行单列。每次只切换一个优化项。现有追踪同步写文件，改动前后保持相同追踪配置，并关闭追踪再复核一次。

**当前采样工具**　为每个发行构建和插件版本使用独立的空目录，把 `WEBTOOLS_STARTUP_TRACE_DIR` 设为该目录的绝对路径。运行启动器并完成测试，退出后执行 `node scripts/summarize-plugin-startup.mjs "<追踪目录>"`。[统计脚本](../scripts/summarize-plugin-startup.mjs)读取 [Rust 事件](../prototype/slint-launcher/src/startup.rs#L35) 与 [Electron 事件](../electron/services/window-startup.ts#L16)，按插件、入口、进程是否已启动、是否首次打开、窗口复用方式分组，输出成功、取消、失败、未完成次数及各项样本量、中位数和 P95。

- `visibleMs` 从 Rust 提交激活到窗口呈现，`openedMs` 到宿主完成打开。两者用墙钟对齐，负时长或呈现晚于完成的异常样本计入 `clockErrors`。进程内的 `shellMs` 和 `prepareMs` 使用单调时钟。
- 统计限于到达窗口管理器的请求。预热时序和握手结果可查原始事件。窗口打开完成不能证明插件首帧已绘制或可以交互，外壳创建耗时也不能直接当作独占等待。S1 尚缺插件侧首帧及交互信号和每组 30 次发行版实测。

| 场景 | 重点指标 |
|---|---|
| Electron 未运行，快捷键直达 | 从激活到窗口可见、内容可操作的两段耗时 |
| 从搜索框选中后打开 | 预热提前量、按下 Enter 后等待、误预热次数 |
| Electron 已运行，目标插件首次打开 | 包校验、窗口创建、视图加载、握手耗时 |
| 同插件暖池命中 | 恢复耗时、剪贴板权限、首帧内容、焦点 |
| 取消打开、快速切换目标、后台空闲 | 残留窗口数、工作集、额外读盘量、实际退出时间 |

## 3. 全项目审查遗留问题

5 项 P1 和 7 项 P2 均已完成代码修改。原 P2-3 升为 P1-5，其余编号不变。问题栏描述修复前的表现。

2026-12-12 Windows 隔离发行构建的桌面验证覆盖以下场景。其余项目以各自回归用例为准，未对全部项目做端到端重启验收。

- P1-2 批量重命名接受 64 项，65 项在本地返回 `INVALID_INVOCATION`，前后 PID 均为 25884，未重连。
- P1-5 剪贴板 2.0.9 入池退订，恢复后重新订阅并收到新标记，复用 PID、窗口与视图，过期后重建。浏览器原生剪贴板权限由[会话测试](../electron/plugins/plugin-runtime-session.test.mjs#L30)覆盖，桌面测试只验证订阅链路。
- P2-5 准备期间关闭窗口，结果为取消，最近使用列表前后均为空，窗口已销毁。

| 编号 | 问题与证据 | 修复方案及回归验收 |
|---|---|---|
| [x] P1-1 | [历史索引读取失败会误删图片](../prototype/slint-launcher/src/clipboard_history.rs#L162) | 主索引不可读时暂停写入并重试。损坏时验证备份、隔离原件，保护备份未记录的原图和缩略图。使用[原子替换](../crates/webtools-ipc/src/state.rs#L593)，提交成功后再执行配额淘汰。 |
| [x] P1-2 | [本地 IPC 参数错误会走重连路径](../crates/webtools-ipc/src/session.rs#L581) | [选择](../crates/webtools-ipc/src/projection.rs#L389)和发送复用 [MAX_ITEMS = 64](../crates/webtools-ipc/src/contract.rs#L17)。先校验再获取请求所有权，单次拒绝并释放关联会话，传输中断后不重放已尝试的命令。 |
| [x] P1-3 | [图标刷新覆盖并发编辑](../electron/services/website-service.ts#L146)，已复现 | 在写入队列内取最新条目，核对原 URL 后仅写图标。并发改名、移动、换网址或删除时保留最新用户操作。 |
| [x] P1-4 | [SDK 依赖同级目录](../package.json#L28)，隔离安装报 ENOENT | 引用 [SDK 1.19.0 发行包](../vendor/webtools-plugin-sdk-1.19.0.tgz)，锁文件含 SHA-512 校验值。[README](../README.md#L38) 记录来源和升级流程。 |
| [x] P1-5 | [暖池恢复后浏览器剪贴板权限仍读取旧授权](../electron/plugins/plugin-runtime-session.ts#L56)，静态审查。默认配置下符合条件的插件可进入暖池，影响常用复用路径和 S7 验收。 | 权限检查与权限请求均通过回调读取当前实例授权，保留前台手势要求。验证首次允许、[入池撤权](../electron/plugins/web-plugin-runtime.ts#L700)、[恢复后换新授权](../electron/plugins/web-plugin-runtime.ts#L736)及授权取消后拒绝。复用原窗口和视图。 |
| [x] P2-1 | [抽样哈希漏记剪贴板文本](../prototype/slint-launcher/src/clipboard.rs#L1350)，已复现 | 文本和文件路径使用完整哈希，必要时比对内容。两段仅第 2 字符不同的 4096 字节文本均须保留。 |
| [x] P2-2 | [长查询跳过网址别名](../prototype/slint-launcher/src/index.rs#L1292)，[短查询的别名截断至 128 字符](../prototype/slint-launcher/src/search.rs#L491)，已复现 | 原有评分未命中时，[补查完整归一化网址](../prototype/slint-launcher/src/visual.rs#L483)，保留拼音键上限。覆盖 80、81 字符查询和 128、129 字符 URL，另测长路径尾部唯一词。 |
| [x] P2-4 | [开发热重载遗漏子窗](../electron/plugins/plugin-window-manager.ts#L1211)，静态审查 | 将业务子窗纳入重载完成条件，重载时阻止新增子窗。验证独立子窗关闭且新版可正常加载。 |
| [x] P2-5 | [窗口取消展示仍报告成功](../electron/plugins/plugin-window-manager.ts#L949)，静态审查 | 将取消结果传给激活服务。准备期间关闭或禁用时不得记录最近使用。 |
| [x] P2-6 | [第三方插件的 over 开放范围不明确](../electron/plugins/feature-registry.ts#L44) | [投影规则](launcher-development-boundaries.md#L17)将插件兜底位保留给宿主内置翻译，普通第三方候选即使带 over 也不会传入投影。本地应用目录行为不变。 |
| [x] P2-7 | [换网址后保留旧图标](../src/features/entries/EntryEditor.vue#L37)，服务层已复现 | 改 URL 时立即重置预览并丢弃旧请求结果。保存输入采用三态，同网址省略字段保留、显式 `null` 清空、有效图片替换。同步类型、IPC 校验及[保存逻辑](../electron/services/website-service.ts#L71)，清空时删除持久化字段。换址抓取失败显示首字，仅改名称保留图标。 |
| [x] P2-8 | [旧投影可能丢失翻译输入](../prototype/slint-launcher/src/visual.rs#L559)，静态审查 | 按稳定的内置翻译标识兼容缺少 over 的旧缓存。升级后首次翻译只显示一条且原文恰好传递一次。 |

### P1-1 索引恢复验收

- 首次创建前确认没有可恢复的索引或遗留图片。文件暂时不可读时停止覆盖和清理，保留现场并稍后重试。
- 确认内容损坏时隔离原件，验证 `.bak` 后再恢复。只允许已验证的主索引更新备份，避免恢复过程中以损坏内容覆盖可用备份。备份可能落后于图片写入，恢复时暂缓清理未引用图片，避免序号回退覆盖现存文件。
- 模拟文件占用、主索引损坏、主备均损坏和替换中断。检查原图、缩略图、可用备份和恢复后的下一次写入。

### P1-2 拒绝与重连验收

- [本地参数校验](../crates/webtools-ipc/src/session.rs#L620)失败时，普通调用返回 `INVALID_INVOCATION`，快速预览返回拒绝。[回执超时](../crates/webtools-ipc/src/session.rs#L2057)仍通过传输错误路径处理。
- [已连接命令](../prototype/slint-launcher/src/host_runtime.rs#L1323)和[重连后待执行命令](../prototype/slint-launcher/src/host_runtime.rs#L1242)遇到传输错误均释放请求并丢弃已尝试的操作。耗尽预算后等待新命令，避免下一次激活与监管线程退出发生竞争。
- 64/65 项桌面验证中 Electron PID 保持不变，拒绝后的待交接请求已清空。自动化覆盖已发送后管道断开、启动失败重试耗尽及下一次请求。
- 2026-12-17 [完整回执超时测试](../prototype/slint-launcher/src/host_runtime.rs#L627)通过。测试对端收到调用后保持命名管道连接但不回复，30 秒后得到 `ack timeout`，清理后无剩余所有权、仅一个匹配的 `SessionEnded`，原管道无重复调用。事件计数不代表屏幕实际提示次数，后者未实测。
- 此用例需等待生产超时，默认跳过。单独执行 `cargo test --locked -p slint-launcher delivered_invoke_ack_timeout_releases_request_and_ends_session_once -- --ignored`。

## 4. 后续维护

- [x] [共用协议样本](../tests/fixtures/feature-boundaries.json)由 [Rust 测试](../crates/webtools-ipc/tests/feature_boundaries.rs)和 [TypeScript 与 SDK 集成测试](../tests/plugin-sdk-integration/feature-boundaries.test.mjs)读取。覆盖 UTF-8 字节边界、0/1/64/65 项文件、可选字段及缺少 `over` 的旧投影。原生入口按 300/3000 字节限长，宿主限制整条消息大小，SDK 校验内部上下文，样本分别记录各层预期。发送前拒绝显式为空的可选对象和缺少选中文本或含额外字段的快速预览请求。
- [x] 用同一套生命周期测试覆盖冷启动、展示中取消、暖池恢复、禁用、热重载和退出。明确哪个组件负责结束请求和释放窗口。
  - **覆盖范围（2026-12-17）**：新增跨组件统一生命周期测试 [plugin-lifecycle-matrix.test.mjs](../electron/plugins/plugin-lifecycle-matrix.test.mjs)，与既有模块级测试（[plugin-window-manager.test.mjs](../electron/plugins/plugin-window-manager.test.mjs)、[web-plugin-runtime.test.mjs](../electron/plugins/web-plugin-runtime.test.mjs)、[plugin-development.test.mjs](../electron/plugins/plugin-development.test.mjs)、[feature-activation.test.mjs](../electron/services/feature-activation.test.mjs)、[feature-invocation-service.test.mjs](../electron/services/feature-invocation-service.test.mjs)、[idle-quit-controller.test.mjs](../electron/services/idle-quit-controller.test.mjs)）协同覆盖上述六类场景（冷启幂等与单次创建、冷启及暖池恢复展示中取消、暖池单槽位复用与授权轮换、禁用同时清理活跃窗口/暖池/在途请求、开发热重载释放业务子窗与隔离旧回调、统一退出链路释放窗口/定时器/监听器/未完成请求并放行空闲退出）；其中暖池恢复展示中取消复现并修复了 [plugin-window-manager.ts](../electron/plugins/plugin-window-manager.ts#L985-L995) 在 `prepareForShow`/`presentWarmWindow` 取消后未调 `closeEntry(pooled)` 导致窗口残留阻塞空闲退出的缺陷。注：该矩阵为 Electron 主进程侧自动化契约回归（`BrowserWindow` 为 mock），不包含真实 Chromium 渲染进程与真机性能采样。
  - **组件职责归属（以当前源码为准）**：
    - **窗口创建、隐藏、业务子窗与销毁**：`PluginWindowManager`（[plugin-window-manager.ts](../electron/plugins/plugin-window-manager.ts)）拥有主插件窗口、业务子窗口、暖池单槽位与 TTL 定时器；所有取消、禁用、热重载失败与 `closeAll()` 均通过幂等 `closeEntry()` 释放窗口并通知 `onSurfacesChanged`。
    - **运行时初始化、Bridge、订阅与销毁**：`WebPluginRuntime`（[web-plugin-runtime.ts](../electron/plugins/web-plugin-runtime.ts)）与 `PluginRuntimeSession`（[plugin-runtime-session.ts](../electron/plugins/plugin-runtime-session.ts)）拥有 `WebContentsView`、私有 Bridge、`prepareForShow`、剪贴板/生命周期订阅及持久 Partition 连接清理；`suspendToPool()` 负责零权限入池与退订，`resumeFromPool()` 负责复用原 View/Bridge 并恢复订阅，`close()` 负责撤销运行时授权与清理会话连接。
    - **权威授权、禁用与热重载撤销**：已安装插件由 `PluginManager`（[plugin-manager.ts](../electron/plugins/plugin-manager.ts)）的 `authorizeWebFeature()` 签发 `WebFeatureAuthority`，`setEnabled(false)` / `stop()` / `beginIntent()` 负责同步撤销授权并调用 `closeFeatureWindows()`；开发态由 `PluginDevelopmentService`（[plugin-development.ts](../electron/plugins/plugin-development.ts)）与 `PluginWindowManager.beginDevelopmentReload()` 负责在替换前撤销旧授权、关闭旧运行时与业务子窗。
    - **激活请求生命周期与结束**：`FeatureActivationService` + `FeaturePresentationRouter`（[feature-activation.ts](../electron/services/feature-activation.ts)）负责单次激活 `activationInFlight` 计数与暖池 `reuseVerifiedRuntime` 校验回退；`FeatureInvocationService`（[feature-invocation-service.ts](../electron/services/feature-invocation-service.ts)）负责按 `requestId` 幂等去重、取消中断（`cancel`/`clearSession`）并唯一结束调用请求返回 `accepted`/`completed`/`cancelled`/`rejected`/`failed`；Rust 侧 [host_runtime.rs](../prototype/slint-launcher/src/host_runtime.rs#L1902) 与 [app.rs](../prototype/slint-launcher/src/app.rs#L2797) 仅在 `accepted`/`completed` 时触发 `HostEvent::FeatureLaunched` 记录最近使用。
    - **空闲退出判定与协作退出**：Electron 侧由 `main.ts` 的 `canQuitIdleElectronHost()`（校验 `electronHostReady && !quitting && !hostOwnership.hasOwnership && activationInFlight === 0 && !pluginWindows.hasSurfaces && !translationWindow.hasSurface && !pluginCommands.hasActiveWork && managerWindow` 已销毁）配合 `IdleQuitController`（[idle-quit-controller.ts](../electron/services/idle-quit-controller.ts)）判定宽限期退出；Rust 侧由 `webtools_ipc::cooperative_shutdown` 与 [session.rs](../crates/webtools-ipc/src/session.rs) / [host_runtime.rs](../prototype/slint-launcher/src/host_runtime.rs) 负责有界协作退出握手与 Job 回收。
  - 并发接管回归覆盖同一窗口的两次激活。旧请求取消时，只有仍负责本次暖池恢复的请求才能关闭窗口。相同请求 ID 在执行中复用同一个 Promise，窗口只展示一次。
- [x] 为持久化模块统一约定读取失败处理、备份恢复、原子替换和队列内合并。为故障恢复与并发写入增加[回归测试](../electron/services/persistence.test.mjs)。
  - [普通数据](../electron/services/data-store.ts)的加载和更新在同一实例内串行，修改基于上次成功提交的快照。仅将 `ENOENT` 视为缺失。更新前保存上一版有效数据到 `.bak`，迁移时保留 `.v1.bak`。主文件损坏时先保留原始字节，有有效备份则恢复，无备份则重建默认值。两份均损坏、读取失败或主文件版本过新时停止写入。
  - 普通数据和[密钥](../electron/services/secret-store-core.ts)共用[同目录临时文件写入、同步、重命名替换](../electron/services/atomic-file.ts)。每个文件独立替换，密钥不额外备份。密钥文件损坏时拒绝覆盖。[插件注册表](../electron/plugins/plugin-registry.ts)读失败时中止，内容损坏时保留原始字节，按禁用且无授权的规则重建。
- [x] 逐步拆分 app.rs、visual.rs、host_runtime.rs、session.rs、index.rs 和 TranslationApp.vue。优先隔离进程监管、查询排序、选区捕获与翻译请求，保持重构和性能改动分批验证。
  - **2026-12-17 纯结构职责拆分**（保持所有公开 API、IPC 协议、窗口/焦点/Job 行为与 UI 样式不变）：
    - [index.rs](../prototype/slint-launcher/src/index.rs)：拆出 [index/matching.rs](../prototype/slint-launcher/src/index/matching.rs)（搜索匹配、高亮范围、打分与中文名称排序）与 [index/discovery.rs](../prototype/slint-launcher/src/index/discovery.rs)（Windows 系统设置清单与本地应用发现），主文件保留索引数据模型、快照合并、启动与全局刷新。
    - [visual.rs](../prototype/slint-launcher/src/visual.rs)：拆出 [visual/ranking.rs](../prototype/slint-launcher/src/visual/ranking.rs)（查询排序权重与内置命令）、[visual/results.rs](../prototype/slint-launcher/src/visual/results.rs)（搜索与剪贴板结果展示模型）、[visual/windowing.rs](../prototype/slint-launcher/src/visual/windowing.rs)（Win32 窗口定位、无动画/无抢焦 hook、显窗交接与面板布局）与 [visual/capture.rs](../prototype/slint-launcher/src/visual/capture.rs)（活动窗口上下文探测与选区捕获），主文件保留 `Target` 枚举与精确重导出。
    - [app.rs](../prototype/slint-launcher/src/app.rs)：拆出 [app/query.rs](../prototype/slint-launcher/src/app/query.rs)（搜索查询、选择保留、剪贴板胶囊与文件结果）、[app/capture.rs](../prototype/slint-launcher/src/app/capture.rs)（选区捕获、外部窗口目标、Launcher/Panel 显隐与面板动作）与 [app/host_events.rs](../prototype/slint-launcher/src/app/host_events.rs)（宿主会话与预热、命令分发、窗口交接与事件泵消费），主文件保留单实例保护、状态结构、设置同步、回调绑定与入口。
    - [host_runtime.rs](../prototype/slint-launcher/src/host_runtime.rs)：拆出 [host_runtime/supervisor.rs](../prototype/slint-launcher/src/host_runtime/supervisor.rs)（进程监管循环、建连重连与协作退出）、[host_runtime/dispatch.rs](../prototype/slint-launcher/src/host_runtime/dispatch.rs)（命令合并、所有权清理与请求执行）与 [host_runtime/handlers.rs](../prototype/slint-launcher/src/host_runtime/handlers.rs)（UI 回调处理器、投影/结果事件转发与 MCP 泵驱动），主文件保留公开事件/命令、`HostRuntime` 入口与回归测试。
    - [session.rs](../crates/webtools-ipc/src/session.rs)：拆出 [session/requests.rs](../crates/webtools-ipc/src/session/requests.rs)（插件/页面/翻译调用、所有权同步、MCP 异步请求与响应等待）、[session/shutdown.rs](../crates/webtools-ipc/src/session/shutdown.rs)（协作退出握手、有界写入与退出专用分发）与 [session/dispatch.rs](../crates/webtools-ipc/src/session/dispatch.rs)（常规泵、入站协议分发与载荷校验），主文件保留公开契约、`HostOwnership`、`HostSession` 结构定义、构造与 `Drop`。
    - [TranslationApp.vue](../src/features/translation2/TranslationApp.vue)：提取 [useTranslationRequest.ts](../src/features/translation2/useTranslationRequest.ts)（翻译请求、取消、自动翻译防抖与签名去重）、[useTranslationWorkspace.ts](../src/features/translation2/useTranslationWorkspace.ts)（工作区串行持久化、服务切换与网站提供商显隐/拖拽/键盘排序）、[useImportedTranslationServices.ts](../src/features/translation2/useImportedTranslationServices.ts)（自定义 JSON API 导入/测试/保存/编辑/删除）与 [translation2-provider-cards.ts](../src/features/translation2/translation2-provider-cards.ts)（卡片展示投影），组件保留模板、样式、Tab/ResizeObserver 协调与生命周期清理。
