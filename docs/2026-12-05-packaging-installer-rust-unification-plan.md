# WebTools 打包与安装流程统一优化计划（正式版去预览化 + 纯 Rust 工具链）

**日期：** 2026-12-05  
**目标仓库：** `D:\SystemDefault\Desktop\webtools-rs`  
**阶段状态：** 已完成 Phase A / B / C 实现与本地全量验证（待人工验收与 checkpoint 提交）

---

## 1. 背景与现状审计结论

当前 `webtools-rs` 已将 NativeHost 从 WPF 迁移至 Rust/Slint，但打包、更新与安装链路仍沿用旧仓库的 PowerShell + C# (.NET 10) + NSIS 骨架，导致以下断层：

1. **名称与发布入口停留在“预览态”**
   - `package.json` 的 `package:win` 指向仅打包便携压缩包的 `scripts/build-rust-preview.ps1`，产物名为 `WebTools.NativeHost.Rust.exe` 与 `WebTools-Rust-Integration-Preview.zip`。
   - `scripts/build-native-production.ps1` 默认 `-NativeHost "wpf"`，会调用已不存在的 `native\WebTools.NativeHost.Checks` 与 `native\WebTools.NativeHost`，在当前仓库无法直接执行正式安装器构建。
   - `scripts/native-production.nsi` 仍包含 `WEBTOOLS_RUST_HOST_PREVIEW` 分支（默认装入 `WebTools-Rust-Preview`、写入 `.phase4f-test-install`、创建 `WebTools Rust Preview.lnk`）。
   - `prototype/slint-launcher/ui/launcher.slint`、`app.rs`、`visual.rs` 及对应测试中窗口标题仍为 `"WebTools Launcher Replica"`；`startup.rs` 单测仍引用 `WebTools.NativeHost.Rust.exe`。
2. **工具链分裂（Rust + Node + .NET 10 C#）**
   - 主宿主已是 Rust，Manager 是 Electron，但安装辅助工具 `native/WebTools.UpdateHelper` 仍使用 .NET 10 C# 并以 `--self-contained true` 单文件发布，打包和运行时都要携带完整 .NET 运行时并要求构建机安装 .NET 10 SDK。
3. **协作退出与更新管道尚未在 Rust 宿主打通**
   - `electron/main.ts` 已实现 `shutdown-manager` 协作退出命令，但 `prototype/slint-launcher/src/host_runtime.rs` 的 `stop()` 与事件循环退出分支当前直接调用 `TerminateProcess` / `link.host.kill()`。
   - `WebTools.UpdateHelper` 定义的更新管道 `\\.\pipe\WebTools.NativeHost.Update.v1`（`prepare-update`）尚未在 `slint-launcher` 中实现，更新退出只能依赖 `LegacyWindowCloser` 寻找 `WebToolsSlintTray` 窗口发送 `WM_COMMAND (2)`。
4. **打包效率、产物校验与版本注入缺失**
   - `native-production.nsi` 写死 `SetCompressor /SOLID lzma`（单次压缩超过 5 分钟），且前端构建、Electron 打包、Rust 编译全部串行。
   - `pnpm run toolchain:check`（校验本地插件 SDK 与宿主能力闭集一致性）未接入打包门禁；`package.json` 新增的 `asarUnpack: ["node_modules/ffmpeg-static/ffmpeg.exe"]` 与 `resources/everything` 需要在安装器打包与冒烟阶段统一核验。
   - `prototype/slint-launcher/build.rs` 未向 `WebTools.NativeHost.exe` 注入 Windows PE 版本资源与图标。
5. **覆盖更新与卸载安全性不足**
   - 覆盖更新先执行旧版 `Uninstall.exe /S` 清空 `$INSTDIR` 再写入新版，中途异常会导致安装目录处于损坏态，无回滚保护。
   - `/S` 静默模式下遇到进程未退出直接 `Abort`，不支持自动调用 `--prepare-install`。
   - `Section "Uninstall"` 未在卸载前检测运行中进程，易因文件被占用导致删除注册表后残留二进制文件。

---

## 2. 目标架构与边界约定

