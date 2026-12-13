//! Manager host process lifecycle: launch, job-object containment, cooperative shutdown, trim, kill.
//!
//! Isolation & ownership rules:
//! - the pipe name must be unique per run, never the installed one
//! - the profile must stay isolated from the installed Manager profile
//! - an independent anonymous Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)
//!   is created BEFORE spawning and atomically attached at process creation time
//!   via `STARTUPINFOEXW` + `PROC_THREAD_ATTRIBUTE_JOB_LIST`
//! - exit/cleanup paths ONLY touch the authoritative Job Object and the owned
//!   root process handle; they NEVER scan the system process table by PID/PPID

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::session::HostSession;
#[cfg(windows)]
use crate::windows_spawn::{EnvOverrides, JobBoundProcess};

/// 协作退出主动请求 `shutdown-manager` 的默认 ACK 超时。
pub const DEFAULT_SHUTDOWN_ACK_TIMEOUT: Duration = Duration::from_millis(800);
/// 主动协作退出（`graceful_shutdown_link`）的默认总退出等待预算（含 `electron-host-closing` 握手）。
pub const DEFAULT_ACTIVE_EXIT_TIMEOUT: Duration = Duration::from_secs(4);
/// 被动/空闲退出（`manager_requested_exit`）的默认总退出等待预算。
pub const DEFAULT_PASSIVE_EXIT_TIMEOUT: Duration = Duration::from_secs(5);
/// 退出等待循环单次管道轮询上限（由 Overlapped 事件驱动，无忙轮询）。
const SHUTDOWN_PUMP_SLICE: Duration = Duration::from_millis(20);

#[derive(Debug, Clone)]
pub struct HostOptions {
    pub exe: PathBuf,
    pub args: Vec<String>,
    pub pipe: String,
    pub token: Option<String>,
    pub profile: PathBuf,
    pub trace_dir: Option<PathBuf>,
    pub temp_dir: Option<PathBuf>,
    /// 透传给 Electron 的空闲宽限期（毫秒）；None 表示不覆盖默认立即退出行为。
    pub idle_grace_ms: Option<u64>,
    /// 可选首屏提示（仅在明确打开 Manager 页面冷启动时为 `Some("manager")`），允许 Electron 边建连边预建隐藏窗口。
    pub initial_surface_hint: Option<&'static str>,
}

/// 共用协作退出参数：统一 `graceful_shutdown_link` 与 `supervise` 退出等待策略。
#[derive(Debug, Clone, Copy)]
pub struct CooperativeShutdownOptions {
    /// 是否由宿主主动发送 `shutdown-manager` 请求；`false` 表示对端已发起退出（如空闲退出）。
    pub send_shutdown_request: bool,
    /// 发送 `shutdown-manager` 后等待 ACK 的超时上限。
    pub ack_timeout: Duration,
    /// 等待对端完成 `electron-host-closing` 握手并自然退出的有界总期限。
    pub exit_timeout: Duration,
}

impl CooperativeShutdownOptions {
    pub const fn active_shutdown() -> Self {
        Self {
            send_shutdown_request: true,
            ack_timeout: DEFAULT_SHUTDOWN_ACK_TIMEOUT,
            exit_timeout: DEFAULT_ACTIVE_EXIT_TIMEOUT,
        }
    }

    pub const fn passive_exit() -> Self {
        Self {
            send_shutdown_request: false,
            ack_timeout: Duration::ZERO,
            exit_timeout: DEFAULT_PASSIVE_EXIT_TIMEOUT,
        }
    }
}

/// 协作退出最终分类，严格区分自然退出、非零退出、超时强杀与错误强杀。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownDisposition {
    /// 进程在期限内自然退出且退出码为 0。
    CleanExitZero,
    /// 进程在期限内自行退出，但退出码非 0（完整保留实际 u32 退出码，如 42、259）。
    ExitedNonZero(u32),
    /// 超过总退出期限仍存活，已对受控 Job 与主进程执行强制终止。
    ForcedKillAfterTimeout,
    /// 主动协作请求失败/被拒且进程仍存活，已对受控 Job 与主进程执行强制终止。
    ForcedKillAfterError,
}

