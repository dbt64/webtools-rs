//! 后台低优先级顺序预读模块：在不启动任何 Electron 进程的前提下，
//! 将 Manager 启动核心文件页温热至 Windows Standby List，改善首次冷启动体验。

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_PREFETCH_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const PREFETCH_CHUNK_BYTES: usize = 256 * 1024;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PrefetchStats {
    pub files: usize,
    pub bytes: u64,
    pub stopped_early: bool,
}

/// 组装需要预读的 Manager 与用户配置文件路径（保持顺序且去重）。
pub fn collect_targets(manager_exe: Option<&Path>, profile_root: &Path) -> Vec<PathBuf> {
    let mut raw: Vec<PathBuf> = Vec::new();
    if let Some(exe) = manager_exe {
        raw.push(exe.to_path_buf());
        if let Some(dir) = exe.parent() {
            raw.push(dir.join("resources").join("app.asar"));
            raw.push(dir.join("v8_context_snapshot.bin"));
            raw.push(dir.join("icudtl.dat"));
            raw.push(dir.join("resources.pak"));
            raw.push(dir.join("chrome_100_percent.pak"));
            raw.push(dir.join("chrome_200_percent.pak"));
            raw.push(dir.join("d3dcompiler_47.dll"));
            raw.push(dir.join("ffmpeg.dll"));
            raw.push(dir.join("libEGL.dll"));
            raw.push(dir.join("libGLESv2.dll"));
        }
    }
    raw.push(profile_root.join("nook-data.json"));
    raw.push(profile_root.join("plugins").join("registry.json"));

    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for path in raw {
        let key = path.to_string_lossy().to_ascii_lowercase();
        if seen.insert(key) {
            out.push(path);
        }
    }
    out
}

/// 在预算上限内顺序只读文件页并立刻丢弃用户态缓冲，不驻留进程工作集。
pub fn prefetch_files_with_budget(
    paths: &[PathBuf],
    max_total_bytes: u64,
    cancelled: &AtomicBool,
) -> PrefetchStats {
    let mut stats = PrefetchStats::default();
    let mut buffer = vec![0u8; PREFETCH_CHUNK_BYTES];

    for path in paths {
        if cancelled.load(Ordering::Relaxed) || stats.bytes >= max_total_bytes {
            stats.stopped_early = true;
            break;
        }
        let Ok(metadata) = std::fs::metadata(path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(mut file) = File::open(path) else {
            continue;
        };
        let mut read_any = false;
        loop {
            if cancelled.load(Ordering::Relaxed) {
                stats.stopped_early = true;
                break;
            }
            if stats.bytes >= max_total_bytes {
                let mut probe = [0u8; 1];
                if matches!(file.read(&mut probe), Ok(n) if n > 0) {
                    stats.stopped_early = true;
                }
                break;
            }
            let remaining = (max_total_bytes - stats.bytes) as usize;
            let limit = remaining.min(buffer.len());
            match file.read(&mut buffer[..limit]) {
                Ok(0) => break,
                Ok(n) => {
                    stats.bytes += n as u64;
                    read_any = true;
                }
                Err(_) => break,
            }
        }
        if read_any {
            stats.files += 1;
        }
        if stats.stopped_early {
            break;
        }
    }
    stats
}

struct BackgroundThreadPriorityGuard {
    entered: bool,
}

impl BackgroundThreadPriorityGuard {
    fn enter() -> Self {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        let entered = unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN as i32) != 0
        };
        Self { entered }
    }
}

impl Drop for BackgroundThreadPriorityGuard {
    fn drop(&mut self) {
        if !self.entered {
            return;
        }
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_END,
        };
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END as i32);
        }
    }
}

/// 延迟指定时间后在后台低 I/O 优先级线程中执行一次顺序预读，支持提前取消。
pub fn schedule(
    manager_exe: Option<PathBuf>,
    profile_root: PathBuf,
    delay: Duration,
    cancelled: Arc<AtomicBool>,
) -> Option<std::thread::JoinHandle<()>> {
    let builder = std::thread::Builder::new().name("manager-cache-prefetch".into());
    builder
        .spawn(move || {
            let deadline = Instant::now() + delay;
            while Instant::now() < deadline {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                std::thread::sleep(remaining.min(Duration::from_millis(200)));
            }
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            let targets = collect_targets(manager_exe.as_deref(), &profile_root);
            let _priority = BackgroundThreadPriorityGuard::enter();
            let stats = prefetch_files_with_budget(&targets, MAX_PREFETCH_TOTAL_BYTES, &cancelled);
            eprintln!(
                "prefetch: warmed {} file(s) ({} bytes, stopped_early={})",
                stats.files, stats.bytes, stats.stopped_early
            );
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "webtools-prefetch-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn collects_expected_targets_in_order_without_duplicates() {
        let exe = PathBuf::from(r"C:\Program Files\WebTools\Manager\WebTools.exe");
        let profile = PathBuf::from(r"C:\Users\demo\AppData\Roaming\Nook");
        let targets = collect_targets(Some(&exe), &profile);
        assert_eq!(targets[0], exe);
        assert_eq!(
            targets[1],
            PathBuf::from(r"C:\Program Files\WebTools\Manager\resources\app.asar")
        );
        assert!(targets.contains(&PathBuf::from(
            r"C:\Program Files\WebTools\Manager\resources.pak"
        )));
        assert!(targets.contains(&PathBuf::from(
            r"C:\Program Files\WebTools\Manager\chrome_100_percent.pak"
        )));
        assert!(targets.contains(&PathBuf::from(
            r"C:\Program Files\WebTools\Manager\chrome_200_percent.pak"
        )));
        assert!(targets.contains(&PathBuf::from(
            r"C:\Program Files\WebTools\Manager\d3dcompiler_47.dll"
        )));
        assert!(targets.contains(&profile.join("nook-data.json")));
        assert!(targets.contains(&profile.join("plugins").join("registry.json")));
        assert_eq!(targets.len(), 13);
    }

    #[test]
    fn skips_missing_files_and_respects_budget_and_cancellation() {
        let root = temp_dir("budget");
        let file_a = root.join("a.bin");
        let file_b = root.join("b.bin");
        let missing = root.join("missing.bin");
        std::fs::write(&file_a, vec![1u8; 64]).unwrap();
        std::fs::write(&file_b, vec![2u8; 128]).unwrap();

        let cancelled = AtomicBool::new(false);
        let stats = prefetch_files_with_budget(
            &[missing, file_a.clone(), file_b.clone()],
            100,
            &cancelled,
        );
        assert_eq!(stats.bytes, 100);
        assert_eq!(stats.files, 2);
        assert!(stats.stopped_early);

        cancelled.store(true, Ordering::Relaxed);
        let aborted = prefetch_files_with_budget(&[file_a, file_b], 1024, &cancelled);
        assert_eq!(aborted.bytes, 0);
        assert_eq!(aborted.files, 0);
        assert!(aborted.stopped_early);

        let _ = std::fs::remove_dir_all(&root);
    }
}
