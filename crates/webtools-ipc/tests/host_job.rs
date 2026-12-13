//! 阶段 E.1b 生产级受控进程 Job 归属、回滚、参数往返与隔离验证（验证 A）。
//!
//! 严格安全边界：
//! - 所有测试进程均由本测试文件自举当前测试二进制创建并明确持有句柄；
//! - 绝不扫描系统进程表、绝不触碰任何外部/用户/系统/正式 NativeHost 进程。

#![cfg(windows)]

use std::ffi::OsString;
use std::fs;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use webtools_ipc::{
    cooperative_shutdown, Connection, CooperativeShutdownOptions, Envelope, HostOptions,
    HostProcess, HostSession, PipeServer, ShutdownDisposition,
};
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, SetInformationJobObject,
    JobObjectExtendedLimitInformation, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE,
};

const HELPER_MODE_ENV: &str = "WT_E1B_HELPER_MODE";
const HELPER_OUT_ENV: &str = "WT_E1B_HELPER_OUT";
const HELPER_TEST_NAME: &str = "helper_dispatch_noop_without_env";

#[derive(Debug, Serialize, Deserialize)]
struct RoundtripPayload {
    pid: u32,
    args: Vec<String>,
    env: std::collections::BTreeMap<String, Option<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TreePayload {
    root_pid: u32,
    child_pid: u32,
    grandchild_pid: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct NestedResult {
    outer_pid: u32,
    launch_ok: bool,
    inner_pid: Option<u32>,
    inner_in_inner_job: Option<bool>,
    inner_in_outer_job: Option<bool>,
    inner_exited_after_inner_close: Option<bool>,
    error: Option<String>,
}

fn unique_temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("wt-e1b-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn open_limited_sync(pid: u32) -> Option<OwnedHandle> {
    let raw = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return None;
    }
    Some(unsafe { OwnedHandle::from_raw_handle(raw) })
}

fn wait_pid_exit(handle: &OwnedHandle, timeout_ms: u32) -> bool {
    unsafe { WaitForSingleObject(handle.as_raw_handle(), timeout_ms) == WAIT_OBJECT_0 }
}

fn wait_for_file(path: &Path, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(content) = fs::read_to_string(path) {
            if !content.trim().is_empty() {
                return content;
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for helper output file {}", path.display());
}

fn make_helper_options(
    temp_dir: &Path,
    extra_args: Vec<String>,
    pipe_suffix: &str,
) -> HostOptions {
    let exe = std::env::current_exe().expect("current test exe");
    let mut args = vec!["--exact".to_string(), HELPER_TEST_NAME.to_string()];
    args.extend(extra_args);
    HostOptions {
        exe,
        args,
        pipe: format!("WebTools.NativeHost.Manager.v1.E1B.{pipe_suffix}"),
        token: Some("e1b-test-token-do-not-log".to_string()),
        profile: temp_dir.join("profile"),
        trace_dir: Some(temp_dir.join("trace")),
        temp_dir: Some(temp_dir.to_path_buf()),
        idle_grace_ms: Some(90_000),
        initial_surface_hint: Some("manager"),
    }
}

/// 自举无害 helper 入口：无 `WT_E1B_HELPER_MODE` 时立即返回，不干扰普通 `cargo test`。
#[test]
fn helper_dispatch_noop_without_env() {
    let _guard = ENV_LOCK.lock().unwrap();
    let Ok(mode) = std::env::var(HELPER_MODE_ENV) else {
        return;
    };
    let out_path = PathBuf::from(std::env::var(HELPER_OUT_ENV).expect("HELPER_OUT_ENV"));
    let exe = std::env::current_exe().expect("current exe");

    match mode.as_str() {
        "roundtrip" => {
            let watched_keys = [
                "ELECTRON_RUN_AS_NODE",
                "NODE_OPTIONS",
                "WEBTOOLS_ELECTRON_HOST_ONLY",
                "WEBTOOLS_MANAGER_ONLY",
                "WEBTOOLS_MANAGER_TEST_PROFILE",
                "WEBTOOLS_NATIVE_PIPE",
                "WEBTOOLS_NATIVE_HOST_PID",
                "WEBTOOLS_NATIVE_HOST_EXE",
                "WEBTOOLS_NATIVE_PIPE_TOKEN",
                "WEBTOOLS_STARTUP_TRACE_DIR",
                "WEBTOOLS_IDLE_GRACE_MS",
                "WEBTOOLS_INITIAL_SURFACE",
                "TEMP",
                "TMP",
            ];
            let mut env_map = std::collections::BTreeMap::new();
            for key in watched_keys {
                env_map.insert(key.to_string(), std::env::var(key).ok());
            }
            let payload = RoundtripPayload {
                pid: std::process::id(),
                args: std::env::args().collect(),
                env: env_map,
            };
            let tmp = out_path.with_extension("tmp");
            fs::write(&tmp, serde_json::to_vec(&payload).unwrap()).unwrap();
            fs::rename(&tmp, &out_path).unwrap();
        }
        "sleep" => {
            let tmp = out_path.with_extension("tmp");
            fs::write(&tmp, std::process::id().to_string()).unwrap();
            fs::rename(&tmp, &out_path).unwrap();
            std::thread::sleep(Duration::from_secs(30));
        }
        "tree-root" => {
            // 根进程启动子进程（tree-child），子进程再启动孙进程（sleep），三层均归属同一 Job
            let child_out = out_path.with_file_name("child-tree.json");
            let mut child = Command::new(&exe)
                .args(["--exact", HELPER_TEST_NAME])
                .env(HELPER_MODE_ENV, "tree-child")
                .env(HELPER_OUT_ENV, &child_out)
                .spawn()
                .expect("spawn tree-child");
            let child_json = wait_for_file(&child_out, Duration::from_secs(5));
            let grandchild_pid: u32 = child_json.trim().parse().expect("grandchild pid");
            let payload = TreePayload {
                root_pid: std::process::id(),
                child_pid: child.id(),
                grandchild_pid,
            };
            let tmp = out_path.with_extension("tmp");
            fs::write(&tmp, serde_json::to_vec(&payload).unwrap()).unwrap();
            fs::rename(&tmp, &out_path).unwrap();
            std::thread::sleep(Duration::from_secs(30));
            let _ = child.kill();
        }
        "tree-child" => {
            let grand_out = out_path.with_file_name("grandchild.pid");
            let mut grand = Command::new(&exe)
                .args(["--exact", HELPER_TEST_NAME])
                .env(HELPER_MODE_ENV, "sleep")
                .env(HELPER_OUT_ENV, &grand_out)
                .spawn()
                .expect("spawn grandchild");
            let _ = wait_for_file(&grand_out, Duration::from_secs(5));
            let tmp = out_path.with_extension("tmp");
            fs::write(&tmp, grand.id().to_string()).unwrap();
            fs::rename(&tmp, &out_path).unwrap();
            std::thread::sleep(Duration::from_secs(30));
            let _ = grand.kill();
        }
        "root-exit-leave-child" => {
            let child_out = out_path.with_file_name("lingering-child.pid");
            let child = Command::new(&exe)
                .args(["--exact", HELPER_TEST_NAME])
                .env(HELPER_MODE_ENV, "sleep")
                .env(HELPER_OUT_ENV, &child_out)
                .spawn()
                .expect("spawn lingering child");
            let _ = wait_for_file(&child_out, Duration::from_secs(5));
            let tmp = out_path.with_extension("tmp");
            fs::write(&tmp, child.id().to_string()).unwrap();
            fs::rename(&tmp, &out_path).unwrap();
            // 根进程立刻正常退出，刻意不杀子进程，模拟 Electron 主进程先退而子进程滞留
        }
        "nested-outer" => {
            // 在隔离外层进程内创建外层 Job 并将自己绑定其中，再测试 HostProcess::launch（方案 A 嵌套 Job）
            let outer_job_raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            assert!(!outer_job_raw.is_null(), "outer CreateJobObjectW failed");
            let outer_job = unsafe { OwnedHandle::from_raw_handle(outer_job_raw) };
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok_set = unsafe {
                SetInformationJobObject(
                    outer_job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            assert_ne!(ok_set, 0, "outer SetInformationJobObject failed");
            let ok_assign = unsafe {
                AssignProcessToJobObject(outer_job.as_raw_handle(), GetCurrentProcess())
            };
            assert_ne!(ok_assign, 0, "outer AssignProcessToJobObject failed");

            let inner_dir = out_path.parent().unwrap().join("inner");
            fs::create_dir_all(&inner_dir).unwrap();
            let inner_ready = inner_dir.join("inner.pid");
            std::env::set_var(HELPER_MODE_ENV, "sleep");
            std::env::set_var(HELPER_OUT_ENV, &inner_ready);
            let opts = make_helper_options(&inner_dir, vec![], "nested-inner");

            let result = match HostProcess::launch(&opts) {
                Ok(mut inner_host) => {
                    let _ = wait_for_file(&inner_ready, Duration::from_secs(5));
                    let inner_pid = inner_host.pid();
                    let in_inner = inner_host.is_root_in_job().ok();
                    let inner_handle = open_limited_sync(inner_pid);
                    let in_outer = inner_handle.as_ref().and_then(|h| {
                        let mut flag: i32 = 0;
                        let ok = unsafe {
                            IsProcessInJob(
                                h.as_raw_handle(),
                                outer_job.as_raw_handle() as HANDLE,
                                &mut flag,
                            )
                        };
                        (ok != 0).then_some(flag != 0)
                    });
                    inner_host.kill();
                    let exited = inner_handle
                        .as_ref()
                        .map(|h| wait_pid_exit(h, 3_000))
                        .unwrap_or(true);
                    NestedResult {
                        outer_pid: std::process::id(),
                        launch_ok: true,
                        inner_pid: Some(inner_pid),
                        inner_in_inner_job: in_inner,
                        inner_in_outer_job: in_outer,
                        inner_exited_after_inner_close: Some(exited),
                        error: None,
                    }
                }
                Err(error) => NestedResult {
                    outer_pid: std::process::id(),
                    launch_ok: false,
                    inner_pid: None,
                    inner_in_inner_job: None,
                    inner_in_outer_job: None,
                    inner_exited_after_inner_close: None,
                    error: Some(error.to_string()),
                },
            };

            let tmp = out_path.with_extension("tmp");
            fs::write(&tmp, serde_json::to_vec(&result).unwrap()).unwrap();
            fs::rename(&tmp, &out_path).unwrap();
        }
        "abnormal-exit" => {
            let code: i32 = std::env::var("WT_E1B_EXIT_CODE")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(42);
            std::process::exit(code);
        }
        "pipe-peer" => {
            // 模拟真实 Electron Manager 的 Named Pipe 对端行为，覆盖协作退出全路径
            let behavior = std::env::var("WT_E1B_PEER_BEHAVIOR").expect("WT_E1B_PEER_BEHAVIOR");
            let pipe_name = std::env::var("WEBTOOLS_NATIVE_PIPE").expect("WEBTOOLS_NATIVE_PIPE");
            let mut conn = Connection::connect(&pipe_name, Duration::from_secs(5))
                .expect("peer connect to native pipe");

            // 1. 发送 hello 并读取 hello ACK
            let hello = Envelope::new(
                "hello",
                serde_json::json!({
                    "processId": std::process::id(),
                    "managerVersion": "0.1.0-test",
                    "capabilities": ["launcher-feature-surfaces-v1", "super-panel-settings-v1"]
                }),
            );
            conn.send(&hello).expect("send hello");
            let _ = conn.poll(Duration::from_secs(5)).expect("hello ack");

            if behavior == "stall-pipe-no-read" {
                let tmp = out_path.with_extension("tmp");
                fs::write(&tmp, "stalled-before-shutdown").unwrap();
                fs::rename(&tmp, &out_path).unwrap();
                std::thread::sleep(Duration::from_secs(30));
                std::process::exit(0);
            }

            // 2. 等待宿主发来 shutdown-manager
            let deadline = Instant::now() + Duration::from_secs(10);
            let req = loop {
                assert!(Instant::now() < deadline, "peer timed out waiting for shutdown-manager");
                if let Some(msg) = conn.poll(Duration::from_millis(50)).expect("poll shutdown") {
                    if msg.kind == "shutdown-manager" {
                        break msg;
                    }
                }
            };

            match behavior.as_str() {
                "reject-ack" => {
                    conn.reply(
                        &req,
                        false,
                        Some(serde_json::json!({ "reason": "busy-rejected" })),
                    )
                    .expect("reply reject");
                    std::thread::sleep(Duration::from_secs(30));
                }
                "hang-after-closing" => {
                    conn.reply(&req, true, Some(serde_json::json!({})))
                        .expect("reply ack");
                    let closing = Envelope::new("electron-host-closing", serde_json::json!({}));
                    conn.send(&closing).expect("send closing");
                    let _ = conn.poll(Duration::from_secs(2));
                    std::thread::sleep(Duration::from_secs(30));
                }
                "stall-pipe-after-closing" => {
                    conn.reply(&req, true, Some(serde_json::json!({})))
                        .expect("reply ack");
                    let closing = Envelope::new("electron-host-closing", serde_json::json!({}));
                    conn.send(&closing).expect("send closing");
                    let tmp = out_path.with_extension("tmp");
                    fs::write(&tmp, "stalled-after-closing").unwrap();
                    fs::rename(&tmp, &out_path).unwrap();
                    // 故意停止读取管道并挂起，测试宿主回复 electron-host-closing ACK 写超时路径
                    std::thread::sleep(Duration::from_secs(30));
                }
                "clean-with-closing" | "early-pipe-close" | "nonzero-259-after-closing" => {
                    conn.reply(&req, true, Some(serde_json::json!({})))
                        .expect("reply ack");

                    // 穿插一个无关业务请求，验证退出期会被拒绝 HOST_CLOSING 且不死锁
                    let biz = Envelope::new("super-panel-settings-get", serde_json::json!({}));
                    let biz_id = biz.request_id.clone();
                    conn.send(&biz).expect("send biz during shutdown");
                    let biz_ack = loop {
                        if let Some(m) = conn.poll(Duration::from_secs(5)).expect("poll biz ack") {
                            if m.kind == "ack" && m.payload["replyToId"] == biz_id {
                                break m;
                            }
                        }
                    };
                    let biz_rejected = biz_ack.payload["ok"] == false
                        && biz_ack.payload["error"]["code"] == "HOST_CLOSING";

                    // 发送退订控制消息，验证允许退订通过
                    let unsub = Envelope::new(
                        "plugin-clipboard-subscribe-v1",
                        serde_json::json!({ "enabled": false }),
                    );
                    let unsub_id = unsub.request_id.clone();
                    conn.send(&unsub).expect("send unsub");
                    let unsub_ack = loop {
                        if let Some(m) = conn.poll(Duration::from_secs(5)).expect("poll unsub ack") {
                            if m.kind == "ack" && m.payload["replyToId"] == unsub_id {
                                break m;
                            }
                        }
                    };
                    let unsub_ok = unsub_ack.payload["ok"] == true;

                    // 发送 electron-host-closing 并硬性等待收到 ACK 才退出
                    let closing = Envelope::new("electron-host-closing", serde_json::json!({}));
                    let closing_id = closing.request_id.clone();
                    conn.send(&closing).expect("send electron-host-closing");
                    let closing_ack = loop {
                        if let Some(m) = conn.poll(Duration::from_secs(5)).expect("poll closing ack")
                        {
                            if m.kind == "ack" && m.payload["replyToId"] == closing_id {
                                break m;
                            }
                        }
                    };
                    let closing_ok = closing_ack.payload["ok"] == true;

                    let report = serde_json::json!({
                        "bizRejectedHostClosing": biz_rejected,
                        "unsubOk": unsub_ok,
                        "closingAckOk": closing_ok
                    });
                    let tmp = out_path.with_extension("tmp");
                    fs::write(&tmp, serde_json::to_vec(&report).unwrap()).unwrap();
                    fs::rename(&tmp, &out_path).unwrap();

                    if behavior == "early-pipe-close" {
                        // 主动先关闭管道，再延迟 150ms 退出，验证宿主不会误判强杀
                        drop(conn);
                        std::thread::sleep(Duration::from_millis(150));
                        std::process::exit(0);
                    } else if behavior == "nonzero-259-after-closing" {
                        drop(conn);
                        std::process::exit(259);
                    } else {
                        drop(conn);
                        std::process::exit(0);
                    }
                }
                other => panic!("unknown peer behavior: {other}"),
            }
        }
        other => panic!("unexpected helper mode: {other}"),
    }
}

/// 测试同步互斥锁，防止同进程并行测试间互相覆盖 `WT_E1B_HELPER_*` 环境变量。
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn command_line_and_env_roundtrip_via_real_create_process() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir = unique_temp_dir("roundtrip");
    let out_file = dir.join("roundtrip.json");

    // 刻意在父进程注入应被清除的变量，验证 CreateProcessW 环境块正确删除与覆盖
    std::env::set_var("ELECTRON_RUN_AS_NODE", "1");
    std::env::set_var("NODE_OPTIONS", "--inspect");
    std::env::set_var(HELPER_MODE_ENV, "roundtrip");
    std::env::set_var(HELPER_OUT_ENV, &out_file);

    // 使用与 libtest 不冲突的 `--skip` 携带特殊参数进行真实往返验证（空格、中文、双引号、连续/末尾反斜杠、空串）
    let special_args = vec![
        "--skip".to_string(),
        "".to_string(),
        "--skip".to_string(),
        "with spaces".to_string(),
        "--skip".to_string(),
        "中文 参数 😀".to_string(),
        "--skip".to_string(),
        r#"quote "inside" here"#.to_string(),
        "--skip".to_string(),
        r"trailing\slash\".to_string(),
        "--skip".to_string(),
        r#"space and trailing\slash\"#.to_string(),
        "--skip".to_string(),
        r#"two\\quotes\\"here""#.to_string(),
        "--skip".to_string(),
        "--manager-only".to_string(),
        "--skip".to_string(),
        "--phase4g-manager-test".to_string(),
    ];
    let opts = make_helper_options(&dir, special_args.clone(), "roundtrip");
    let mut host = HostProcess::launch(&opts).expect("launch roundtrip helper");

    // 清理父测试环境，避免污染后续用例
    std::env::remove_var(HELPER_MODE_ENV);
    std::env::remove_var(HELPER_OUT_ENV);
    std::env::remove_var("ELECTRON_RUN_AS_NODE");
    std::env::remove_var("NODE_OPTIONS");

    let status = host
        .wait_for_exit_timeout(Duration::from_secs(10))
        .expect("wait_for_exit_timeout")
        .expect("roundtrip helper should exit cleanly");
    assert!(status.success(), "helper exited with {status:?}");
    host.close_job_after_exit();

    let raw = wait_for_file(&out_file, Duration::from_secs(2));
    let payload: RoundtripPayload = serde_json::from_str(&raw).unwrap();

    // 核验 argv[0] 与全部特殊参数顺序和内容逐字符往返一致
    let expected_exe = std::env::current_exe().unwrap();
    assert_eq!(
        PathBuf::from(&payload.args[0]),
        expected_exe,
        "argv[0] mismatch"
    );
    let mut expected_args = vec!["--exact".to_string(), HELPER_TEST_NAME.to_string()];
    expected_args.extend(special_args);
    assert_eq!(&payload.args[1..], expected_args.as_slice());

    // 核验 14 个受控环境变量语义
    assert_eq!(payload.env.get("ELECTRON_RUN_AS_NODE"), Some(&None));
    assert_eq!(payload.env.get("NODE_OPTIONS"), Some(&None));
    assert_eq!(
        payload.env.get("WEBTOOLS_ELECTRON_HOST_ONLY"),
        Some(&Some("1".to_string()))
    );
    assert_eq!(
        payload.env.get("WEBTOOLS_MANAGER_ONLY"),
        Some(&Some("1".to_string()))
    );
    assert_eq!(
        payload.env.get("WEBTOOLS_MANAGER_TEST_PROFILE"),
        Some(&Some(opts.profile.to_string_lossy().into_owned()))
    );
    assert_eq!(
        payload.env.get("WEBTOOLS_NATIVE_PIPE"),
        Some(&Some(opts.pipe.clone()))
    );
    assert_eq!(
        payload.env.get("WEBTOOLS_NATIVE_HOST_PID"),
        Some(&Some(std::process::id().to_string()))
    );
    assert!(payload
        .env
        .get("WEBTOOLS_NATIVE_HOST_EXE")
        .and_then(|v| v.as_ref())
        .is_some());
    assert_eq!(
        payload.env.get("WEBTOOLS_NATIVE_PIPE_TOKEN"),
        Some(&Some("e1b-test-token-do-not-log".to_string()))
    );
    assert_eq!(
        payload.env.get("WEBTOOLS_STARTUP_TRACE_DIR"),
        Some(&Some(
            opts.trace_dir.as_ref().unwrap().to_string_lossy().into_owned()
        ))
    );
    assert_eq!(
        payload.env.get("WEBTOOLS_IDLE_GRACE_MS"),
        Some(&Some("90000".to_string()))
    );
    assert_eq!(
        payload.env.get("WEBTOOLS_INITIAL_SURFACE"),
        Some(&Some("manager".to_string()))
    );
    let expected_temp = dir.to_string_lossy().into_owned();
    assert_eq!(payload.env.get("TEMP"), Some(&Some(expected_temp.clone())));
    assert_eq!(payload.env.get("TMP"), Some(&Some(expected_temp)));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn root_child_and_grandchild_inherit_controlled_job_and_cleanup_on_kill() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir = unique_temp_dir("tree");
    let out_file = dir.join("tree.json");
    std::env::set_var(HELPER_MODE_ENV, "tree-root");
    std::env::set_var(HELPER_OUT_ENV, &out_file);

    let opts = make_helper_options(&dir, vec![], "tree");
    let mut host = HostProcess::launch(&opts).expect("launch tree-root");

    std::env::remove_var(HELPER_MODE_ENV);
    std::env::remove_var(HELPER_OUT_ENV);

    assert!(
        host.is_root_in_job().expect("is_root_in_job"),
        "root process must already be in controlled Job right after launch"
    );

    let raw = wait_for_file(&out_file, Duration::from_secs(10));
    let tree: TreePayload = serde_json::from_str(&raw).unwrap();
    assert_eq!(tree.root_pid, host.pid());

    let root_h = open_limited_sync(tree.root_pid).expect("open root");
    let child_h = open_limited_sync(tree.child_pid).expect("open child");
    let grand_h = open_limited_sync(tree.grandchild_pid).expect("open grandchild");

    assert!(host.contains_process(root_h.as_handle()).unwrap());
    assert!(host.contains_process(child_h.as_handle()).unwrap());
    assert!(host.contains_process(grand_h.as_handle()).unwrap());

    let member_pids = host.job_member_pids().expect("job_member_pids");
    assert!(member_pids.contains(&tree.root_pid), "missing root in {member_pids:?}");
    assert!(member_pids.contains(&tree.child_pid), "missing child in {member_pids:?}");
    assert!(
        member_pids.contains(&tree.grandchild_pid),
        "missing grandchild in {member_pids:?}"
    );

    // 仅清理当前受控 Job（绝不扫系统进程表），三层受控进程全部回收
    host.kill();
    assert!(wait_pid_exit(&root_h, 5_000), "root did not exit");
    assert!(wait_pid_exit(&child_h, 5_000), "child did not exit");
    assert!(wait_pid_exit(&grand_h, 5_000), "grandchild did not exit");
    assert!(!host.is_running());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn two_independent_host_jobs_are_strictly_isolated() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir_a = unique_temp_dir("iso-a");
    let dir_b = unique_temp_dir("iso-b");
    let out_a = dir_a.join("a.pid");
    let out_b = dir_b.join("b.pid");

    std::env::set_var(HELPER_MODE_ENV, "sleep");
    std::env::set_var(HELPER_OUT_ENV, &out_a);
    let mut host_a = HostProcess::launch(&make_helper_options(&dir_a, vec![], "iso-a"))
        .expect("launch host A");

    std::env::set_var(HELPER_OUT_ENV, &out_b);
    let mut host_b = HostProcess::launch(&make_helper_options(&dir_b, vec![], "iso-b"))
        .expect("launch host B");

    std::env::remove_var(HELPER_MODE_ENV);
    std::env::remove_var(HELPER_OUT_ENV);

    let _ = wait_for_file(&out_a, Duration::from_secs(5));
    let _ = wait_for_file(&out_b, Duration::from_secs(5));

    let handle_a = open_limited_sync(host_a.pid()).expect("open A");
    let handle_b = open_limited_sync(host_b.pid()).expect("open B");

    assert!(host_a.is_root_in_job().unwrap());
    assert!(host_b.is_root_in_job().unwrap());
    assert!(!host_a.contains_process(handle_b.as_handle()).unwrap());
    assert!(!host_b.contains_process(handle_a.as_handle()).unwrap());
    assert!(!host_a.job_member_pids().unwrap().contains(&host_b.pid()));
    assert!(!host_b.job_member_pids().unwrap().contains(&host_a.pid()));

    // 结束 A 绝不影响 B
    host_a.kill();
    assert!(wait_pid_exit(&handle_a, 5_000));
    assert!(host_b.is_running(), "killing Job A must not affect Job B");

    host_b.kill();
    assert!(wait_pid_exit(&handle_b, 5_000));

    let _ = fs::remove_dir_all(&dir_a);
    let _ = fs::remove_dir_all(&dir_b);
}

#[test]
fn clean_root_exit_reaps_remaining_job_child_without_table_scan() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir = unique_temp_dir("clean-exit");
    let out_file = dir.join("child.pid");
    std::env::set_var(HELPER_MODE_ENV, "root-exit-leave-child");
    std::env::set_var(HELPER_OUT_ENV, &out_file);

    let mut host = HostProcess::launch(&make_helper_options(&dir, vec![], "clean-exit"))
        .expect("launch root-exit-leave-child");

    std::env::remove_var(HELPER_MODE_ENV);
    std::env::remove_var(HELPER_OUT_ENV);

    let child_pid: u32 = wait_for_file(&out_file, Duration::from_secs(5))
        .trim()
        .parse()
        .expect("child pid");
    let child_h = open_limited_sync(child_pid).expect("open lingering child");

    let status = host
        .wait_for_exit_timeout(Duration::from_secs(5))
        .expect("wait_for_exit_timeout")
        .expect("root should exit cleanly");
    assert!(status.success());
    assert!(
        host.contains_process(child_h.as_handle()).unwrap(),
        "lingering child must remain tracked by Job even after root exited"
    );

    // 正常退出收尾：关闭 Job 即可清理滞留子进程，且重复调用幂等安全
    host.close_job_after_exit();
    host.close_job_after_exit();
    assert!(wait_pid_exit(&child_h, 5_000), "lingering job child did not exit");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn nested_job_launch_succeeds_or_fails_diagnostically_without_orphan() {
    let _guard = ENV_LOCK.lock().unwrap();
    let dir = unique_temp_dir("nested");
    let out_file = dir.join("nested-result.json");
    let exe = std::env::current_exe().expect("current exe");

    let status = Command::new(&exe)
        .args(["--exact", HELPER_TEST_NAME])
        .env(HELPER_MODE_ENV, "nested-outer")
        .env(HELPER_OUT_ENV, &out_file)
        .status()
        .expect("spawn nested-outer");
    assert!(status.success(), "nested-outer failed: {status:?}");

    let raw = wait_for_file(&out_file, Duration::from_secs(5));
    let res: NestedResult = serde_json::from_str(&raw).unwrap();
    eprintln!("nested-job verification result: {res:?}");

    if res.launch_ok {
        assert_eq!(res.inner_in_inner_job, Some(true));
        assert_eq!(res.inner_in_outer_job, Some(true));
        assert_eq!(res.inner_exited_after_inner_close, Some(true));
    } else {
        // 若宿主策略拒绝嵌套 Job，必须返回带阶段名的明确诊断错误，且不能泄漏内层 PID
        let msg = res.error.expect("diagnostic error required");
        assert!(!msg.is_empty());
        assert!(res.inner_pid.is_none());
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn launch_rejects_nonexistent_executable_cleanly() {
    let dir = unique_temp_dir("bad-exe");
    let opts = HostOptions {
        exe: dir.join("definitely-does-not-exist-webtools.exe"),
        args: vec![],
        pipe: "WebTools.NativeHost.Manager.v1.BadExe".into(),
        token: Some("SUPER-SECRET-TOKEN-NEVER-LEAK".into()),
        profile: dir.join("profile"),
        trace_dir: None,
        temp_dir: None,
        idle_grace_ms: None,
        initial_surface_hint: None,
    };
    let err = HostProcess::launch(&opts).err().expect("launch must fail");
    let msg = err.to_string();
    assert!(
        msg.contains("CreateProcessW(PROC_THREAD_ATTRIBUTE_JOB_LIST)"),
        "diagnostic stage prefix missing in error: {msg}"
    );
    assert!(
        !msg.contains("SUPER-SECRET-TOKEN-NEVER-LEAK"),
        "error message must never leak authentication token: {msg}"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn exit_codes_zero_42_and_259_still_active_are_all_preserved_verbatim() {
    let _guard = ENV_LOCK.lock().unwrap();
    for expected_code in [0u32, 42u32, 259u32] {
        let dir = unique_temp_dir(&format!("exit-{expected_code}"));
        let out_file = dir.join("unused.txt");
        std::env::set_var(HELPER_MODE_ENV, "abnormal-exit");
        std::env::set_var(HELPER_OUT_ENV, &out_file);
        std::env::set_var("WT_E1B_EXIT_CODE", expected_code.to_string());

        let mut host = HostProcess::launch(&make_helper_options(
            &dir,
            vec![],
            &format!("exit-{expected_code}"),
        ))
        .expect("launch exit-code helper");

        std::env::remove_var(HELPER_MODE_ENV);
        std::env::remove_var(HELPER_OUT_ENV);
        std::env::remove_var("WT_E1B_EXIT_CODE");

        let code = host
            .wait_for_exit_timeout_code(Duration::from_secs(5))
            .expect("wait_for_exit_timeout_code")
            .expect("process should exit");
        assert_eq!(
            code, expected_code,
            "raw exit code {expected_code} must not be coerced or lost"
        );
        assert!(!host.is_running());
        assert!(
            !host.close_job_after_exit(),
            "closing after natural exit must not report forced kill"
        );
        assert!(!host.close_job_after_exit());
        assert!(!host.kill());
        let _ = fs::remove_dir_all(&dir);
    }
}

fn spawn_pipe_peer(
    tag: &str,
    behavior: &str,
) -> (PathBuf, PathBuf, HostProcess, HostSession) {
    let dir = unique_temp_dir(tag);
    let out_file = dir.join("peer-report.json");
    let pipe = format!("WebTools.NativeHost.Manager.v1.E1BPeer.{tag}.{}", std::process::id());
    let server = PipeServer::bind(&pipe).expect("bind pipe");

    std::env::set_var(HELPER_MODE_ENV, "pipe-peer");
    std::env::set_var(HELPER_OUT_ENV, &out_file);
    std::env::set_var("WT_E1B_PEER_BEHAVIOR", behavior);

    let mut opts = make_helper_options(&dir, vec![], tag);
    opts.pipe = pipe;
    let host = HostProcess::launch(&opts).expect("launch pipe peer");

    std::env::remove_var(HELPER_MODE_ENV);
    std::env::remove_var(HELPER_OUT_ENV);
    std::env::remove_var("WT_E1B_PEER_BEHAVIOR");

    let conn = server.accept().expect("accept peer");
    assert_eq!(conn.client_process_id().ok(), Some(host.pid()));
    let mut session = HostSession::new(conn);
    // 故意安装一个会 panic 的 panel_handler，证明退出期间绝不会调用可能阻塞 UI 的业务 handler
    session.set_panel_handler(Box::new(|_| {
        panic!("panel_handler must NEVER be invoked during shutdown!");
    }));
    let hello = session
        .wait_for_hello(Duration::from_secs(5))
        .expect("peer hello");
    assert_eq!(hello.process_id, host.pid());
    (dir, out_file, host, session)
}

#[test]
fn cooperative_shutdown_real_pipe_handles_closing_handshake_rejects_business_and_exits_zero() {
    let _guard = ENV_LOCK.lock().unwrap();
    let (dir, out_file, mut host, mut session) =
        spawn_pipe_peer("coop-clean", "clean-with-closing");
    let root_h = open_limited_sync(host.pid()).expect("open peer");

    let outcome = cooperative_shutdown(
        &mut host,
        &mut session,
        CooperativeShutdownOptions::active_shutdown(),
    );
    assert_eq!(outcome.disposition, ShutdownDisposition::CleanExitZero);
    assert_eq!(outcome.shutdown_ack_ok, Some(true));
    assert!(outcome.closing_handshake_handled);
    assert_eq!(outcome.natural_exit_code, Some(0));
    assert!(!outcome.forced_kill_live_manager);
    assert!(wait_pid_exit(&root_h, 2_000));

    let report: serde_json::Value =
        serde_json::from_str(&wait_for_file(&out_file, Duration::from_secs(2))).unwrap();
    assert_eq!(report["bizRejectedHostClosing"], true);
    assert_eq!(report["unsubOk"], true);
    assert_eq!(report["closingAckOk"], true);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cooperative_shutdown_real_pipe_waits_for_clean_exit_after_early_pipe_close() {
    let _guard = ENV_LOCK.lock().unwrap();
    let (dir, _out_file, mut host, mut session) =
        spawn_pipe_peer("coop-early-close", "early-pipe-close");
    let root_h = open_limited_sync(host.pid()).expect("open peer");

    let outcome = cooperative_shutdown(
        &mut host,
        &mut session,
        CooperativeShutdownOptions::active_shutdown(),
    );
    assert_eq!(outcome.disposition, ShutdownDisposition::CleanExitZero);
    assert_eq!(outcome.shutdown_ack_ok, Some(true));
    assert!(outcome.closing_handshake_handled);
    assert!(outcome.pipe_closed_during_wait);
    assert_eq!(outcome.natural_exit_code, Some(0));
    assert!(!outcome.forced_kill_live_manager);
    assert!(wait_pid_exit(&root_h, 2_000));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cooperative_shutdown_real_pipe_preserves_nonzero_259_without_forcing_kill() {
    let _guard = ENV_LOCK.lock().unwrap();
    let (dir, _out_file, mut host, mut session) =
        spawn_pipe_peer("coop-259", "nonzero-259-after-closing");

    let outcome = cooperative_shutdown(
        &mut host,
        &mut session,
        CooperativeShutdownOptions::active_shutdown(),
    );
    assert_eq!(outcome.disposition, ShutdownDisposition::ExitedNonZero(259));
    assert_eq!(outcome.natural_exit_code, Some(259));
    assert!(outcome.closing_handshake_handled);
    assert!(!outcome.forced_kill_live_manager);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cooperative_shutdown_real_pipe_forces_kill_on_rejected_ack_and_on_hang_timeout() {
    let _guard = ENV_LOCK.lock().unwrap();
    // 1. 拒绝 ACK
    let (dir1, _out1, mut host1, mut session1) = spawn_pipe_peer("coop-reject", "reject-ack");
    let h1 = open_limited_sync(host1.pid()).expect("open peer1");
    let out1 = cooperative_shutdown(
        &mut host1,
        &mut session1,
        CooperativeShutdownOptions::active_shutdown(),
    );
    assert_eq!(out1.disposition, ShutdownDisposition::ForcedKillAfterError);
    assert_eq!(out1.shutdown_ack_ok, Some(false));
    assert_eq!(out1.natural_exit_code, None);
    assert!(out1.forced_kill_live_manager);
    assert!(wait_pid_exit(&h1, 3_000));
    let _ = fs::remove_dir_all(&dir1);

    // 2. 收到 ACK 并握手后仍卡死不退出 -> 有界超时强杀
    let (dir2, _out2, mut host2, mut session2) =
        spawn_pipe_peer("coop-hang", "hang-after-closing");
    let h2 = open_limited_sync(host2.pid()).expect("open peer2");
    let out2 = cooperative_shutdown(
        &mut host2,
        &mut session2,
        CooperativeShutdownOptions {
            send_shutdown_request: true,
            ack_timeout: Duration::from_millis(800),
            exit_timeout: Duration::from_millis(250),
        },
    );
    assert_eq!(out2.disposition, ShutdownDisposition::ForcedKillAfterTimeout);
    assert_eq!(out2.shutdown_ack_ok, Some(true));
    assert!(out2.closing_handshake_handled);
    assert_eq!(out2.natural_exit_code, None);
    assert!(out2.forced_kill_live_manager);
    assert!(wait_pid_exit(&h2, 3_000));
    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn cooperative_shutdown_real_pipe_unblocks_and_kills_when_peer_stalls_writes() {
    let _guard = ENV_LOCK.lock().unwrap();

    // 1. 发送 shutdown-manager 时对端停止读取且缓冲写满 -> ack_timeout 内超时并强杀受控进程
    let (dir1, out1, mut host1, mut session1) =
        spawn_pipe_peer("coop-stall-req", "stall-pipe-no-read");
    let h1 = open_limited_sync(host1.pid()).expect("open stalled peer1");
    assert_eq!(
        wait_for_file(&out1, Duration::from_secs(5)),
        "stalled-before-shutdown"
    );
    let base = Envelope::new("pad", serde_json::json!({ "p": "" }));
    let pad_len = 65_536usize.saturating_sub(webtools_ipc::encode(&base).unwrap().len());
    session1
        .connection()
        .send(&Envelope::new(
            "pad",
            serde_json::json!({ "p": "x".repeat(pad_len) }),
        ))
        .expect("fill 64KB buffer");

    let started1 = Instant::now();
    let res1 = cooperative_shutdown(
        &mut host1,
        &mut session1,
        CooperativeShutdownOptions {
            send_shutdown_request: true,
            ack_timeout: Duration::from_millis(120),
            exit_timeout: Duration::from_millis(200),
        },
    );
    let elapsed1 = started1.elapsed();
    eprintln!("[r2-pipe-bench] coop_shutdown_stalled_request_elapsed={elapsed1:?}");
    assert_eq!(res1.disposition, ShutdownDisposition::ForcedKillAfterError);
    assert_eq!(res1.shutdown_ack_ok, Some(false));
    assert!(!res1.closing_handshake_handled);
    assert!(res1.forced_kill_live_manager);
    assert_eq!(res1.natural_exit_code, None);
    assert!(elapsed1 < Duration::from_secs(2));
    assert!(wait_pid_exit(&h1, 3_000));
    let _ = fs::remove_dir_all(&dir1);

    // 2. 收到 shutdown-manager ACK 后对端发 electron-host-closing 随即停止读取 ->
    //    回复 ACK 写入受 exit_timeout 约束超时失败，ShutdownOutcome.closing_handshake_handled 必须为 false
    let (dir2, out2, mut host2, mut session2) =
        spawn_pipe_peer("coop-stall-closing", "stall-pipe-after-closing");
    let h2 = open_limited_sync(host2.pid()).expect("open stalled peer2");
    session2
        .shutdown_manager(Duration::from_secs(2))
        .expect("shutdown-manager ACK should succeed before peer stalls");
    assert_eq!(
        wait_for_file(&out2, Duration::from_secs(5)),
        "stalled-after-closing"
    );
    session2
        .connection()
        .send(&Envelope::new(
            "pad",
            serde_json::json!({ "p": "y".repeat(pad_len) }),
        ))
        .expect("fill 64KB buffer before closing reply");

    let started2 = Instant::now();
    let res2 = cooperative_shutdown(
        &mut host2,
        &mut session2,
        CooperativeShutdownOptions {
            send_shutdown_request: false,
            ack_timeout: Duration::from_millis(120),
            exit_timeout: Duration::from_millis(150),
        },
    );
    let elapsed2 = started2.elapsed();
    eprintln!("[r2-pipe-bench] coop_shutdown_stalled_closing_reply_elapsed={elapsed2:?}");
    assert_eq!(
        res2.disposition,
        ShutdownDisposition::ForcedKillAfterTimeout
    );
    assert!(
        !res2.closing_handshake_handled,
        "ShutdownOutcome must NOT report handshake handled when ACK write timed out"
    );
    assert!(res2.pipe_closed_during_wait);
    assert!(res2.forced_kill_live_manager);
    assert_eq!(res2.natural_exit_code, None);
    assert!(elapsed2 < Duration::from_secs(2));
    assert!(wait_pid_exit(&h2, 3_000));
    let _ = fs::remove_dir_all(&dir2);
}

#[test]
fn production_host_source_contains_zero_toolhelp_or_adopt_tree_references() {
    fn non_comment_code(src: &str) -> String {
        src.lines()
            .filter(|line| {
                let trimmed = line.trim_start();
                !trimmed.starts_with("//")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    let host_code = non_comment_code(include_str!("../src/host.rs"));
    let spawn_code = non_comment_code(include_str!("../src/windows_spawn.rs"));
    for forbidden in [
        "CreateToolhelp32Snapshot",
        "PROCESSENTRY32W",
        "adopt_tree",
        "descendants(",
        "JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK",
        "PROCESS_ALL_ACCESS",
    ] {
        assert!(
            !host_code.contains(forbidden),
            "host.rs code must not contain forbidden symbol {forbidden}"
        );
        assert!(
            !spawn_code.contains(forbidden),
            "windows_spawn.rs code must not contain forbidden symbol {forbidden}"
        );
    }
    let _ = OsString::new();
}