1. **正式产品命名统一为 `WebTools`**
   - 安装目录：`%LOCALAPPDATA%\Programs\WebTools`
   - 宿主可执行文件：`WebTools.NativeHost.exe`
   - 辅助可执行文件：`WebTools.UpdateHelper.exe`
   - Manager 目录与入口：`Manager\WebTools.exe`
   - 桌面/开始菜单快捷方式：`WebTools.lnk`
   - 注册表卸载键：`HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\WebToolsNative`（保持兼容已有识别逻辑）
   - 启动项：`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` -> `WebTools` = `"<INSTDIR>\WebTools.NativeHost.exe" --startup`
   - Launcher 窗口标题：统一为 `"WebTools Launcher"`（与 `"WebTools Super Panel"` 对齐）。
2. **去 .NET 化与单源协议**
   - 新增 Rust crate `crates/update-helper` 替代 `native/WebTools.UpdateHelper`，与 `crates/webtools-ipc` 共用命名管道协议与常量。
   - 移除 `native/WebTools.UpdateHelper` 与 `native/WebTools.UpdateHelper.Checks`，不再依赖 .NET 10 SDK。
3. **数据安全不变量**
   - 用户数据目录 `%APPDATA%\Nook`（收藏、设置、插件、`clipboard-history` 等）在升级时无条件保留，常规卸载默认保留；仅在卸载界面显式勾选复选框并经二次确认后才允许清理。

---

## 3. 分阶段实施任务清单

### Phase A：Rust 宿主退出链路打通与正式命名收口

- [x] **A1. Rust IPC 与宿主实现协作式关闭 Electron Manager**
  - 文件：`crates/webtools-ipc/src/session.rs`、`prototype/slint-launcher/src/host_runtime.rs`
  - 内容：在 `Session` 暴露发送 `shutdown-manager` 命令并等待确认/短暂优雅退出的能力；`HostRuntime::stop()` 与退出分支先尝试通知 Manager 协作退出（有界超时，如 1.5s–2s），超时后再回退 `TerminateProcess`。
  - 验证：`cargo test -p webtools-ipc -p slint-launcher`（补充协作退出单测；真实跨进程退出**需要运行时验证**）。

- [x] **A2. Rust 宿主实现 `WebTools.NativeHost.Update.v1` 更新管道服务端**
  - 文件：`crates/webtools-ipc/src/update_pipe.rs`（新增）、`prototype/slint-launcher/src/app.rs`（或独立模块 `update_server.rs`）
  - 内容：在生产/宿主启动后监听 `\\.\pipe\WebTools.NativeHost.Update.v1`（仅当前用户 ACL / 同桌面会话）；校验 `protocolVersion == 1`、`operation == "prepare-update"` 与 `expectedHostProcessId == current_pid`，不匹配返回 `HOST_PID_MISMATCH`，匹配则返回 `{"protocolVersion":1,"success":true}` 并触发 `AppEvent::Quit`（同时阻止新热键/新唤醒）。
  - 验证：Rust 集成测试覆盖合法请求、PID 不匹配、畸形 JSON 拒绝。

- [x] **A3. 正式产品命名收口（移除 `Replica` 与 `Rust Preview` 残留）**
  - 文件：`prototype/slint-launcher/ui/launcher.slint`、`prototype/slint-launcher/src/app.rs`、`prototype/slint-launcher/src/visual.rs`、`prototype/slint-launcher/src/startup.rs`、`prototype/slint-launcher/src/app_responsiveness_tests.rs`、`prototype/slint-launcher/src/app_settings_tests.rs`、`electron/services/native-focus-permission.test.ts`
  - 内容：
    - 窗口标题 `"WebTools Launcher Replica"` 统一改为 `"WebTools Launcher"`。
    - `startup.rs` 移除 `.phase4f-test-install` 特殊放行逻辑，单测改用 `WebTools.NativeHost.exe`；`available()` 严格以生产安装注册表 `InstallLocation` 为准。
    - `electron/services/native-focus-permission.test.ts` 测试示例名更新为 `WebTools.NativeHost.exe`。
  - 验证：`cargo test --workspace` 与 `pnpm test` 全绿；`git grep` 确认代码库无 `Launcher Replica`、`NativeHost.Rust`、`Rust Preview` 残留（历史文档除外）。

---

### Phase B：纯 Rust `UpdateHelper`、PE 版本注入与打包流水线重构

