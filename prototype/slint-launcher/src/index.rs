//! Local application index.
//!
//! The WPF host and the Electron manager never talk over a live search RPC: the
//! manager publishes a JSON snapshot and both UIs read it. We read the very same
//! file, so the two implementations stay consistent by construction.

mod discovery;
mod matching;

pub use discovery::{system_icon_source, system_launch};
#[cfg(test)]
pub use matching::score_entry;
pub use matching::{compare_names_zh, match_highlight_ranges, score_entry_prepared};

use discovery::{discover_windows_apps, system_apps};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Launch {
    Shortcut {
        path: String,
        arguments: String,
        working_directory: String,
    },
    Executable(String),
    Packaged(String),
    System(String),
    None,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub source: String,
    pub launch: Launch,
    pub icon_reference: String,
    search: SearchFields,
}

impl AppEntry {
    pub fn recent_key(&self) -> String {
        format!("webtools.apps/{}/{}", self.id, self.name)
    }

    // 缓存只在 search.entry 持久化标记，避免两份值不同步。
    pub fn is_over(&self) -> bool {
        crate::search::is_over(&self.search.entry)
    }
}

// LauncherState and existing Manager clients store 16 hexadecimal characters.
// Native discovery supplies provider/path IDs instead. Normalize at admission,
// including old native caches, so a successful launch can actually be learned.
// FNV-1a is a stable identity key here, not a credential or integrity hash.
fn stable_app_id(id: &str) -> String {
    if id.len() == 16 && id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return id.to_ascii_lowercase();
    }
    let hash = id.to_lowercase().bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    });
    format!("{hash:016x}")
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SearchFields {
    entry: crate::search::PreparedEntry,
}

impl SearchFields {
    fn new(name: &str, aliases: &[String], over: bool) -> Self {
        Self {
            entry: crate::search::PreparedEntry::new(name, &[], aliases, "").with_over(over),
        }
    }

    fn normalized_name(&self) -> &str {
        self.entry.normalized_name()
    }
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub index: usize,
    pub score: i32,
    pub recent_rank: usize,
}

pub fn recent_rank(keys: &[String], key: &str) -> usize {
    keys.iter().position(|item| item == key).unwrap_or(usize::MAX)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Index {
    pub apps: Vec<AppEntry>,
    pub origin: String,
}

#[derive(Deserialize)]
struct Snapshot {
    #[serde(rename = "schemaVersion", default)]
    schema_version: i32,
    #[serde(default)]
    apps: Vec<CatalogApp>,
}

fn string_or_default<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn list_or_default<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize)]
struct CatalogApp {
    #[serde(default)]
    pub over: bool,
    #[serde(default, deserialize_with = "string_or_default")]
    id: String,
    #[serde(default, deserialize_with = "string_or_default")]
    name: String,
    #[serde(default, deserialize_with = "list_or_default")]
    aliases: Vec<String>,
    #[serde(default, deserialize_with = "string_or_default")]
    source: String,
    #[serde(default)]
    target: Target,
    #[serde(
        rename = "iconReference",
        default,
        deserialize_with = "string_or_default"
    )]
    icon_reference: String,
}

#[derive(Deserialize, Default)]
struct Target {
    #[serde(default, deserialize_with = "string_or_default")]
    kind: String,
    #[serde(rename = "appId", default, deserialize_with = "string_or_default")]
    app_id: String,
    #[serde(default, deserialize_with = "string_or_default")]
    app: String,
    #[serde(
        rename = "shortcutPath",
        default,
        deserialize_with = "string_or_default"
    )]
    shortcut_path: String,
    #[serde(rename = "targetPath", default, deserialize_with = "string_or_default")]
    target_path: String,
    #[serde(default, deserialize_with = "string_or_default")]
    path: String,
    #[serde(default, deserialize_with = "string_or_default")]
    arguments: String,
    #[serde(
        rename = "workingDirectory",
        default,
        deserialize_with = "string_or_default"
    )]
    working_directory: String,
}

// ---------------------------------------------------------------------- load

