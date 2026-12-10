# 宿主剪贴板采集零延迟与插件首帧图像渲染优化计划

- **日期**：2026-12-07
- **关联主仓库**：`D:\SystemDefault\Desktop\webtools-rs`
- **示例验证插件仓**：`D:\SystemDefault\Desktop\PluginPlacementArea\webtools-clipboard`
- **参考对照**：uTools 逆向机制分析（主进程预采集、内容寻址 Blob URL 内存缓存、零 Base64 膨胀）
- **前序基线**：Phase 4 限时暖池（`20s / 90s`）+ 通用 `lifecycle.onPrepareShow` 呈窗前同步屏障已完成（文本/文件/图片 `warm_reopen_p50 = 37.05 ms`，但真机快手复制仍存在宿主采集防抖竞态、现算缩略图与首帧 16ms「正在加载图像…」闪烁、同步写 740KB 格式化 JSON 等瓶颈）

---

## 1. 目标与平台级收益

本次改造在**严格守住既有架构不变量**（Native 常驻、Electron 按需、异步权限桥、暖池 Zero-Authority 全吊销、不引入同步阻塞 IPC）的前提下，一次性解决开发剪贴板插件暴露出的 4 类平台级与插件范式瓶颈，让后续所有依赖剪贴板/图像/本地存储的有状态插件直接受益：

1. **消除“复制完立刻打开，宿主自己还没采完”的物理时间差**（平台级通用收益）：任何调用 `clipboard.history` 的插件在复制后 10 ms 内唤起，均可拿到刚复制的内容。
2. **消除“打开窗口时现算缩略图”的 CPU/IO 抖动**（平台级通用收益）：任何调用 `clipboard.readHistoryImage(seq, { thumbnail: true })` 的插件，读取缩略图从 `20–50 ms` 降至 `< 2 ms`。
3. **消除图片首帧 16ms「正在加载图像…」占位闪烁与 Base64 膨胀**（插件开发范式）：建立 `Uint8Array -> Blob URL` 内容寻址缓存 + 首屏同步水合标准写法。
4. **消除呈窗热路径上的大 JSON 同步格式化写盘阻塞**（插件开发范式）：首帧内存先行渲染、紧凑 JSON 异步防抖落盘 + 退出强刷。

---

## 2. 架构设计要点

