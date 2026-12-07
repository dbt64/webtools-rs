//! WebTools 安装与卸载辅助进程。
//!
//! 用法：
//! `WebTools.UpdateHelper.exe --check-install|--prepare-install <安装目录>`

use std::process::ExitCode;
use std::time::Duration;
use update_helper::{prepare, targets};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 2 || !matches!(args[0].as_str(), "--check-install" | "--prepare-install") {
        eprintln!("用法：WebTools.UpdateHelper.exe --check-install|--prepare-install <安装目录>");
        return ExitCode::from(2);
    }

    let root = match targets::normalize_install_root(&args[1]) {
        Ok(root) => root,
        Err(_) => {
            eprintln!("无法安全检查 WebTools 安装目录，请退出后台后重试。");
            return ExitCode::from(11);
        }
    };

    if args[0] == "--prepare-install" {
        return match prepare::prepare_install(&root, Duration::from_secs(35)) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) | Err(_) => {
                eprintln!("WebTools 未能正常退出。请从托盘退出后，在当前安装窗口继续重试。");
                ExitCode::from(12)
            }
        };
    }

    let snapshot = match targets::discover(&root) {
        Ok(snapshot) => snapshot,
        Err(_) => {
            eprintln!("无法安全检查 WebTools 安装目录，请退出后台后重试。");
            return ExitCode::from(11);
        }
    };

    if !snapshot.unresolved_candidate_pids.is_empty() {
        eprintln!("无法确认 WebTools 进程是否已退出，请正常退出后台后重试。");
        return ExitCode::from(11);
    }
    if !snapshot.targets.is_empty() {
        eprintln!("WebTools 仍在运行，请从系统托盘正常退出后重试。");
        return ExitCode::from(10);
    }
    ExitCode::SUCCESS
}