/// 生产协作退出完整结果（供日志记录、回归测试与低频真机验收共享同一口径）。
#[derive(Debug, Clone)]
pub struct ShutdownOutcome {
    pub disposition: ShutdownDisposition,
    /// `Some(true)` 表示 `shutdown-manager` 收到 `ok: true` ACK；`Some(false)` 表示失败/被拒；`None` 表示被动退出未发送该请求。
    pub shutdown_ack_ok: Option<bool>,
    /// 本次退出链路中是否成功收到并应答了 `electron-host-closing`。
    pub closing_handshake_handled: bool,
    /// 等待期间管道是否先于进程退出而断开（断开后仍会在剩余预算内等待进程自然退出）。
    pub pipe_closed_during_wait: bool,
    /// 若进程在期限内自然退出，记录原始 u32 退出码；强杀分支绝不伪装成自然退出码 0。
    pub natural_exit_code: Option<u32>,
    /// 是否对仍存活的 Manager 执行了强制终止。
    pub forced_kill_live_manager: bool,
    /// 本次协作退出总耗时。
    pub elapsed: Duration,
}

/// 根据 `HostOptions` 组装与原有 `Command::spawn()` 完全一致的环境变量覆盖集。
#[cfg(windows)]
fn build_host_env_overrides(options: &HostOptions) -> EnvOverrides {
    let mut env = EnvOverrides::default();
    // The parent shell may run with ELECTRON_RUN_AS_NODE=1 (node-mode), which
    // would make electron.exe parse our switches as node options.
    env.remove("ELECTRON_RUN_AS_NODE");
    env.remove("NODE_OPTIONS");
    // Keep the Electron host hidden during prewarm. Explicit page/plugin
    // commands create or present the corresponding BrowserWindow.
    env.set("WEBTOOLS_ELECTRON_HOST_ONLY", "1");
    // Isolation: the caller's test profile, never real user data. The caller
    // controls whether that isolated profile is reused between launches.
    // `--manager-only` enables the isolated native-manager test profile.
    // Window visibility is controlled separately by HOST_ONLY above.
    if options.args.iter().any(|arg| arg == "--manager-only") {
        env.set("WEBTOOLS_MANAGER_ONLY", "1");
    } else {
        env.remove("WEBTOOLS_MANAGER_ONLY");
    }
    // The test profile is only meaningful together with the phase4g flag;
    // forcing it elsewhere makes the manager behave like an acceptance run.
    if options
        .args
        .iter()
        .any(|arg| arg == "--phase4g-manager-test")
    {
        env.set("WEBTOOLS_MANAGER_TEST_PROFILE", &options.profile);
    } else {
        env.remove("WEBTOOLS_MANAGER_TEST_PROFILE");
    }
    env.set("WEBTOOLS_NATIVE_PIPE", &options.pipe);
    env.set("WEBTOOLS_NATIVE_HOST_PID", std::process::id().to_string());
    if let Ok(executable) = std::env::current_exe() {
        env.set("WEBTOOLS_NATIVE_HOST_EXE", executable);
    }
    if let Some(token) = &options.token {
        env.set("WEBTOOLS_NATIVE_PIPE_TOKEN", token);
    }
    if let Some(temp) = &options.temp_dir {
        env.set("TEMP", temp);
        env.set("TMP", temp);
    }
    if let Some(trace) = &options.trace_dir {
        env.set("WEBTOOLS_STARTUP_TRACE_DIR", trace);
    }
    if let Some(grace_ms) = options.idle_grace_ms {
        env.set("WEBTOOLS_IDLE_GRACE_MS", grace_ms.to_string());
    } else {
        env.remove("WEBTOOLS_IDLE_GRACE_MS");
    }
    if let Some(surface_hint) = options.initial_surface_hint {
        env.set("WEBTOOLS_INITIAL_SURFACE", surface_hint);
    } else {
        env.remove("WEBTOOLS_INITIAL_SURFACE");
    }
    env
}

pub struct HostProcess {
    #[cfg(windows)]
    inner: JobBoundProcess,
}