impl Index {
    pub fn load() -> Index {
        if cfg!(feature = "production") {
            if let Some(snapshot) = discover_windows_apps() {
                return Index::from_snapshot(snapshot, "Windows AppsFolder");
            }
        }
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(format!("{local}\\WebTools\\app-catalog.v1.json"));
        }
        for path in candidates {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Some(index) = Index::from_json(&text, &path) {
                    return index;
                }
            }
        }
        if cfg!(feature = "production") {
            return Index::from_snapshot(
                Snapshot {
                    schema_version: 1,
                    apps: system_apps(),
                },
                "Windows system apps",
            );
        }
        let fixture = include_str!("../../../fixtures/app-catalog.v1.json");
        Index::from_json(fixture, "fixture").unwrap_or(Index {
            apps: Vec::new(),
            origin: "empty".into(),
        })
    }

    fn from_json(text: &str, origin: &str) -> Option<Index> {
        let snapshot: Snapshot = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("index parse failed for {origin}: {error}");
                return None;
            }
        };
        Some(Self::from_snapshot(snapshot, origin))
    }

    fn from_snapshot(snapshot: Snapshot, origin: &str) -> Index {
        let mut apps: Vec<AppEntry> = Vec::new();
        let mut launch_positions: HashMap<String, usize> = HashMap::new();
        for app in snapshot
            .apps
            .into_iter()
            .filter(|app| !app.name.trim().is_empty())
        {
            let search = SearchFields::new(&app.name, &app.aliases, app.over);
            let launch = match app.target.kind.as_str() {
                "packaged" if !app.target.app_id.is_empty() => {
                    Launch::Packaged(app.target.app_id.clone())
                }
                "system" if system_launch(&app.target.app).is_some() => {
                    Launch::System(app.target.app.clone())
                }
                "shortcut" => {
                    let path = if !app.target.target_path.is_empty() {
                        app.target.target_path.clone()
                    } else {
                        app.target.shortcut_path.clone()
                    };
                    if path.is_empty() {
                        Launch::None
                    } else {
                        Launch::Shortcut {
                            path,
                            arguments: app.target.arguments.clone(),
                            working_directory: app.target.working_directory.clone(),
                        }
                    }
                }
                "executable" if !app.target.path.is_empty() => {
                    Launch::Executable(app.target.path.clone())
                }
                _ => Launch::None,
            };
            let entry = AppEntry {
                id: stable_app_id(&app.id),
                name: app.name,
                aliases: app.aliases,
                source: app.source,
                launch,
                icon_reference: app.icon_reference,
                search,
            };
            if let Some(identity) = launch_identity(&entry.launch) {
                if let Some(position) = launch_positions.get(&identity).copied() {
                    merge_duplicate(&mut apps[position], entry);
                    continue;
                }
                launch_positions.insert(identity, apps.len());
            }
            apps.push(entry);
        }
        Index {
            apps,
            origin: format!("{origin} (schema {})", snapshot.schema_version),
        }
    }

}

fn normalize_path(path: &str) -> String {
    path.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

fn launch_identity(launch: &Launch) -> Option<String> {
    match launch {
        Launch::Packaged(app_id) => Some(format!("packaged:{}", app_id.to_lowercase())),
        Launch::System(app) => Some(format!("system:{}", app.to_lowercase())),
        Launch::Shortcut {
            path,
            arguments,
            working_directory,
        } => Some(file_launch_identity(path, arguments, working_directory)),
        Launch::Executable(path) => Some(file_launch_identity(path, "", "")),
        Launch::None => None,
    }
}

fn file_launch_identity(path: &str, arguments: &str, working_directory: &str) -> String {
    let path_key = normalize_path(path);
    let parent = path_key
        .rsplit_once('\\')
        .map(|(parent, _)| parent.to_string())
        .unwrap_or_default();
    let directory_key = normalize_path(working_directory);
    let directory_key = if directory_key == parent {
        String::new()
    } else {
        directory_key
    };
    let arguments_key = arguments
        .split_whitespace()
        .filter(|argument| {
            !argument
                .to_ascii_lowercase()
                .starts_with("--source-shortcut-location=")
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("file:{path_key}\u{1f}{arguments_key}\u{1f}{directory_key}")
}

fn source_priority(source: &str) -> u8 {
    match source {
        "packaged" | "start-apps" => 3,
        "desktop" => 2,
        _ => 1,
    }
}

fn add_alias(aliases: &mut Vec<String>, value: &str) {
    if !value.trim().is_empty()
        && !aliases
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(value))
    {
        aliases.push(value.to_string());
    }
}

fn merge_duplicate(existing: &mut AppEntry, incoming: AppEntry) {
    let over = existing.is_over() || incoming.is_over();
    let preferred_is_incoming =
        source_priority(&incoming.source) > source_priority(&existing.source);
    let mut aliases = existing.aliases.clone();
    add_alias(&mut aliases, &existing.name);
    for alias in &incoming.aliases {
        add_alias(&mut aliases, alias);
    }
    add_alias(&mut aliases, &incoming.name);

    if preferred_is_incoming {
        let mut preferred = incoming;
        preferred.aliases = aliases;
        *existing = preferred;
    } else {
        existing.aliases = aliases;
    }
    existing.search = SearchFields::new(&existing.name, &existing.aliases, over);
}

// -------------------------------------------------------------------- launch

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

impl Index {
    /// What the entry would run, for dry-run diagnostics.
    pub fn command(&self, position: usize) -> Option<String> {
        match self.apps.get(position)?.launch.clone() {
            Launch::Shortcut { path, .. } | Launch::Executable(path) => Some(path),
            Launch::Packaged(id) => Some(format!("shell:AppsFolder\\{id}")),
            Launch::System(app) => system_launch(&app).map(|(path, _)| path.to_string()),
            Launch::None => None,
        }
    }

    pub fn launch(&self, position: usize) -> Result<String, String> {
        let app = self
            .apps
            .get(position)
            .ok_or_else(|| String::from("索引越界"))?;
        launch_entry(app)
    }
}

pub fn launch_entry(app: &AppEntry) -> Result<String, String> {
        let (target, arguments, working_directory) = match &app.launch {
            Launch::Shortcut {
                path,
                arguments,
                working_directory,
            } => (path.clone(), arguments.clone(), working_directory.clone()),
            Launch::Executable(path) => (path.clone(), String::new(), String::new()),
            Launch::Packaged(id) => (
                format!("shell:AppsFolder\\{id}"),
                String::new(),
                String::new(),
            ),
            Launch::System(system_app) => {
                let (path, arguments) =
                    system_launch(system_app).ok_or_else(|| String::from("未知系统应用"))?;
                (path.to_string(), arguments.to_string(), String::new())
            }
            Launch::None => return Err(String::from("该条目没有启动目标")),
        };
        unsafe {
            use windows_sys::Win32::UI::Shell::ShellExecuteW;
            use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
            let verb = wide("open");
            let file = wide(&target);
            let parameters = wide(&arguments);
            let directory = wide(&working_directory);
            let result = ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                if arguments.is_empty() {
                    std::ptr::null()
                } else {
                    parameters.as_ptr()
                },
                if working_directory.is_empty() {
                    std::ptr::null()
                } else {
                    directory.as_ptr()
                },
                SW_SHOWNORMAL,
            );
            if (result as isize) <= 32 {
                return Err(format!("ShellExecute 返回 {}", result as isize));
            }
        }
        Ok(app.name.clone())
}

static GLOBAL: OnceLock<RwLock<Arc<Index>>> = OnceLock::new();
static REFRESH: OnceLock<std::sync::Mutex<(bool, Option<std::time::Instant>, bool)>> = OnceLock::new();
static SHORTCUT_NAMES: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
static REMOVED_NAMES: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();

fn begin_refresh(force: bool) -> bool {
    let mut state = REFRESH.get_or_init(|| std::sync::Mutex::new((false, None, false))).lock().unwrap();
    if state.0 { if force { state.2 = true; } return false; }
    if !force && state.1.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(3)) {
        return false;
    }
    state.0 = true;
    state.1 = Some(std::time::Instant::now());
    true
}

