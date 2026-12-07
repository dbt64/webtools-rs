//! Launcher configuration.
//!
//! The packaged build must work without environment variables: everything the
//! user can tune lives in `webtools-launcher.json` next to the executable.
//! Environment variables still win so the bench harness can override a field.

use serde::Deserialize;
use std::path::PathBuf;

/// Production shares the existing Nook profile; isolated runs can override it.
pub fn profile_root() -> PathBuf {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .map(|p| p.join("AppData").join("Roaming"))
    });
    resolve_profile_root(
        std::env::var_os("WT_PROFILE_ROOT").map(PathBuf::from),
        cfg!(feature = "production"),
        appdata,
        std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())),
    )
}

fn resolve_profile_root(explicit: Option<PathBuf>, production: bool, appdata: Option<PathBuf>, executable_dir: Option<PathBuf>) -> PathBuf {
    if let Some(root) = explicit { return root; }
    if production {
        if let Some(root) = appdata { return root.join("Nook"); }
    }
    executable_dir.map(|p| p.join("data")).unwrap_or_else(|| PathBuf::from("data"))
}

pub fn default_manager_args(production: bool) -> Vec<String> {
    if production {
        vec!["--manager-only".into()]
    } else {
        vec!["--phase4g-manager-test".into(), "--manager-only".into()]
    }
}

/// An explicit profile is an isolated run even when the binary was built for installation.
pub fn production_mode() -> bool {
    cfg!(feature = "production") && std::env::var_os("WT_PROFILE_ROOT").is_none()
}

#[derive(Deserialize, Default, Clone)]
pub struct Config {
    /// Absolute path to the WebTools Manager executable.
    #[serde(rename = "managerExe", default)]
    pub manager_exe: Option<String>,
    /// "on-input" (default) warms after the first keystroke, "on-show" as soon as the window shows.
    #[serde(rename = "prewarmMode", default)]
    pub prewarm_mode: Option<String>,
    /// Characters required before prewarming; defaults to 2.
    #[serde(rename = "minChars", default)]
    pub min_chars: Option<usize>,
    /// Idle seconds before the manager working set is trimmed; defaults to 30.
    #[serde(rename = "idleTrimSeconds", default)]
    pub idle_trim_seconds: Option<u64>,
    /// 空闲宽限期（秒）：所有窗口与会话释放后 Electron 主进程继续保活的时长，默认 180（3 分钟），设为 0 表示立即退出。
    #[serde(rename = "managerGracePeriodSeconds", default)]
    pub manager_grace_period_seconds: Option<u64>,
    /// 搜索框自动带入剪贴板的有效期（秒），默认 3 秒；设为 0 表示关闭自动带入。
    #[serde(rename = "clipboardAutoPasteSeconds", default)]
    pub clipboard_auto_paste_seconds: Option<u64>,
    /// 启动后是否执行后台低优先级页缓存顺序预读；默认开启。
    #[serde(rename = "prefetchManagerCache", default)]
    pub prefetch_manager_cache: Option<bool>,
    /// Extra arguments passed to the manager (defaults keep it isolated).
    #[serde(rename = "managerArgs", default)]
    pub manager_args: Option<Vec<String>>,
}

impl Config {
    pub fn manager_exe(&self) -> Option<String> {
        let configured = std::env::var("WT_PREWARM_BENCH")
            .ok()
            .or_else(|| self.manager_exe.clone())
            .or_else(|| cfg!(feature = "production").then(|| "Manager\\WebTools.exe".into()))?;
        let path = PathBuf::from(&configured);
        if path.is_absolute() {
            return Some(path.to_string_lossy().into_owned());
        }
        let executable_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        Some(executable_dir.join(path).to_string_lossy().into_owned())
    }

    pub fn prewarm_mode(&self) -> String {
        std::env::var("WT_PREWARM_MODE")
            .ok()
            .or_else(|| self.prewarm_mode.clone())
            .unwrap_or_else(|| "on-input".into())
    }

    /// 返回 Electron 空闲宽限期；环境变量 `WT_MANAGER_GRACE_PERIOD_SECONDS` 优先。
    pub fn manager_grace_period(&self) -> std::time::Duration {
        if let Ok(raw) = std::env::var("WT_MANAGER_GRACE_PERIOD_SECONDS") {
            if let Ok(seconds) = raw.trim().parse::<u64>() {
                return std::time::Duration::from_secs(seconds);
            }
        }
        std::time::Duration::from_secs(self.manager_grace_period_seconds.unwrap_or(180))
    }