- [x] **B1. 实现纯 Rust 版 `crates/update-helper`**
  - 文件：`Cargo.toml`、`crates/update-helper/Cargo.toml`、`crates/update-helper/src/*`
  - 内容：实现 `--check-install <安装目录>` 与 `--prepare-install <安装目录>` 完整 CLI 契约：
    - 进程枚举与精确路径匹配（`<root>\WebTools.NativeHost.exe`、`<root>\Manager\WebTools.exe`，并兼容匹配历史 `<root>\WebTools.exe` 与 `<root>\WebTools.NativeHost.Rust.exe`）。
    - 返回码保持契约：`0`（已退出/可安装）、`2`（参数错误）、`10`（仍在运行）、`11`（无法确认进程路径）、`12`（等待退出超时）。
    - 退出策略：优先连接 `\\.\pipe\WebTools.NativeHost.Update.v1` 请求 `prepare-update`；仅当管道不存在时回退至 `WebToolsSlintTray` `WM_COMMAND(2)` 及窗口 `WM_CLOSE`，并持续轮询至所有目标进程完全退出。
  - 验证：编写 Rust 单元测试与模拟进程退出集成测试（替换原 `WebTools.UpdateHelper.Checks` 用例）。

- [x] **B2. 清理 C# `WebTools.UpdateHelper` 与旧 WPF 构建分支**
  - 文件：删除 `native/WebTools.UpdateHelper`、`native/WebTools.UpdateHelper.Checks`（确认 B1 全用例通过后执行）；清理 `scripts/build-rust-preview.ps1`。
  - 注意：删除前保留对应验证逻辑到 Rust 测试中，确保无能力退化。

- [x] **B3. Rust 二进制 Windows PE 版本资源与图标注入**
  - 文件：`prototype/slint-launcher/build.rs`、`crates/update-helper/build.rs`、打包脚本传入的版本环境变量
  - 内容：编译期注入来自根 `package.json` 的 `ProductName="WebTools"`、`FileVersion`（`major.minor.patch.0`）、`ProductVersion`（SemVer）及 `resources/app.ico`（优先评估零新增外部依赖方案如 Windows SDK `rc.exe` 或 `windres`/内嵌 `.res`，若环境无 `rc.exe` 再评估锁定 `winres` crate）。
  - 验证：构建后通过 PowerShell `(Get-Item ...).VersionInfo` 校验 `WebTools.NativeHost.exe` 与 `WebTools.UpdateHelper.exe` 的 `FileVersion`/`ProductVersion`/`ProductName` 与 `package.json` 严格一致。