fn finish_refresh() -> bool {
    let mut state = REFRESH.get().unwrap().lock().unwrap();
    if state.2 { state.2 = false; return true; }
    state.0 = false;
    false
}

/// Re-scan in the background after a user starts searching; coalesce rapid keystrokes.
pub fn request_refresh(profile: std::path::PathBuf, ready: impl FnMut() + Send + 'static) {
    request_refresh_impl(profile, ready, false);
}
pub(crate) fn invalidate_catalog(profile: std::path::PathBuf, ready: impl FnMut() + Send + 'static) {
    request_refresh_impl(profile, ready, true);
}
fn request_refresh_impl(profile: std::path::PathBuf, mut ready: impl FnMut() + Send + 'static, force: bool) {
    if !begin_refresh(force) { return; }
    std::thread::spawn(move || {
        loop {
        if refresh_shortcuts() { ready(); }
        let changed = refresh_catalog(&profile);
        if changed { refresh_shortcuts(); }
        if changed { ready(); }
        if !finish_refresh() { break; }
        }
    });
}

/// Pick up newly installed desktop shortcuts promptly while the full shell catalog scans.
pub(crate) fn shortcut_roots() -> Vec<std::path::PathBuf> {
    use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::{SHGetKnownFolderPath, FOLDERID_Desktop, FOLDERID_PublicDesktop, FOLDERID_Programs, FOLDERID_CommonPrograms, KF_FLAG_DEFAULT}};
    let mut paths = Vec::new();
    for id in [&FOLDERID_Desktop, &FOLDERID_PublicDesktop, &FOLDERID_Programs, &FOLDERID_CommonPrograms] {
        unsafe {
            if let Ok(path) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
                if let Ok(root) = path.to_string() { paths.push(std::path::PathBuf::from(root)); }
                CoTaskMemFree(Some(path.0.cast()));
            }
        }
    }
    paths
}