impl HostProcess {
    #[cfg(windows)]
    pub fn launch(options: &HostOptions) -> io::Result<Self> {
        let env_overrides = build_host_env_overrides(options);
        let args: Vec<OsString> = options.args.iter().map(OsString::from).collect();
        let inner = JobBoundProcess::launch(&options.exe, &args, &env_overrides)?;
        Ok(Self { inner })
    }

    #[cfg(windows)]
    pub fn pid(&self) -> u32 {
        self.inner.pid()
    }

    /// Drops the working set of the manager tree (page it out, keep it alive).
    ///
    /// 独立维护项说明：`tree_pids()` 当前按既有基线保留为空实现，
    /// 本阶段不启用真实工作集换出以避免改变暖池恢复性能特征。
    pub fn trim_working_set(&self) {
        for pid in self.tree_pids() {
            trim_pid(pid);
        }
    }

    /// 非阻塞检查 Manager 进程是否已退出；已退出时返回原始 u32 退出码（保留 259 等非零码）。
    #[cfg(windows)]
    pub fn try_wait_exit_code(&mut self) -> io::Result<Option<u32>> {
        self.inner.try_wait_code()
    }

    /// 在指定超时内等待 Manager 进程退出并返回原始 u32 退出码。
    #[cfg(windows)]
    pub fn wait_for_exit_timeout_code(&mut self, timeout: Duration) -> io::Result<Option<u32>> {
        self.inner.wait_for_exit_timeout_code(timeout)
    }

    /// Manager 已确认自然退出后的受控 Job 句柄收尾：
    /// 直接关闭 Job 句柄（若有滞留受控子进程由 `KILL_ON_JOB_CLOSE` 回收，不改变已记录的自然退出码）；
    /// 返回是否被迫对仍存活的 Manager 升级为强制终止（正常退出路径应恒为 `false`）。
    #[cfg(windows)]
    pub fn close_job_after_exit(&mut self) -> bool {
        self.inner.close_job_after_exit()
    }

    /// 强制结束本次启动的受控 Job 与明确持有的 Manager 进程句柄，不扫描全系统进程表。
    /// 返回是否对仍存活的 Manager 执行了强制终止；重复调用幂等安全。
    #[cfg(windows)]
    pub fn kill(&mut self) -> bool {
        self.inner.terminate_and_close()
    }

    #[cfg(windows)]
    pub fn is_running(&mut self) -> bool {
        matches!(self.inner.try_wait_code(), Ok(None))
    }

    /// Waits for Manager's acknowledged idle-exit path to finish before the
    /// host closes the job object and reaps any remaining Chromium children.
    #[cfg(windows)]
    pub fn wait_for_exit(&mut self) -> io::Result<std::process::ExitStatus> {
        self.inner.wait_for_exit()
    }

    /// 在指定超时内等待 Manager 进程自行退出；超时仍存活则返回 `Ok(None)`。
    #[cfg(windows)]
    pub fn wait_for_exit_timeout(
        &mut self,
        timeout: Duration,
    ) -> io::Result<Option<std::process::ExitStatus>> {
        self.inner.wait_for_exit_timeout(timeout)
    }

    /// PIDs currently reported to `trim_working_set()`.
    /// 保持既有空实现基线，不在此处引入工作集换出改动。
    pub fn tree_pids(&self) -> Vec<u32> {
        Vec::new()
    }

    /// 只读观测：核实当前 Manager 主进程句柄是否属于本次创建的受控 Job。
    #[cfg(windows)]
    pub fn is_root_in_job(&self) -> io::Result<bool> {
        self.inner.is_root_in_job()
    }

    /// 只读观测：核实外部传入的进程借用句柄是否属于本次创建的受控 Job（仅用于诊断与测试）。
    #[cfg(windows)]
    pub fn contains_process(
        &self,
        process: std::os::windows::io::BorrowedHandle<'_>,
    ) -> io::Result<bool> {
        self.inner.contains_process(process)
    }

    /// 只读观测：对齐安全地枚举当前受控 Job 内的存活 PID（仅用于测试与隔离验收，绝不用于收编）。
    #[cfg(windows)]
    pub fn job_member_pids(&self) -> io::Result<Vec<u32>> {
        self.inner.query_job_process_ids()
    }
}