- [x] **B4. 统一打包流水线与提速瘦身**
  - 文件：`package.json`、`scripts/build-native-production.ps1`（或重构为统一入口）、`scripts/release-build.mjs` / `scripts/release-contract.mjs`（按 `docs/release-build.md` 对齐 Rust 宿主，移除 `WebTools.NativeHost.dll` 检查，补充 `tools/everything` 与 `ffmpeg.exe` 校验）
  - 内容：
    - **并行构建**：将 `pnpm run build` + `electron-builder --win --x64 --dir` 与 `cargo build --locked --release --features production -p slint-launcher -p update-helper` 并行执行后汇总至 `stage/`。
    - **压缩分级**：支持 `-Compression fast`（`zlib`，本地开发/冒烟秒级~数十秒出包）与 `-Compression solid`（`/SOLID lzma`，正式发布最高压缩率）。
    - **Electron 产物裁剪**：清理 `stage\application\Manager\locales\` 下除 `zh-CN.pak`、`en-US.pak` 外的冗余语言包；显式断言 `Manager\resources\app.asar.unpacked\node_modules\ffmpeg-static\ffmpeg.exe` 与 `tools\everything\es.exe`（及许可文件）存在。
    - **统一命令**：`package:win` 输出正式安装器 `WebTools-Setup-<version>.exe`（并可附带 `-WithPortableZip` 输出同源 `WebTools-Portable-<version>.zip`）；接通 `release:preflight`、`release:build`、`release:verify`（接入 `pnpm run toolchain:check` 门禁）。
  - 验证：执行 `pnpm run release:preflight -- --channel beta --allow-dirty` 与快速构建冒烟，记录构建耗时与产物体积对比。

---

### Phase C：NSIS 原子覆盖更新、静默更新与卸载优化

- [x] **C1. 覆盖更新改为“同盘符原子备份-写入-失败回滚”**
  - 文件：`scripts/native-production.nsi`
  - 内容：
    - 确认旧进程全部退出后，保留旧版安装目录路径 `$INSTDIR`（以及快捷方式是否存在的状态）。
    - 若目标 `$INSTDIR` 存在现有安装：将原有目录内容同盘符 `Rename` 至临时备份目录（如 `$INSTDIR.__backup`）；写入新版 `stage\application\*.*` 并验证核心文件（`WebTools.NativeHost.exe`、`Manager\WebTools.exe`）及 `WriteUninstaller` 成功后，再删除备份目录。
    - 若写入阶段出现错误/中止，自动清空半成品并把备份目录 `Rename` 回 `$INSTDIR`，确保老版本完整可用。
    - 对历史遗留的不同目录/命名旧版（如旧版 `WebTools-Rust-Preview` 或 `Uninstall WebTools.exe`），保留一次性兼容清理逻辑。
  - 验证：新增自动化覆盖安装与模拟写入失败回滚测试脚本，确认正常覆盖与异常回滚均可恢复。

- [x] **C2. `/S` 静默更新支持自动退出旧进程 & 尊重快捷方式偏好**
  - 文件：`scripts/native-production.nsi`
  - 内容：
    - 在 `/S` 静默安装模式下检测到旧进程运行时，自动调用 `WebTools.UpdateHelper.exe --prepare-install` 等待优雅退出，退出成功即继续覆盖安装；仅在超时或无法确认时以非零状态中止。
    - 覆盖更新时检测旧版是否仍存在桌面快捷方式 `$DESKTOP\WebTools.lnk`：首次全新安装创建，升级时仅在原本存在或非覆盖场景下创建，避免老用户删除桌面图标后每次更新被强行恢复。
    - 开机启动项统一写入 `"$INSTDIR\WebTools.NativeHost.exe" --startup`（修复原 NSIS 非预览分支未带 `--startup` 参数的缺陷）。
  - 验证：沙箱注册表 + 隔离目录测试 GUI 升级、`/S` 静默升级与桌面快捷方式保留行为。

- [x] **C3. 卸载前进程检测与可选个人数据清理**
  - 文件：`scripts/native-production.nsi`
  - 内容：
    - 打包时将轻量的 Rust 版 `WebTools.UpdateHelper.exe` 一并嵌入卸载器临时提取（或安装于 `$INSTDIR\updater\` 供卸载前调用后随 `$INSTDIR` 删除）。
    - `un.onInit` / 卸载确认前检测 `$INSTDIR` 是否有 `WebTools.NativeHost.exe` / `Manager\WebTools.exe` 运行：若在运行则提示用户点击退出或由 `UpdateHelper --prepare-install` 优雅关闭，杜绝“注册表已删但二进制锁死残留”。
    - 新增自定义卸载确认选项页（默认**不勾选**）：“同时删除个人配置、插件与剪贴板历史数据（`%APPDATA%\Nook`）”；若用户勾选，提交前弹出明确二次确认框。
  - 验证：隔离目录运行中触发卸载检测 + 默认卸载保留隔离 profile + 勾选清除后验证清理行为。

---

## 4. 整体验证策略（Phase 完成后执行）

1. **静态与单元门禁**：
   - `pnpm run toolchain:check`
   - `pnpm run typecheck`
   - `pnpm test`
   - `cargo test --workspace`
2. **构建与打包冒烟**：
   - 执行正式安装器打包（含快速压缩与 `/SOLID lzma` 正式压缩各测一轮，记录真实耗时与安装器体积）。
   - 执行隔离目录（含中文与空格路径）安装、PE 版本校验、Manager 发现、覆盖升级（验证数据与快捷方式保留）、静默卸载与残余检查。
3. **人工验收（标注：需在真实 Windows 桌面验收）**：
   - 双击 `WebTools-Setup-<version>.exe` 完成安装、开机启动项触发（`--startup` 静默进托盘）、热键召唤 `"WebTools Launcher"`、Super Panel、剪贴板历史与插件运行、托盘退出、覆盖安装旧版并验证升级无缝衔接、卸载流程验证。

---

## 5. 回滚策略

- 每个 Phase 独立提交一个 Git checkpoint：
  - Phase A 回滚：`git revert` 命名与管道服务端改动不影响旧打包脚本。
  - Phase B 回滚：在 Phase C 验收通过并独立提交前，Git 历史仍完整保留原 C# `WebTools.UpdateHelper` 与旧脚本，可随时检出恢复。
  - Phase C 回滚：安装器自身覆盖失败由内置备份-还原机制就地回滚；若新版安装包本身存在兼容性问题，由于 `%APPDATA%\Nook` 数据向后兼容且未被修改，直接重新安装上一版安装器即可恢复。