pub(crate) fn refresh_shortcuts() -> bool {
    let mut paths: Vec<_> = shortcut_roots().into_iter().enumerate().map(|(i, path)| (path, i >= 2)).collect();
    let mut found = Vec::new();
    while let Some((dir, recursive)) = paths.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() { if recursive && !kind.is_symlink() { paths.push((path, true)); } continue; }
            if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("lnk")) { continue; }
            let Some(name) = path.file_stem().and_then(|value| value.to_str()) else { continue };
            let name = name.to_string();
            let path = path.to_string_lossy().into_owned();
            found.push(AppEntry {
                id: stable_app_id(&format!("desktop:{path}")),
                name: name.clone(),
                aliases: Vec::new(),
                source: "start-apps".into(),
                launch: Launch::Shortcut { path, arguments: String::new(), working_directory: String::new() },
                icon_reference: String::new(),
                search: SearchFields::new(&name, &[], false),
            });
        }
    }
    let current: std::collections::HashSet<String> = found.iter().map(|entry| entry.name.to_lowercase()).collect();
    let mut previous = SHORTCUT_NAMES.get_or_init(Default::default).lock().unwrap();
    let mut removed = REMOVED_NAMES.get_or_init(Default::default).lock().unwrap();
    removed.extend(previous.difference(&current).cloned());
    removed.retain(|name| !current.contains(name));
    *previous = current;
    let Some(global) = GLOBAL.get() else { return false };
    let mut guard = global.write().unwrap();
    let mut next = (**guard).clone();
    let before = next.apps.len();
    next.apps.retain(|entry| (entry.source == "system" || !removed.contains(&entry.name.to_lowercase())) && match &entry.launch {
        Launch::Shortcut { path, .. } | Launch::Executable(path) => std::path::Path::new(path).is_file(),
        _ => true,
    });
    let mut changed = before != next.apps.len();
    let mut names: std::collections::HashSet<String> = next.apps.iter().map(|entry| entry.name.to_lowercase()).collect();
    for entry in found { if names.insert(entry.name.to_lowercase()) { next.apps.push(entry); changed = true; } }
    if changed { *guard = Arc::new(next); }
    changed
}

pub fn global() -> Arc<Index> {
    GLOBAL.get_or_init(|| RwLock::new(Arc::new(Index::load())))
        .read().unwrap().clone()
}

pub fn try_global() -> Option<Arc<Index>> {
    GLOBAL.get().map(|index| index.read().unwrap().clone())
}

pub fn load_and_refresh(profile: &std::path::Path, mut ready: impl FnMut()) {
    let path = profile.join("rust-app-index-v2.json");
    let cached = std::fs::read(&path).ok()
        .and_then(|data| serde_json::from_slice::<Index>(&data).ok())
        .map(|mut index| {
            for app in &mut index.apps { app.id = stable_app_id(&app.id); }
            index
        });
    let initial = cached.unwrap_or_else(|| Index::from_snapshot(
        Snapshot { schema_version: 1, apps: system_apps() }, "Windows system apps"));
    GLOBAL.get_or_init(|| RwLock::new(Arc::new(initial)));
    refresh_shortcuts();
    ready();
    if begin_refresh(false) {
        loop {
        let refreshed = refresh_catalog(profile);
        if refreshed { ready(); }
        if !finish_refresh() { break; }
        }
    }
}

