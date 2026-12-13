# WebTools 启动性能与项目修复清单

审查基于 2026-12-12 的 `38ceb94` 和当时的工作区。修改前已保存本地回退点 `8919af9`。勾选表示已有代码实现，实机验证和性能验收单独记录。

## 推荐执行顺序

| 阶段 | 工作 | 完成条件 |
|---|---|---|
| 1. 固定测试版本 | 已保存修改前的工作区。P1-4 将 SDK 1.18.0 固定为仓库内的发行包。 | 已在无相邻 SDK 目录的隔离环境通过离线冻结安装（跳过生命周期脚本）和工具链检查。发行基线还需记录修复版提交、插件版本和构建参数。 |
| 2. 修复稳定性问题 | P1 和 P2 的代码修复均已落地，见第 3 节。 | 补充真实桌面验证，观察本地参数拒绝前后 Electron PID、暖池恢复后原生剪贴板权限和快速切换期间的最近使用记录。 |
| 3. 建立基线并逐项对照 | 先做 S1，再单独验证 S2 和 S6。 | 每项与相同基线对照，每组至少 30 次。保留单项结果后再测组合效果。 |
| 4. 按测量结果选做 | 评估 S4、S5、S7。S3 仅在外壳独占等待达到试验门槛后评估。 | 记录每项保留或放弃的依据，再分批推进第 4 节的重构。 |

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
- [ ] **S2 消除未订阅插件的等待。** 先完成 P1-4，再联动宿主与 SDK。插件完成首屏所需的异步挂载和生命周期注册后，显式上报初始化完成及是否需要 `onPrepareShow`。仅在当前实例明确声明无需回调时立即放行。不得根据桥接就绪或暂未收到订阅推断无回调。
  - 已订阅时等待匹配的 `prepareId` 回执，保留超时保护。旧 SDK 或未明确上报的实例沿用现有有界等待。覆盖 Vue `onMounted`、动态导入后注册、旧实例迟到回执、超时、关闭、取消及暖池恢复，检查旧帧、闪烁和重复进入。