/// 生产协作退出共用入口（同时供 `graceful_shutdown_link`、`supervise` 及隔离验证复用）。
#[cfg(windows)]
pub fn cooperative_shutdown(
    host: &mut HostProcess,
    session: &mut HostSession,
    options: CooperativeShutdownOptions,
) -> ShutdownOutcome {
    cooperative_shutdown_impl(host, session, options)
}

trait ShutdownHost {
    fn try_wait_code(&mut self) -> io::Result<Option<u32>>;
    fn wait_timeout_code(&mut self, timeout: Duration) -> io::Result<Option<u32>>;
    fn close_after_exit(&mut self) -> bool;
    fn force_kill(&mut self) -> bool;
}

trait ShutdownSession {
    fn send_shutdown_manager(&mut self, timeout: Duration) -> crate::Result<()>;
    fn pump_shutdown_until(
        &mut self,
        poll_timeout: Duration,
        write_deadline: Instant,
    ) -> crate::Result<bool>;
    fn closing_acknowledged(&self) -> bool;
}

#[cfg(windows)]
impl ShutdownHost for HostProcess {
    fn try_wait_code(&mut self) -> io::Result<Option<u32>> {
        self.try_wait_exit_code()
    }

    fn wait_timeout_code(&mut self, timeout: Duration) -> io::Result<Option<u32>> {
        self.wait_for_exit_timeout_code(timeout)
    }

    fn close_after_exit(&mut self) -> bool {
        self.close_job_after_exit()
    }

    fn force_kill(&mut self) -> bool {
        self.kill()
    }
}

impl ShutdownSession for HostSession {
    fn send_shutdown_manager(&mut self, timeout: Duration) -> crate::Result<()> {
        self.shutdown_manager(timeout)
    }

    fn pump_shutdown_until(
        &mut self,
        poll_timeout: Duration,
        write_deadline: Instant,
    ) -> crate::Result<bool> {
        self.pump_for_shutdown_until(poll_timeout, write_deadline)
    }

    fn closing_acknowledged(&self) -> bool {
        self.closing_acknowledged
    }
}

/// 共用有界协作退出状态机：
/// 1. 主动退出先发送 `shutdown-manager` 等待 ACK；
/// 2. 在总 `Instant` 期限内持续通过退出专用 `pump_shutdown` 处理 `electron-host-closing` 等退出回执；
/// 3. 若管道先断开（Electron 主动关闭管道后仍在落盘退出），自动切换为剩余期限内的 `WaitForSingleObject`
///    内核阻塞等待，绝不把正常关闭管道但尚在退出的 Electron 误判强杀；
/// 4. 仅当超过期限仍存活（或主动退出请求失败且进程仍存活）时，才对受控目标执行强制终止。
fn cooperative_shutdown_impl<H: ShutdownHost, S: ShutdownSession>(
    host: &mut H,
    session: &mut S,
    options: CooperativeShutdownOptions,
) -> ShutdownOutcome {
    let started = Instant::now();
    let mut shutdown_ack_ok = None;
    let mut pipe_closed = false;

    if options.send_shutdown_request {
        match session.send_shutdown_manager(options.ack_timeout) {
            Ok(()) => {
                shutdown_ack_ok = Some(true);
            }
            Err(_) => {
                shutdown_ack_ok = Some(false);
                // 若进程此时已自然退出，直接按自然退出收尾；否则按错误分支强杀受控目标
                if let Ok(Some(code)) = host.try_wait_code() {
                    let forced = host.close_after_exit();
                    return ShutdownOutcome {
                        disposition: if code == 0 {
                            ShutdownDisposition::CleanExitZero
                        } else {
                            ShutdownDisposition::ExitedNonZero(code)
                        },
                        shutdown_ack_ok,
                        closing_handshake_handled: session.closing_acknowledged(),
                        pipe_closed_during_wait: true,
                        natural_exit_code: Some(code),
                        forced_kill_live_manager: forced,
                        elapsed: started.elapsed(),
                    };
                }
                let forced = host.force_kill();
                return ShutdownOutcome {
                    disposition: ShutdownDisposition::ForcedKillAfterError,
                    shutdown_ack_ok,
                    closing_handshake_handled: session.closing_acknowledged(),
                    pipe_closed_during_wait: false,
                    natural_exit_code: None,
                    forced_kill_live_manager: forced,
                    elapsed: started.elapsed(),
                };
            }
        }
    }

    let deadline = Instant::now() + options.exit_timeout;
    let mut natural_exit: Option<u32> = None;

    loop {
        if let Ok(Some(code)) = host.try_wait_code() {
            natural_exit = Some(code);
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }

        if !pipe_closed {
            match session.pump_shutdown_until(remaining.min(SHUTDOWN_PUMP_SLICE), deadline) {
                Ok(_) => {}
                Err(_) => {
                    pipe_closed = true;
                }
            }
        } else {
            // 管道已正常关闭，使用内核事件等待剩余预算，零轮询
            if let Ok(Some(code)) = host.wait_timeout_code(remaining) {
                natural_exit = Some(code);
            }
            break;
        }
    }

    let closing_handshake_handled = session.closing_acknowledged();
    if let Some(code) = natural_exit {
        let forced = host.close_after_exit();
        ShutdownOutcome {
            disposition: if forced {
                ShutdownDisposition::ForcedKillAfterTimeout
            } else if code == 0 {
                ShutdownDisposition::CleanExitZero
            } else {
                ShutdownDisposition::ExitedNonZero(code)
            },
            shutdown_ack_ok,
            closing_handshake_handled,
            pipe_closed_during_wait: pipe_closed,
            natural_exit_code: (!forced).then_some(code),
            forced_kill_live_manager: forced,
            elapsed: started.elapsed(),
        }
    } else {
        let forced = host.force_kill();
        ShutdownOutcome {
            disposition: ShutdownDisposition::ForcedKillAfterTimeout,
            shutdown_ack_ok,
            closing_handshake_handled,
            pipe_closed_during_wait: pipe_closed,
            natural_exit_code: None,
            forced_kill_live_manager: forced,
            elapsed: started.elapsed(),
        }
    }
}