### 2.1 Rust 宿主：查询前按需 Flush 采集
- [clipboard.rs](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/clipboard.rs#L1114-L1267) 当前采用 `mpsc::channel` + 无条件 `thread::sleep(45ms)`，导致 `GetClipboardSequenceNumber()` 虽已更新、但历史尚未入库。
- 改为 `Arc<(Mutex<CaptureWorkerState>, Condvar)>` 协同：
  - 正常复制仍保持 `45 ms` 防抖合并，空闲 `0% CPU`；
  - 暴露 `pub fn flush_pending_capture(timeout: Duration)`：通过 `0 ms` 的 `GetClipboardSequenceNumber()` 核对系统序列号；若无新内容且未处于采集中则 **`0 ms` 立刻返回**；若有未落盘更新或正在采集，立即唤醒采集线程跳过剩余防抖，最多有界等待 `120 ms` 至该条落盘后返回（超时安全放行不卡死 Pipe）。
- 在 [host_runtime.rs#L1200-L1215](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/host_runtime.rs#L1200-L1215) 处理 `ClipboardHistoryRequest::Query` 前调用 `flush_pending_capture(Duration::from_millis(120))`。

### 2.2 Rust 宿主 + Electron：采集当下预生成 280px 缩略图并直读
- [clipboard.rs#L822-L922](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/clipboard.rs#L822-L922) 的 `decode_and_save_png` 已经通过 WIC 算出 280px `preview_rgba`，并内置 `encode_rgba_as_png`——此前存历史时直接丢弃了该缩略图。
- 改为在落盘原图 `images/<seq:010>.png` 时，同步将 `preview_rgba` 编码写入 `images/<seq:010>.thumb.png`（约 `10–30 KB`）：
  - [clipboard_history.rs](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/clipboard_history.rs)：`ClipboardHistoryRecord` 增加可选字段 `thumb_file: Option<String>`（向后兼容旧 `index.json`）；配额淘汰与 `prune_orphan_images()` 同步清理 `.thumb.png`，无孤立文件泄漏。
  - [host_runtime.rs#L1216-L1222](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/host_runtime.rs#L1216-L1222)：`ResolveImageFile` 响应新增可选字段 `thumbFileName`（零破坏兼容旧客户端）。
  - [native-manager-commands.ts#L131-L151](file:///D:/SystemDefault/Desktop/webtools-rs/electron/services/native-manager-commands.ts#L131-L151)：安全文件名白名单从 `/^\d{1,20}\.png$/` 精确扩展为 `/^\d{1,20}(?:\.thumb)?\.png$/`（延续 `lstat` 非符号链接、`realpath` 目录归属、12MB 上限与 PNG 8 字节魔数 5 重校验）。
  - [main.ts#L1339-L1360](file:///D:/SystemDefault/Desktop/webtools-rs/electron/main.ts#L1339-L1360)：当 `thumbnail === true` 时优先直读 `meta.thumbFileName`（零解码、零 `nativeImage.resize`）；旧历史无 `.thumb.png` 时无缝回退原 `resize(280)`。

### 2.3 剪贴板插件：Blob URL 内容寻址缓存 + 首屏同步水合 + 异步紧凑落盘
- [preload/index.ts](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/preload/index.ts) & [clipboard-core.cjs](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/assets/clipboard-core.cjs)：
  - 暴露 `getImageBytes(id): Uint8Array | null`（直接返回磁盘 PNG 字节，免去 Base64 33% 膨胀）；
  - `_save()` 去掉 `JSON.stringify(..., null, 2)` 格式化缩进（压缩 ~35% 体积并显著加速序列化）；
  - `ingestHostBatch` 支持 `deferSave: true`：内存中立刻合并排序、触发 `_emit()` 供 Vue 提交首帧 DOM，磁盘写入延后 `80 ms` 节流合并执行；暴露 `flushSave()` 供 `beforeunload` / `onBeforeUnmount` 及强一致写操作（收藏/删除/清空）同步落盘。
- [App.vue](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/web/src/App.vue)：
  - 维护按 `imageFile`（内容 SHA-256）寻址的 `blobUrlByFile` Map，调用 `URL.createObjectURL(new Blob([bytes], { type: 'image/png' }))`，升级替换或卸载时调用 `URL.revokeObjectURL` 防内存泄漏；
  - 新增 `hydrateTopImagesSync(list, 6)`：在 `onMounted` 首帧及 `onPrepareShow` `await nextTick()` **之前**同步把首屏前 6 张图片装入 `imageCache`（其余仍异步分批加载），彻底消灭 16ms 定时器造成的「正在加载图像…」占位闪烁。

---

## 3. 分阶段实施任务（严格按依赖顺序）

### Task 1：Rust 宿主实现剪贴板查询前按需 Flush 采集
- **依赖**：无
- **改动文件（`D:\SystemDefault\Desktop\webtools-rs`）**：
  - [prototype/slint-launcher/src/clipboard.rs](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/clipboard.rs)：`CaptureWorkerState` + `Condvar` 替代 `mpsc` + `thread::sleep`，实现 `flush_pending_capture(timeout: Duration)` 与单元测试（覆盖无待采 0ms 直返、防抖期被 flush 立即唤醒落盘、超时有界返回）。
  - [prototype/slint-launcher/src/host_runtime.rs](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/host_runtime.rs)：`ClipboardHistoryRequest::Query` 调用 `flush_pending_capture(Duration::from_millis(120))`。
- **验证**：`cargo test --manifest-path prototype\Cargo.toml -p slint-launcher`。

### Task 2：Rust 预生成 280px 缩略图与 Electron 零解码直读
- **依赖**：Task 1
- **改动文件（`D:\SystemDefault\Desktop\webtools-rs`）**：
  - [prototype/slint-launcher/src/clipboard.rs](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/clipboard.rs)：采集图片时用既有 `encode_rgba_as_png` 产出缩略图字节传给 `clipboard_history`。
  - [prototype/slint-launcher/src/clipboard_history.rs](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/clipboard_history.rs)：`thumb_file` 原子写盘、配额/孤立文件双清理、`resolve_image_file_with_thumb(seq)` 及单元测试。
  - [prototype/slint-launcher/src/host_runtime.rs](file:///D:/SystemDefault/Desktop/webtools-rs/prototype/slint-launcher/src/host_runtime.rs)：`ResolveImageFile` 返回 `{ fileName, thumbFileName, imagesDir }`。
  - [electron/services/native-manager-commands.ts](file:///D:/SystemDefault/Desktop/webtools-rs/electron/services/native-manager-commands.ts) & [native-manager-commands.test.mjs](file:///D:/SystemDefault/Desktop/webtools-rs/electron/services/native-manager-commands.test.mjs)：白名单放行 `<digits>.thumb.png` 并测试拒绝路径穿越/双后缀/symlink。
  - [electron/main.ts](file:///D:/SystemDefault/Desktop/webtools-rs/electron/main.ts)：`readClipboardHistoryImage(seq, true)` 优先直读 `thumbFileName`，缺失时回退 `nativeImage.resize(280)`。
- **验证**：`cargo test --manifest-path prototype\Cargo.toml --workspace` + `pnpm run typecheck` + `pnpm test`。

### Task 3：剪贴板插件 `Blob URL` 缓存、首屏同步水合与紧凑异步落盘
- **依赖**：Task 2
- **改动文件（`D:\SystemDefault\Desktop\PluginPlacementArea\webtools-clipboard`）**：
  - [assets/clipboard-core.cjs](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/assets/clipboard-core.cjs)：新增 `getImageBytes(id)`；`_save()` 切换紧凑 JSON；`ingestHostBatch` 支持 `deferSave` 80ms 节流异步落盘 + `flushSave()` 强刷。
  - [preload/index.ts](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/preload/index.ts) & [web/src/types.ts](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/web/src/types.ts)：透传 `getImageBytes`、`flushSave` 与 `ingestHostBatch(items, options)`。
  - [web/src/sync-controller.ts](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/web/src/sync-controller.ts) & [web/src/App.vue](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/web/src/App.vue)：`onPrepareShow` 传 `deferSave: true`；引入按 `imageFile` 缓存的 `Blob URL` 与 `URL.revokeObjectURL` 回收；`hydrateTopImagesSync(list, 6)` 在 `nextTick()` 前同步填满首屏图片缓存；`beforeunload` / `onBeforeUnmount` 调 `flushSave()`。
  - [manifest.json](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/manifest.json)：版本升至 `2.0.7`。
  - [tests/clipboard-store.test.mjs](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/tests/clipboard-store.test.mjs) & [tests/clipboard-sync-controller.test.mjs](file:///D:/SystemDefault/Desktop/PluginPlacementArea/webtools-clipboard/tests/clipboard-sync-controller.test.mjs)：覆盖紧凑持久化、`deferSave` + `flushSave()`、双实例合并与 `getImageBytes`。
- **验证**：`pnpm run typecheck && pnpm test && pnpm run build && pnpm run validate` 并打包输出 `webtools-clipboard-2.0.7.wtplugin`（不覆盖旧包）。

### Task 4：全量门禁、隔离打包 CDP 首帧实测与再打包交付
- **依赖**：Task 1–3
- **执行项**：
  1. `webtools-rs` 跑通 `pnpm run package:win`（含 `toolchain:check`、`typecheck`、`pnpm test`、`cargo test --locked --workspace`、Release 编译与 NSIS 安装/覆盖/自卸载冒烟）。
  2. 升级并执行隔离 Named Pipe + CDP 实测脚本（同时验证预生成 `.thumb.png` 直读路径与真实 `1.15 MB` PNG）：
     - **新增硬断言**：图片轮次在 `presented` `0 ms` 首帧快照中 **`hasImageLoadingPlaceholder === false`**（不再出现「正在加载图像…」）且首条卡片 **`<img src="blob:...">` 已就绪**；
     - 文本 / 文件 / 图片 6/6 轮首帧第 1 行即最新条目、不自动聚焦搜索框、无重复项、`win/webview/bridge/mat = 0/0/0/0`；
     - 汇报真实 `prepare_show_ms` 与 `warm_reopen_ms` P50/P90 对比改善。
  3. 更新 [docs/phase4-manual-acceptance.md](file:///D:/SystemDefault/Desktop/webtools-rs/docs/phase4-manual-acceptance.md) 配套版本与验证项（不自动 `git commit` / `git push`）。

---

## 4. 整体验证判据

| 层次 | 验证目标 | 过关判据 |
| --- | --- | --- |
| Rust 宿主 | `cargo test --locked --workspace` | 0 失败；含 `flush_pending_capture`、`thumb_file` 预生成与孤立缩略图清理单测 |
| Electron 宿主 | `pnpm run toolchain:check && pnpm run typecheck && pnpm test` | 0 失败；含 `.thumb.png` 白名单与安全边界单测 |
| 剪贴板插件 2.0.7 | `typecheck && test && build && validate` + `pack` | 0 失败，产出独立 `webtools-clipboard-2.0.7.wtplugin` |
| 隔离打包 CDP 实测 | 隐藏期新增文本 / 文件 / `1.15 MB` 图片（带预生成 `.thumb.png`） | 6/6 轮 `0 ms` 首帧第 1 行即最新条目；图片轮次 **无「正在加载图像…」** 且首帧含 `blob:` `<img>`；不自动聚焦搜索框；图片轮次 `prepare_show_ms` 较 2.0.6 显著下降（目标 `< 15 ms`） |
| 安装包冒烟 | `pnpm run package:win` 全部 5 步 | 隔离安装 / 覆盖升级 / 自卸载 **PASS** |

---

## 5. 回滚策略

1. **Rust 缩略图与 Flush 解耦**：`thumb_file` 与 `thumbFileName` 为纯可选字段，旧 `index.json` 与旧 Electron 自动回退原逻辑；回滚只需 `git revert` 对应提交，不破坏任何 `%APPDATA%\Nook\clipboard-history` 既有数据。
2. **插件包独立版本交付**：产出独立 `webtools-clipboard-2.0.7.wtplugin`，保留旧版备份与旧 `.wtplugin`，若需回退直接重装旧包即可，紧凑 JSON 与原美化 JSON 100% 互通兼容。