**隔离测量**　[冷启调用](../electron/plugins/plugin-window-manager.ts#L1129) 传入 120 ms 订阅等待和 260 ms 回执超时，[运行时](../electron/plugins/web-plugin-runtime.ts#L630) 将订阅定时器上限设为 100 ms。在 Node 中提取原函数并模拟未订阅的就绪运行时，五次耗时为 114.37、109.43、113.62、111.41、105.09 ms，中位数 111.41 ms。零等待对照一次为 0.02 ms。只有未订阅或晚订阅的路径涉及这段等待，完整窗口的收益还需实测。

- [ ] **S6 减少后台任务抢占。** [后台加载](../electron/plugins/plugin-manager.ts#L378)已逐包让出事件循环，仍与前台授权共用[串行队列](../electron/plugins/managed-fs.ts#L8)。先区分前台耗时来自正在处理的包，还是尚未开始的后台请求。仅在后一种情况下尝试让后台提交下一包前先检查前台等待情况。
  - 不打断在途校验，不越过安装、更新、禁用、授权撤销等状态变更。保持同一插件的操作顺序。验证连续打开插件时前台排队 P95、后台最终完成时间和禁用后无法激活。若等待主要来自在途任务，优先评估 S4。

### 第二批，按基线结果选择

- [ ] **S4 缩短授权与创建视图之间的串行等待。** 分别计时队列等待、归档读取、SHA-256、解包、落盘校验、Session 获取和 Node preload 路径解析。只并行互不依赖的 Session 准备与路径解析，保留授权复查、路径校验和撤销处理。只有实测解包或哈希阻塞主线程时才评估工作线程，用大小包对照计入线程启动和数据传递开销。
- [ ] **S5 从进程预热扩展到目标包预读。** 保持已有进程预热时机。仅在选中目标稳定后，以 100–150 ms 作为试验起点，复用 [Rust 低优先级预读](../prototype/slint-launcher/src/prefetch.rs)，只将一个已安装插件的归档读入系统页缓存，目标切换即取消。不执行插件代码，不提前授权，不跳过激活校验。分别对比冷缓存和热缓存下的命中率、额外读盘量、输入延迟和首次交互时间。快捷键直达单独测试，无可重复收益时不启用。
- [ ] **S7 按数据调整保留时间。** 先通过 P1-5 的暖池权限回归。保留 20 秒上限与 90 秒默认宽限期作为对照，分开统计暖池命中率、仅复用 Electron 的比例、空闲内存和实际退出时间。只有收益明显才调整，内存紧张时优先回收闲置窗口，始终保留空闲退出机制。

### 条件试验，默认暂缓

- [ ] **S3 提前创建通用插件外壳。** 当前[外壳与执行视图已经并行加载](../electron/plugins/plugin-window-manager.ts#L1124)。建议只在 S1 测得普通插件冷启时，外壳创建给首次可交互增加的独占等待中位数达到 **80 ms** 后试验。该值是试验门槛，尚无端到端实测。计算时扣除与视图加载重叠的耗时，单列窗口交接和插件准备等待。
  - 可扩展 [Rust 启动提示](../prototype/slint-launcher/src/host_runtime.rs#L929)，只为明确的普通窗口请求预建一个隐藏外壳。命令、`frameless`、`floatingDirect` 和类型不明的请求绕过预建。授权后再次核对目标、样式和尺寸。取消、目标变化、超时、授权失败和退出时销毁未使用的外壳。验收焦点、残留窗口数、内存和空闲退出时间。

## 启动目标：双口径定义

暖池命中按 P50 分别验收。内部 trace 用于判断启动逻辑是否退化，外部可见用于评估用户等待窗口出现的时间。两项都是硬门槛，不能用外部耗时对比内部的 25 ms 目标。

| 口径 | 指标名 | 起点 | 终点 | 当前值 | 目标 |
|---|---|---|---|---|---|
| 内部 trace | `warm_reopen_ms` | `plugin-authorize-start` | `target-window-presented` | **42.32 ms**（阶段 B2，另计剥离 `prepare` 的宿主耗时 33.27 ms），S1 为 63.50 ms（2026-12-12），暖池计划 Phase 4 为 15.93 ms（2026-12-06） | ≤ 25 ms |
| 外部可见 | `visibleMs`（验收定义） | Rust 提交激活 | Windows 窗口显示事件 `EVENT_OBJECT_SHOW` | **31.71 ms**（阶段 B2），S1 为 54.53 ms（事件复算） | ≤ 80 ms |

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

5 项 P1 和 7 项 P2 均已完成代码修改。原 P2-3 升为 P1-5，其余编号不变。问题栏描述修复前的表现。回归使用临时目录、真实 Windows 命名管道、模拟的 Electron 窗口和权限处理器，尚未完成真实桌面交互和端到端重启验收。

| 编号 | 问题与证据 | 修复方案及回归验收 |
|---|---|---|
| [x] P1-1 | [历史索引读取失败会误删图片](../prototype/slint-launcher/src/clipboard_history.rs#L162) | 主索引不可读时暂停写入并重试。损坏时验证备份、隔离原件，保护备份未记录的原图和缩略图。使用[原子替换](../crates/webtools-ipc/src/state.rs#L593)，提交成功后再执行配额淘汰。 |
| [x] P1-2 | [本地 IPC 参数错误会走重连路径](../crates/webtools-ipc/src/session.rs#L581) | [选择](../crates/webtools-ipc/src/projection.rs#L389)和发送复用 [MAX_ITEMS = 64](../crates/webtools-ipc/src/contract.rs#L17)。先校验再获取请求所有权，单次拒绝并释放关联会话，传输中断后不重放已尝试的命令。 |
| [x] P1-3 | [图标刷新覆盖并发编辑](../electron/services/website-service.ts#L146)，已复现 | 在写入队列内取最新条目，核对原 URL 后仅写图标。并发改名、移动、换网址或删除时保留最新用户操作。 |
| [x] P1-4 | [SDK 依赖同级目录](../package.json#L28)，隔离安装报 ENOENT | 引用 [SDK 1.18.0 发行包](../vendor/webtools-plugin-sdk-1.18.0.tgz)，锁文件含 SHA-512 校验值。[README](../README.md#L38) 记录来源提交和升级流程。 |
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

- [本地参数校验](../crates/webtools-ipc/src/session.rs#L596)失败时，普通调用返回 `INVALID_INVOCATION`，快速预览返回拒绝。[回执超时](../crates/webtools-ipc/src/session.rs#L1869)仍通过传输错误路径处理。
- [已连接命令](../prototype/slint-launcher/src/host_runtime.rs#L1247)和[重连后待执行命令](../prototype/slint-launcher/src/host_runtime.rs#L1166)遇到传输错误均释放请求并丢弃已尝试的操作。耗尽预算后等待新命令，避免下一次激活与监管线程退出发生竞争。
- 已覆盖 64 项选择与发送、65 项本地拒绝、已发送后管道断开、启动失败重试耗尽及下一次请求。待补完整回执超时、真实 Electron PID、提示次数和窗口交接验证。

## 4. 后续维护

- [ ] 为 Rust、TypeScript、插件 SDK 共用一组协议边界样本，优先覆盖文本字节数、文件数量、可选字段和旧缓存。
- [ ] 用同一套生命周期测试覆盖冷启动、展示中取消、暖池恢复、禁用、热重载和退出。明确哪个组件负责结束请求和释放窗口。
- [ ] 为持久化模块统一约定读取失败处理、备份恢复、原子替换和队列内合并。为故障恢复与并发写入增加测试。
- [ ] 逐步拆分 app.rs、visual.rs、host_runtime.rs、session.rs、index.rs 和 TranslationApp.vue。优先隔离进程监管、查询排序、选区捕获与翻译请求，保持重构和性能改动分批验证。