fn refresh_catalog(profile: &std::path::Path) -> bool {
    if let Some(snapshot) = discover_windows_apps() {
        let mut refreshed = Index::from_snapshot(snapshot, "Windows AppsFolder");
        if let Some(removed) = REMOVED_NAMES.get() {
            let removed = removed.lock().unwrap();
            refreshed.apps.retain(|entry| entry.source == "system" || !removed.contains(&entry.name.to_lowercase()));
        }
        let data = serde_json::to_vec(&refreshed).ok();
        if let Some(global) = GLOBAL.get() {
            *global.write().unwrap() = Arc::new(refreshed);
        }
        if let Some(data) = data {
            let _ = std::fs::create_dir_all(profile);
            let _ = std::fs::write(profile.join("rust-app-index-v2.json"), data);
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovered_app_ids_can_be_remembered_and_reloaded() {
        let mut store = webtools_ipc::state::LauncherStateStore::memory();
        for (id, name) in [("desktop:C:\\Tools\\Alpha.lnk", "Alpha"),
            ("apps-folder:org.example.beta", "Beta"), ("app-path:gamma.exe", "Gamma"),
            ("system:control-panel", "Control Panel"), ("3a53845702b1a8f6", "Legacy")] {
            let json = serde_json::json!({"schemaVersion":1,"apps":[{"id":id,"name":name,"aliases":[],"source":"start-apps","target":{"kind":"executable","path":"C:\\Tools\\app.exe"}}]});
            let index = Index::from_json(&json.to_string(), "test").unwrap();
            let app = &index.apps[0];
            store.remember(name, &app.id).expect("every discovered app must use a persistable search identity");
            let cached: Index = serde_json::from_slice(&serde_json::to_vec(&index).unwrap()).unwrap();
            assert_eq!(store.remembered(name).as_deref(), Some(cached.apps[0].id.as_str()));
            if id.len() == 16 { assert_eq!(app.id, id); }
        }
    }

    #[test]
    #[ignore = "creates and removes one temporary desktop shortcut to validate live notifications"]
    fn catalog_watch_adds_and_removes_without_search_or_restart() {
        let root = shortcut_roots().into_iter().next().unwrap();
        let marker = format!("WebToolsLiveProbe{}", std::process::id());
        let shortcut = root.join(format!("{marker}.lnk"));
        assert!(!shortcut.exists());
        let profile = std::env::temp_dir().join(&marker);
        load_and_refresh(&profile, || {});
        let (sender, receiver) = std::sync::mpsc::channel();
        let watch = crate::catalog_watch::start(move || { refresh_shortcuts(); let _ = sender.send(()); });
        receiver.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        std::fs::write(&shortcut, b"temporary catalog fixture").unwrap();
        let added = (|| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                receiver.recv_timeout(std::time::Duration::from_secs(1)).ok();
                if !global().search(&marker, 10).is_empty() { return true; }
            }
            false
        })();
        std::fs::remove_file(&shortcut).unwrap();
        let removed = (|| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                receiver.recv_timeout(std::time::Duration::from_secs(1)).ok();
                if global().search(&marker, 10).is_empty() { return true; }
            }
            false
        })();
        drop(watch);
        let _ = std::fs::remove_dir_all(profile);
        assert!(added, "new shortcut was not picked up by notifications");
        assert!(removed, "deleted shortcut remained searchable");
    }

    #[test]
    fn refresh_discovers_new_desktop_shortcut_without_restarting() {
        use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::{SHGetKnownFolderPath, FOLDERID_Desktop, KF_FLAG_DEFAULT}};
        let root = unsafe {
            let path = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).unwrap();
            let result = std::path::PathBuf::from(path.to_string().unwrap());
            CoTaskMemFree(Some(path.0.cast()));
            result
        };
        let marker = format!("WebToolsRefreshProbe{}", std::process::id());
        let shortcut = root.join(format!("{marker}.lnk"));
        assert!(!shortcut.exists());
        let profile = std::env::temp_dir().join(format!("webtools-index-test-{}", std::process::id()));
        load_and_refresh(&profile, || {});
        assert!(global().search(&marker, 10).is_empty());
        std::fs::write(&shortcut, b"temporary catalog fixture").unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        // The startup scan is coalesced for three seconds; no process restart is involved.
        std::thread::sleep(std::time::Duration::from_secs(3));
        request_refresh(profile.clone(), move || { let _ = sender.send(()); });
        let refreshed = receiver.recv_timeout(std::time::Duration::from_secs(30));
        let found = !global().search(&marker, 10).is_empty();
        let _ = std::fs::remove_file(shortcut);
        let _ = std::fs::remove_dir_all(profile);
        refreshed.expect("catalog refresh did not complete");
        assert!(found, "new desktop shortcut must be searchable");
    }

    #[test]
    fn recent_search_precedes_weight_and_limit_but_never_adds_nonmatches() {
        let index = catalog_fixture("recentCatalog");
        let q = crate::search::PreparedQuery::new("trans").unwrap();
        let plain = index.search_prepared(&q, 8, &[]);
        assert_eq!(plain.iter().map(|h| h.index).collect::<Vec<_>>(), [0, 1, 3]);
        assert!(plain[0].score > plain[1].score);
        let recent = [3, 2, 1, 0].map(|i| index.apps[i].recent_key());
        let hits = index.search_prepared(&q, 1, &recent);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].index, 1);
        assert_eq!(hits[0].score, plain[1].score);
        let hits = index.search_prepared(&q, 8, &recent);
        assert_eq!(hits.iter().map(|h| h.index).collect::<Vec<_>>(), [1, 0, 3]);
    }

    #[test]
    fn over_search_appends_after_normal_matches() {
        let index = over_fixture();
        let hits = index.search("dsh", 8);
        assert_eq!(hits.iter().map(|h| index.apps[h.index].name.as_str()).collect::<Vec<_>>(),
                   ["DeepSeek Harness", "翻译", "文件搜索"]);
        assert!(hits[0].score > 0);
        assert!(hits[1..].iter().all(|h| h.score == 0));
    }

    fn catalog_fixture(name: &str) -> Index {
        let fixtures: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/launcher-parity.json"
        )).unwrap();
        Index::from_json(&fixtures[name].to_string(), "test").unwrap()
    }

    fn over_fixture() -> Index {
        catalog_fixture("overCatalog")
    }

    #[test]
    fn over_search_returns_only_launchable_fallbacks_without_matches() {
        let index = over_fixture();
        for query in ["zzzz", "翻译", "文件搜索", &"x".repeat(81)] {
            let hits = index.search(query, 8);
            assert_eq!(hits.iter().map(|h| index.apps[h.index].name.as_str()).collect::<Vec<_>>(),
                       ["翻译", "文件搜索"]);
            assert!(hits.iter().all(|h| h.score == 0));
        }
        assert!(index.search("   ", 8).is_empty());
    }

    #[test]
    fn over_search_uses_only_remaining_slots() {
        let index = over_fixture();
        let hits = index.search("d", 3);
        assert_eq!(hits.len(), 3);
        assert!(hits[..2].iter().all(|h| h.score > 0));
        assert_eq!(index.apps[hits[2].index].name, "翻译");
        assert!(index.search("d", 2).iter().all(|h| h.score > 0));
        assert!(index.search("zzzz", 0).is_empty());
    }

    #[test]
    fn over_search_cache_defaults_to_false_for_legacy_entries() {
        let mut cache = serde_json::to_value(over_fixture()).unwrap();
        let restored: Index = serde_json::from_value(cache.clone()).unwrap();
        assert_eq!(restored.search("zzzz", 8).len(), 2);
        for app in cache["apps"].as_array_mut().unwrap() {
            app["search"]["entry"].as_object_mut().unwrap().remove("over");
        }
        let legacy: Index = serde_json::from_value(cache).unwrap();
        assert!(legacy.search("zzzz", 8).is_empty());
        assert_eq!(legacy.search("翻译", 8).len(), 1);
    }

    #[test]
    fn cached_catalog_preserves_search_and_launch_data() {
        let source = Index::from_json(r#"{"schemaVersion":1,"apps":[{"id":"demo","name":"微信","source":"desktop","aliases":[],"target":{"kind":"executable","path":"C:\\demo.exe"}}]}"#, "test").unwrap();
        let bytes = serde_json::to_vec(&source).unwrap();
        let restored: Index = serde_json::from_slice(&bytes).unwrap();
        let hit = restored.search("wx", 8).into_iter().next().unwrap();
        assert_eq!(restored.apps[hit.index].id, source.apps[0].id);
        assert_eq!(restored.command(hit.index).as_deref(), Some(r"C:\demo.exe"));
    }

    fn highlighted<'a>(title: &'a str, query: &str) -> Vec<&'a str> {
        match_highlight_ranges(title, query)
            .into_iter()
            .map(|range| &title[range])
            .collect()
    }

    #[test]
    fn highlight_matches_visible_text_and_english_word_initials() {
        assert_eq!(highlighted("Visual Studio Code", "vs"), vec!["V", "S"]);
        assert_eq!(highlighted("Visual Studio Code", "studio"), vec!["Studio"]);
        assert_eq!(
            highlighted("Visual Studio Code", "vis st"),
            vec!["Vis", "St"]
        );
        assert_eq!(highlighted("Google Chrome", "gc"), vec!["G", "C"]);
        assert_eq!(
            highlighted("Developer PowerShell for VS 2022", "vs"),
            vec!["VS"]
        );
    }

    #[test]
    fn highlight_maps_pinyin_back_to_the_correct_chinese_characters() {
        assert_eq!(highlighted("回收站", "hui"), vec!["回"]);
        assert_eq!(highlighted("系统恢复设置", "hui"), vec!["恢"]);
        assert_eq!(highlighted("腾讯会议", "hui"), vec!["会"]);
        assert_eq!(highlighted("重庆银行", "chongqing"), vec!["重庆"]);
        assert_eq!(highlighted("重庆银行", "cqyh"), vec!["重庆银行"]);
    }

    #[test]
    fn highlight_keeps_unicode_boundaries_and_ignores_unmatched_titles() {
        assert_eq!(highlighted("📁 Café 设置", "cafe"), vec!["Café"]);
        assert_eq!(highlighted("翻译", "unrelated"), Vec::<&str>::new());
        assert_eq!(highlighted("Google Chrome", ""), Vec::<&str>::new());
    }

    #[test]
    fn highlight_supports_camel_initials_mixed_scripts_and_syllable_boundaries() {
        assert_eq!(highlighted("DeepSeek Harness", "dsh"), vec!["D", "S", "H"]);
        assert_eq!(highlighted("PyCharm", "pc"), vec!["P", "C"]);
        assert_eq!(highlighted("微信 WeChat", "wxwc"), vec!["微信", "W", "C"]);
        assert_eq!(highlighted("平安", "gan"), Vec::<&str>::new());
        assert_eq!(highlighted("平安", "an"), vec!["安"]);
    }

    #[test]
    fn index_search_keeps_long_normalized_substrings() {
        let query = "document viewer ".repeat(6);
        let name = format!("My {}Tool", "Document-Viewer ".repeat(6));
        let snapshot = serde_json::json!({
            "schemaVersion": 1,
            "apps": [{
                "id": "viewer", "name": name, "aliases": [], "source": "start-apps",
                "target": {"kind": "executable", "path": "C:\\viewer.exe"}
            }]
        });
        let index = Index::from_json(&snapshot.to_string(), "test").unwrap();
        let hits = index.search(&query, 8);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].score, 20);
        assert_eq!(highlighted(&name, &query).concat(), "DocumentViewer".repeat(6));
    }

    #[test]
    fn index_search_ranks_camel_initials_above_infix_and_respects_polyphonic_phrases() {
        let snapshot = r#"{
            "schemaVersion": 1,
            "apps": [
                {"id":"a1","name":"Spreadsheet Compare 2013","aliases":[],"source":"start-apps","target":{"kind":"executable","path":"C:\\a.exe"}},
                {"id":"a2","name":"DeepSeek Harness","aliases":[],"source":"start-apps","target":{"kind":"executable","path":"C:\\b.exe"}},
                {"id":"a3","name":"平安银行","aliases":[],"source":"start-apps","target":{"kind":"executable","path":"C:\\c.exe"}},
                {"id":"a4","name":"系统还原","aliases":[],"source":"system","target":{"kind":"executable","path":"C:\\d.exe"}}
            ]
        }"#;
        let index = Index::from_json(snapshot, "test").unwrap();
        let restored: Index = serde_json::from_slice(&serde_json::to_vec(&index).unwrap()).unwrap();

        let dsh = restored.search("dsh", 8);
        assert_eq!(dsh.len(), 2);
        assert_eq!(restored.apps[dsh[0].index].name, "DeepSeek Harness");
        assert_eq!(restored.apps[dsh[1].index].name, "Spreadsheet Compare 2013");

        assert!(restored.search("gan", 8).is_empty());
        assert_eq!(restored.apps[restored.search("xthy", 8)[0].index].name, "系统还原");
    }

    #[test]
    #[ignore = "enumerates the Windows applications installed on the current machine"]
    fn windows_catalog_is_available_without_a_wpf_snapshot() {
        use windows::Win32::{System::Com::*, UI::Shell::*};
        let started = std::time::Instant::now();
        let snapshot = discover_windows_apps().expect("Windows AppsFolder should be enumerable");
        let index = Index::from_snapshot(snapshot, "Windows AppsFolder");
        assert!(!index.search("控制面板", 8).is_empty());
        let shell_apps: Vec<_> = index
            .apps
            .iter()
            .filter_map(|app| match &app.launch {
                Launch::Packaged(id) => Some(id),
                _ => None,
            })
            .collect();
        assert!(
            !shell_apps.is_empty(),
            "the machine's Start/Store applications should be indexed"
        );
        unsafe {
            let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let mut resolvable = 0;
            for id in shell_apps.iter().take(20) {
                let name: Vec<u16> = format!("shell:AppsFolder\\{id}")
                    .encode_utf16()
                    .chain(Some(0))
                    .collect();
                if SHCreateItemFromParsingName::<_, _, IShellItem>(
                    windows::core::PCWSTR(name.as_ptr()),
                    None::<&IBindCtx>,
                )
                .is_ok()
                {
                    resolvable += 1;
                }
            }
            if initialized {
                CoUninitialize();
            }
            assert_eq!(
                resolvable,
                shell_apps.len().min(20),
                "indexed shell targets must resolve"
            );
        }
        eprintln!(
            "discovered {} apps ({} shell entries) in {:?}",
            index.apps.len(),
            shell_apps.len(),
            started.elapsed()
        );
    }

    #[test]
    fn unrelated_words_do_not_match_by_interleaved_letters() {
        assert_eq!(
            score_entry("Documentation for Desktop Apps", &[], "", "test"),
            None
        );
    }

    #[test]
    fn word_initials_match_without_general_subsequence_matching() {
        assert!(score_entry("Google Chrome", &[], "", "gc").is_some());
        assert_eq!(score_entry("Git Release Notes", &[], "", "test"), None);
    }

    #[test]
    fn broad_vs_search_prioritizes_apps_but_keeps_specific_tools_searchable() {
        let names = [
            "Visual Studio Code",
            "Visual Studio Installer",
            "Visual Studio 2022",
            "Developer Command Prompt for VS 2022",
            "Developer PowerShell for VS 2022",
            "x64 Native Tools Command Prompt for VS 2022",
            "x64_x86 Cross Tools Command Prompt for VS 2022",
            "x86 Native Tools Command Prompt for VS 2022",
            "x86_x64 Cross Tools Command Prompt for VS 2022",
        ];
        let apps = names
            .iter()
            .enumerate()
            .map(|(i, name)| CatalogApp {
                over: false,
                id: format!("test-{i}"),
                name: (*name).to_string(),
                aliases: Vec::new(),
                source: "start-apps".into(),
                target: Target {
                    kind: "packaged".into(),
                    app_id: format!("test-{i}"),
                    ..Default::default()
                },
                icon_reference: String::new(),
            })
            .collect();
        let index = Index::from_snapshot(
            Snapshot {
                schema_version: 1,
                apps,
            },
            "test",
        );
        let find = |query: &str| {
            index
                .search(query, 20)
                .iter()
                .map(|hit| index.apps[hit.index].name.clone())
                .collect::<Vec<_>>()
        };
        let broad = find("vs");
        assert_eq!(broad.len(), 5, "{broad:?}");
        assert!(
            broad[..3]
                .iter()
                .all(|name| name.starts_with("Visual Studio")),
            "{broad:?}"
        );
        assert!(broad
            .iter()
            .any(|name| name == "Developer Command Prompt for VS 2022"));
        assert!(broad
            .iter()
            .any(|name| name == "Developer PowerShell for VS 2022"));
        assert!(find("x64")
            .iter()
            .any(|name| name == "x64 Native Tools Command Prompt for VS 2022"));
        assert!(find("cross tools")
            .iter()
            .any(|name| name == "x64_x86 Cross Tools Command Prompt for VS 2022"));
    }

    #[test]
    fn duplicate_executable_and_shortcut_records_merge_but_keep_search_aliases() {
        let snapshot = r#"{
            "schemaVersion": 1,
            "apps": [
                {
                    "id": "executable1",
                    "name": "chrome",
                    "aliases": ["chrome.exe"],
                    "source": "desktop",
                    "target": {"kind": "executable", "path": "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe"}
                },
                {
                    "id": "shortcut001",
                    "name": "Google Chrome",
                    "aliases": ["chrome"],
                    "source": "desktop",
                    "target": {
                        "kind": "shortcut",
                        "targetPath": "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
                        "arguments": "--source-shortcut-location=desktop",
                        "workingDirectory": "C:\\Program Files\\Google\\Chrome\\Application"
                    }
                },
                {
                    "id": "startapps01",
                    "name": "Google Chrome",
                    "aliases": ["Chrome"],
                    "source": "start-apps",
                    "target": {
                        "kind": "shortcut",
                        "targetPath": "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
                        "arguments": "--source-shortcut-location=start-menu",
                        "workingDirectory": "C:\\Program Files\\Google\\Chrome\\Application"
                    }
                }
            ]
        }"#;
        let index = Index::from_json(snapshot, "test").unwrap();

        assert_eq!(index.apps.len(), 1);
        assert_eq!(index.apps[0].name, "Google Chrome");
        assert_eq!(index.search("google chrome", 8).len(), 1);
        assert!(index.apps[0]
            .aliases
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case("chrome.exe")));
    }

    #[test]
    fn shortcuts_with_different_application_arguments_remain_distinct() {
        let snapshot = r#"{
            "schemaVersion": 1,
            "apps": [
                {"id":"normal001","name":"Google Chrome","aliases":[],"source":"desktop","target":{"kind":"shortcut","targetPath":"C:\\Chrome\\chrome.exe","arguments":"","workingDirectory":"C:\\Chrome"}},
                {"id":"private001","name":"Chrome Private","aliases":[],"source":"desktop","target":{"kind":"shortcut","targetPath":"C:\\Chrome\\chrome.exe","arguments":"--incognito","workingDirectory":"C:\\Chrome"}}
            ]
        }"#;
        let index = Index::from_json(snapshot, "test").unwrap();

        assert_eq!(index.apps.len(), 2);
    }

    #[test]
    fn system_control_panel_is_searchable_and_has_a_launch_target() {
        let snapshot = r#"{
            "schemaVersion": 1,
            "apps": [{
                "id": "control-panel",
                "name": "控制面板",
                "aliases": ["Control Panel", "control.exe"],
                "source": "system",
                "target": {"kind": "system", "app": "control-panel"},
                "iconReference": "C:\\Windows\\System32\\control.exe"
            }]
        }"#;
        let index = Index::from_json(snapshot, "test").unwrap();

        let hits = index.search("控制面板", 8);
        assert_eq!(hits.len(), 1);
        assert_eq!(index.command(hits[0].index).as_deref(), Some("control.exe"));
        assert_eq!(index.search("Control Panel", 8).len(), 1);
    }

    #[test]
    fn recycle_bin_is_searchable_and_opens_the_windows_shell_folder() {
        let index = Index::from_snapshot(
            Snapshot {
                schema_version: 1,
                apps: system_apps(),
            },
            "system",
        );
        assert_eq!(index.search("回收站", 8).len(), 1);
        assert_eq!(index.search("recycle bin", 8).len(), 1);
        assert_eq!(
            system_launch("recycle-bin"),
            Some(("explorer.exe", "shell:RecycleBinFolder"))
        );
    }
}