#[cfg(windows)]
fn trim_pid(pid: u32) {
    use windows_sys::Win32::System::Threading::{
        OpenProcess, SetProcessWorkingSetSize, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
    };
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, pid);
        if !process.is_null() {
            SetProcessWorkingSetSize(process, usize::MAX, usize::MAX);
            windows_sys::Win32::Foundation::CloseHandle(process);
        }
    }
}

/// Builds the environment for an isolated acceptance run: unique pipe, temp
/// profile, trace directory. Never reuses the installed pipe name.
pub fn isolated_options(exe: impl Into<PathBuf>, temp_root: &Path, run_id: &str) -> HostOptions {
    let pipe = format!("WebTools.NativeHost.Manager.v1.Phase4E.{run_id}");
    let profile = temp_root.join(format!("profile-{run_id}"));
    let trace = temp_root.join(format!("trace-{run_id}"));
    let _ = std::fs::create_dir_all(&profile);
    let _ = std::fs::create_dir_all(&trace);
    HostOptions {
        exe: exe.into(),
        args: vec!["--phase4g-manager-test".into(), "--manager-only".into()],
        pipe,
        token: None,
        profile,
        trace_dir: Some(trace),
        temp_dir: Some(temp_root.to_path_buf()),
        idle_grace_ms: None,
        initial_surface_hint: None,
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::windows_spawn::build_environment_block_from;

    fn decode_env_entries(block: &[u16]) -> Vec<(String, String)> {
        assert!(block.ends_with(&[0u16, 0u16]));
        block[..block.len() - 2]
            .split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let text = String::from_utf16(s).unwrap();
                let idx = text.find('=').unwrap();
                (text[..idx].to_string(), text[idx + 1..].to_string())
            })
            .collect()
    }

    #[test]
    fn host_env_overrides_preserve_all_14_production_and_test_variables() {
        let base = vec![
            (OsString::from("ELECTRON_RUN_AS_NODE"), OsString::from("1")),
            (OsString::from("NODE_OPTIONS"), OsString::from("--max-old-space-size=512")),
            (OsString::from("WEBTOOLS_MANAGER_ONLY"), OsString::from("stale")),
            (OsString::from("WEBTOOLS_MANAGER_TEST_PROFILE"), OsString::from("stale")),
            (OsString::from("WEBTOOLS_IDLE_GRACE_MS"), OsString::from("999")),
            (OsString::from("WEBTOOLS_INITIAL_SURFACE"), OsString::from("stale")),
            (OsString::from("TEMP"), OsString::from(r"C:\OriginalTemp")),
            (OsString::from("TMP"), OsString::from(r"C:\OriginalTmp")),
        ];

        let opts_full = HostOptions {
            exe: PathBuf::from(r"D:\WebTools\Manager\WebTools.exe"),
            args: vec!["--manager-only".into(), "--phase4g-manager-test".into()],
            pipe: "WebTools.NativeHost.Manager.v1.TestPipe".into(),
            token: Some("secret-token-value".into()),
            profile: PathBuf::from(r"D:\测试 目录\profile"),
            trace_dir: Some(PathBuf::from(r"D:\测试 目录\trace")),
            temp_dir: Some(PathBuf::from(r"D:\测试 目录\temp")),
            idle_grace_ms: Some(90_000),
            initial_surface_hint: Some("manager"),
        };
        let block_full =
            build_environment_block_from(base.clone(), &build_host_env_overrides(&opts_full))
                .unwrap();
        let entries_full: std::collections::HashMap<String, String> =
            decode_env_entries(block_full.as_slice()).into_iter().collect();

        assert!(!entries_full.contains_key("ELECTRON_RUN_AS_NODE"));
        assert!(!entries_full.contains_key("NODE_OPTIONS"));
        assert_eq!(entries_full.get("WEBTOOLS_ELECTRON_HOST_ONLY").map(String::as_str), Some("1"));
        assert_eq!(entries_full.get("WEBTOOLS_MANAGER_ONLY").map(String::as_str), Some("1"));
        assert_eq!(
            entries_full.get("WEBTOOLS_MANAGER_TEST_PROFILE").map(String::as_str),
            Some(r"D:\测试 目录\profile")
        );
        assert_eq!(
            entries_full.get("WEBTOOLS_NATIVE_PIPE").map(String::as_str),
            Some("WebTools.NativeHost.Manager.v1.TestPipe")
        );
        assert_eq!(
            entries_full.get("WEBTOOLS_NATIVE_HOST_PID").map(String::as_str),
            Some(std::process::id().to_string().as_str())
        );
        assert!(entries_full.contains_key("WEBTOOLS_NATIVE_HOST_EXE"));
        assert_eq!(
            entries_full.get("WEBTOOLS_NATIVE_PIPE_TOKEN").map(String::as_str),
            Some("secret-token-value")
        );
        assert_eq!(
            entries_full.get("WEBTOOLS_STARTUP_TRACE_DIR").map(String::as_str),
            Some(r"D:\测试 目录\trace")
        );
        assert_eq!(entries_full.get("WEBTOOLS_IDLE_GRACE_MS").map(String::as_str), Some("90000"));
        assert_eq!(entries_full.get("WEBTOOLS_INITIAL_SURFACE").map(String::as_str), Some("manager"));
        assert_eq!(entries_full.get("TEMP").map(String::as_str), Some(r"D:\测试 目录\temp"));
        assert_eq!(entries_full.get("TMP").map(String::as_str), Some(r"D:\测试 目录\temp"));

        let opts_prod = HostOptions {
            exe: PathBuf::from(r"D:\WebTools\Manager\WebTools.exe"),
            args: vec![],
            pipe: "WebTools.NativeHost.Manager.v1.Prod".into(),
            token: None,
            profile: PathBuf::from(r"D:\Unused\profile"),
            trace_dir: None,
            temp_dir: None,
            idle_grace_ms: None,
            initial_surface_hint: None,
        };
        let block_prod =
            build_environment_block_from(base, &build_host_env_overrides(&opts_prod)).unwrap();
        let entries_prod: std::collections::HashMap<String, String> =
            decode_env_entries(block_prod.as_slice()).into_iter().collect();

        assert!(!entries_prod.contains_key("ELECTRON_RUN_AS_NODE"));
        assert!(!entries_prod.contains_key("NODE_OPTIONS"));
        assert!(!entries_prod.contains_key("WEBTOOLS_MANAGER_ONLY"));
        assert!(!entries_prod.contains_key("WEBTOOLS_MANAGER_TEST_PROFILE"));
        assert!(!entries_prod.contains_key("WEBTOOLS_IDLE_GRACE_MS"));
        assert!(!entries_prod.contains_key("WEBTOOLS_INITIAL_SURFACE"));
        assert_eq!(entries_prod.get("TEMP").map(String::as_str), Some(r"C:\OriginalTemp"));
        assert_eq!(entries_prod.get("TMP").map(String::as_str), Some(r"C:\OriginalTmp"));
    }

    struct FakeHost {
        exit_after_pumps: Option<usize>,
        exit_on_wait_after_pipe_close: Option<u32>,
        exit_code: u32,
        pumps_seen: usize,
        closed_after_exit: usize,
        force_killed: usize,
        exited: bool,
    }

    impl FakeHost {
        fn alive_exiting_after_pumps(n: usize, code: u32) -> Self {
            Self {
                exit_after_pumps: Some(n),
                exit_on_wait_after_pipe_close: None,
                exit_code: code,
                pumps_seen: 0,
                closed_after_exit: 0,
                force_killed: 0,
                exited: false,
            }
        }
    }

    impl ShutdownHost for FakeHost {
        fn try_wait_code(&mut self) -> io::Result<Option<u32>> {
            if self.exited {
                return Ok(Some(self.exit_code));
            }
            if let Some(target) = self.exit_after_pumps {
                if self.pumps_seen >= target {
                    self.exited = true;
                    return Ok(Some(self.exit_code));
                }
            }
            Ok(None)
        }

        fn wait_timeout_code(&mut self, timeout: Duration) -> io::Result<Option<u32>> {
            if let Some(code) = self.exit_on_wait_after_pipe_close {
                self.exited = true;
                self.exit_code = code;
                return Ok(Some(code));
            }
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
            self.try_wait_code()
        }

        fn close_after_exit(&mut self) -> bool {
            self.closed_after_exit += 1;
            !self.exited
        }

        fn force_kill(&mut self) -> bool {
            self.force_killed += 1;
            let was_alive = !self.exited;
            self.exited = true;
            was_alive
        }
    }

    struct FakeSession<'a> {
        ack_ok: bool,
        close_pipe_at_pump: Option<usize>,
        ack_closing_at_pump: Option<usize>,
        closing_ack: bool,
        pumps: usize,
        host_pumps_ref: Option<&'a mut usize>,
    }

    impl<'a> ShutdownSession for FakeSession<'a> {
        fn send_shutdown_manager(&mut self, _timeout: Duration) -> crate::Result<()> {
            if self.ack_ok {
                Ok(())
            } else {
                Err(crate::ProtocolError::Malformed("shutdown-manager rejected"))
            }
        }

        fn pump_shutdown_until(
            &mut self,
            timeout: Duration,
            _write_deadline: Instant,
        ) -> crate::Result<bool> {
            self.pumps += 1;
            if let Some(ref mut r) = self.host_pumps_ref {
                **r += 1;
            }
            if self.ack_closing_at_pump == Some(self.pumps) {
                self.closing_ack = true;
                return Ok(true);
            }
            if self.close_pipe_at_pump == Some(self.pumps) {
                return Err(crate::ProtocolError::Io(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "peer closed pipe",
                )));
            }
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
            Ok(false)
        }

        fn closing_acknowledged(&self) -> bool {
            self.closing_ack
        }
    }

    #[test]
    fn cooperative_shutdown_handles_closing_handshake_and_pipe_close_before_exit() {
        // 场景：对端收到 shutdown-manager ACK -> 第 1 次 pump 发 electron-host-closing ->
        // 第 2 次 pump 管道先关 -> 随后在剩余期限内通过 WaitForSingleObject 自然退出码 0
        let mut host = FakeHost {
            exit_after_pumps: None,
            exit_on_wait_after_pipe_close: Some(0),
            exit_code: 0,
            pumps_seen: 0,
            closed_after_exit: 0,
            force_killed: 0,
            exited: false,
        };
        let mut session = FakeSession {
            ack_ok: true,
            close_pipe_at_pump: Some(2),
            ack_closing_at_pump: Some(1),
            closing_ack: false,
            pumps: 0,
            host_pumps_ref: None,
        };
        let out = cooperative_shutdown_impl(
            &mut host,
            &mut session,
            CooperativeShutdownOptions {
                send_shutdown_request: true,
                ack_timeout: Duration::from_millis(200),
                exit_timeout: Duration::from_millis(300),
            },
        );
        assert_eq!(out.disposition, ShutdownDisposition::CleanExitZero);
        assert_eq!(out.shutdown_ack_ok, Some(true));
        assert!(out.closing_handshake_handled);
        assert!(out.pipe_closed_during_wait);
        assert_eq!(out.natural_exit_code, Some(0));
        assert!(!out.forced_kill_live_manager);
        assert_eq!(host.closed_after_exit, 1);
        assert_eq!(host.force_killed, 0);
    }

    #[test]
    fn cooperative_shutdown_forces_kill_on_rejected_ack_or_timeout_without_fake_zero() {
        // 1. 对端拒绝 ACK
        let mut host1 = FakeHost::alive_exiting_after_pumps(999, 0);
        let mut session1 = FakeSession {
            ack_ok: false,
            close_pipe_at_pump: None,
            ack_closing_at_pump: None,
            closing_ack: false,
            pumps: 0,
            host_pumps_ref: None,
        };
        let out1 = cooperative_shutdown_impl(
            &mut host1,
            &mut session1,
            CooperativeShutdownOptions {
                send_shutdown_request: true,
                ack_timeout: Duration::from_millis(100),
                exit_timeout: Duration::from_millis(100),
            },
        );
        assert_eq!(out1.disposition, ShutdownDisposition::ForcedKillAfterError);
        assert_eq!(out1.shutdown_ack_ok, Some(false));
        assert_eq!(out1.natural_exit_code, None);
        assert!(out1.forced_kill_live_manager);
        assert_eq!(host1.force_killed, 1);

        // 2. 收到 ACK 但对端永不退出 -> 有界超时强杀
        let mut host2 = FakeHost::alive_exiting_after_pumps(999, 0);
        let mut session2 = FakeSession {
            ack_ok: true,
            close_pipe_at_pump: None,
            ack_closing_at_pump: Some(1),
            closing_ack: false,
            pumps: 0,
            host_pumps_ref: None,
        };
        let out2 = cooperative_shutdown_impl(
            &mut host2,
            &mut session2,
            CooperativeShutdownOptions {
                send_shutdown_request: true,
                ack_timeout: Duration::from_millis(100),
                exit_timeout: Duration::from_millis(40),
            },
        );
        assert_eq!(out2.disposition, ShutdownDisposition::ForcedKillAfterTimeout);
        assert_eq!(out2.shutdown_ack_ok, Some(true));
        assert!(out2.closing_handshake_handled);
        assert_eq!(out2.natural_exit_code, None);
        assert!(out2.forced_kill_live_manager);
        assert_eq!(host2.force_killed, 1);
    }

    #[test]
    fn cooperative_shutdown_preserves_nonzero_exit_code_259_as_natural_exit() {
        let mut host = FakeHost {
            exit_after_pumps: None,
            exit_on_wait_after_pipe_close: Some(259),
            exit_code: 259,
            pumps_seen: 0,
            closed_after_exit: 0,
            force_killed: 0,
            exited: false,
        };
        let mut session = FakeSession {
            ack_ok: true,
            close_pipe_at_pump: Some(1),
            ack_closing_at_pump: None,
            closing_ack: false,
            pumps: 0,
            host_pumps_ref: None,
        };
        let out = cooperative_shutdown_impl(
            &mut host,
            &mut session,
            CooperativeShutdownOptions::passive_exit(),
        );
        assert_eq!(out.disposition, ShutdownDisposition::ExitedNonZero(259));
        assert_eq!(out.natural_exit_code, Some(259));
        assert!(!out.forced_kill_live_manager);
        assert_eq!(host.force_killed, 0);
    }
}