    /// 返回搜索框自动带入剪贴板的有效期；环境变量 `WT_CLIPBOARD_AUTO_PASTE_SECONDS` 优先，默认 3 秒，0 表示关闭。
    pub fn clipboard_auto_paste_ttl(&self) -> std::time::Duration {
        if let Ok(raw) = std::env::var("WT_CLIPBOARD_AUTO_PASTE_SECONDS") {
            if let Ok(seconds) = raw.trim().parse::<u64>() {
                return std::time::Duration::from_secs(seconds);
            }
        }
        std::time::Duration::from_secs(self.clipboard_auto_paste_seconds.unwrap_or(3))
    }

    /// 返回是否启用后台低优先级 OS 页缓存顺序预读；环境变量 `WT_PREFETCH_MANAGER_CACHE` 优先，默认开启。
    pub fn prefetch_manager_cache(&self) -> bool {
        if let Ok(raw) = std::env::var("WT_PREFETCH_MANAGER_CACHE") {
            let trimmed = raw.trim().to_ascii_lowercase();
            if matches!(trimmed.as_str(), "0" | "false" | "off" | "no") {
                return false;
            }
            if matches!(trimmed.as_str(), "1" | "true" | "on" | "yes") {
                return true;
            }
        }
        self.prefetch_manager_cache.unwrap_or(true)
    }
}

/// Loads the first config found: `WT_CONFIG`, then the exe directory, then cwd.
pub fn load() -> Config {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(path) = std::env::var("WT_CONFIG") {
        candidates.push(PathBuf::from(path));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("webtools-launcher.json"));
        }
    }
    candidates.push(PathBuf::from("webtools-launcher.json"));

    for path in candidates {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("config: {} unreadable ({error})", path.display());
                continue;
            }
        };
        // Windows editors love to prepend a BOM; serde_json rejects it.
        let text = text.trim_start_matches('\u{feff}');
        match serde_json::from_str::<Config>(text) {
            Ok(config) => {
                eprintln!("config: loaded {}", path.display());
                return config;
            }
            Err(error) => eprintln!("config: {} is invalid ({error}), ignoring", path.display()),
        }
    }
    eprintln!("config: none found, using defaults");
    Config::default()
}

#[cfg(test)]
mod integration_tests {
    use super::*;

    #[test]
    fn production_profile_uses_existing_roaming_nook_directory() {
        assert_eq!(
            resolve_profile_root(None, true, Some(PathBuf::from(r"C:\Users\Example\AppData\Roaming")), Some(PathBuf::from(r"C:\Program Files\WebTools"))),
            PathBuf::from(r"C:\Users\Example\AppData\Roaming\Nook")
        );
    }

    #[test]
    fn isolated_profile_override_wins_even_for_a_production_build() {
        let root = PathBuf::from(r"D:\isolated\profile");
        assert_eq!(resolve_profile_root(Some(root.clone()), true, None, None), root);
    }

    #[test]
    fn manager_arguments_distinguish_installed_and_isolated_modes() {
        assert_eq!(default_manager_args(true), vec!["--manager-only"]);
        assert_eq!(default_manager_args(false), vec!["--phase4g-manager-test", "--manager-only"]);
    }

    #[test]
    fn manager_grace_period_defaults_to_three_minutes_and_respects_config() {
        assert_eq!(Config::default().manager_grace_period(), std::time::Duration::from_secs(180));
        let zero = Config {
            manager_grace_period_seconds: Some(0),
            ..Default::default()
        };
        assert_eq!(zero.manager_grace_period(), std::time::Duration::ZERO);
    }

    #[test]
    fn clipboard_auto_paste_ttl_defaults_to_three_seconds_and_respects_config() {
        assert_eq!(
            Config::default().clipboard_auto_paste_ttl(),
            std::time::Duration::from_secs(3)
        );
        let custom = Config {
            clipboard_auto_paste_seconds: Some(1),
            ..Default::default()
        };
        assert_eq!(
            custom.clipboard_auto_paste_ttl(),
            std::time::Duration::from_secs(1)
        );
        let disabled = Config {
            clipboard_auto_paste_seconds: Some(0),
            ..Default::default()
        };
        assert_eq!(disabled.clipboard_auto_paste_ttl(), std::time::Duration::ZERO);
    }
}
