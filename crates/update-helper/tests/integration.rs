//! update-helper 跨进程集成测试（等价替代原 C# WebTools.UpdateHelper.Checks）。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;
use update_helper::{prepare, targets};

fn helper_bin() -> &'static str {
    env!("CARGO_BIN_EXE_webtools_update_helper")
}

fn ensure_fixture_exe() -> &'static PathBuf {
    static FIXTURE: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let status = Command::new(env!("CARGO"))
            .args([
                "build",
                "--manifest-path",
                manifest.to_str().unwrap(),
                "--example",
                "fixture_app",
            ])
            .status()
            .expect("build fixture_app example");
        assert!(status.success(), "fixture_app build failed");

        let helper = PathBuf::from(helper_bin());
        let exe = helper
            .parent()
            .unwrap()
            .join("examples")
            .join("fixture_app.exe");
        assert!(exe.is_file(), "missing fixture_app at {}", exe.display());
        exe
    })
}

fn unique_temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(1);
    let dir = std::env::temp_dir().join(format!(
        "WebTools 更新测试 {tag} {} {}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn spawn_fixture(dir: &Path, exe_name: &str, args: &[&str]) -> Child {
    fs::create_dir_all(dir).unwrap();
    let dst = dir.join(exe_name);
    fs::copy(ensure_fixture_exe(), &dst).unwrap();
    let mut child = Command::new(&dst)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn fixture");
    let mut line = String::new();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "READY");
    child
}

fn stop_child(mut child: Child) {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = writeln!(stdin, "exit");
    }
    if child.try_wait().ok().flatten().is_none() {
        std::thread::sleep(Duration::from_millis(200));
        let _ = child.kill();
    }
    let _ = child.wait();
}

#[test]
fn check_install_detects_exact_process_and_passes_after_exit() {
    let root = unique_temp_dir("check_retry");
    let installed_root = root.join("installed");
    let unrelated_root = root.join("unrelated");

    let mut target = spawn_fixture(
        &installed_root.join("Manager"),
        "WebTools.exe",
        &["--process-fixture"],
    );
    let mut other = spawn_fixture(
        &unrelated_root.join("Manager"),
        "WebTools.exe",
        &["--process-fixture"],
    );

    let check = Command::new(helper_bin())
        .args(["--check-install", installed_root.to_str().unwrap()])
        .status()
        .unwrap();
    assert_eq!(check.code(), Some(10));
    assert!(target.try_wait().unwrap().is_none());
    assert!(other.try_wait().unwrap().is_none());

    if let Some(mut stdin) = target.stdin.take() {
        writeln!(stdin, "exit").unwrap();
    }
    assert!(target.wait().unwrap().success());

    let check_after = Command::new(helper_bin())
        .args(["--check-install", installed_root.to_str().unwrap()])
        .status()
        .unwrap();
    assert_eq!(check_after.code(), Some(0));
    assert!(other.try_wait().unwrap().is_none());

    stop_child(other);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn prepare_install_closes_legacy_window_and_leaves_unrelated_untouched() {
    let root = unique_temp_dir("legacy_window");
    let installed_root = root.join("installed");
    let unrelated_root = root.join("unrelated");

    let mut target = spawn_fixture(
        &installed_root.join("Manager"),
        "WebTools.exe",
        &["--window-fixture"],
    );
    let mut other = spawn_fixture(
        &unrelated_root.join("Manager"),
        "WebTools.exe",
        &["--window-fixture"],
    );

    let status = Command::new(helper_bin())
        .args(["--prepare-install", installed_root.to_str().unwrap()])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    assert!(target.wait().unwrap().success());
    assert!(other.try_wait().unwrap().is_none());

    // WM_CLOSE 让窗口测试进程正常退出
    let _ = prepare::prepare_install(&unrelated_root, Duration::from_secs(5));
    stop_child(other);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cooperative_pipe_preparation_waits_for_both_and_fail_closed_on_refusal() {
    for refuse in [false, true] {
        let root = unique_temp_dir(if refuse { "pipe_refuse" } else { "pipe_accept" });
        let manager_exe = root.join("Manager").join("WebTools.exe");
        fs::create_dir_all(manager_exe.parent().unwrap()).unwrap();
        fs::copy(ensure_fixture_exe(), &manager_exe).unwrap();

        let pipe_name = format!(
            "WebTools.HelperInt.{}.{}",
            std::process::id(),
            if refuse { "refuse" } else { "accept" }
        );
        let mut host = spawn_fixture(
            &root,
            "WebTools.NativeHost.exe",
            &[
                "--host-fixture",
                &pipe_name,
                manager_exe.to_str().unwrap(),
                if refuse { "refuse" } else { "accept" },
            ],
        );

        let prepared =
            prepare::prepare_install_with_pipe(&root, &pipe_name, Duration::from_secs(5)).unwrap();
        assert_eq!(prepared, !refuse);
        if refuse {
            assert!(host.try_wait().unwrap().is_none());
            assert_eq!(targets::discover(&root).unwrap().targets.len(), 2);
            stop_child(host);
        } else {
            assert!(host.wait().unwrap().success());
            assert_eq!(targets::discover(&root).unwrap().targets.len(), 0);
        }
        let _ = fs::remove_dir_all(&root);
    }
}
