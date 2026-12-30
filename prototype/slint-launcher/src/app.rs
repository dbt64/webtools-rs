//! One normal application entry, owning both surfaces and one Manager runtime.
use crate::panel_settings::PanelSettingsController;

struct SingleInstanceGuard(windows_sys::Win32::Foundation::HANDLE);

impl SingleInstanceGuard {
    fn acquire() -> std::io::Result<Option<Self>> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{
            CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
        };
        use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

        let mutex_name = if crate::config::production_mode() {
            "Local\\WebTools.NativeHost"
        } else {
            "Local\\WebTools.NativeHost.Slint"
        };
        let name: Vec<u16> = std::ffi::OsStr::new(mutex_name)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        match unsafe { WaitForSingleObject(handle, 0) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Some(Self(handle))),
            WAIT_TIMEOUT => {
                unsafe { CloseHandle(handle) };
                Ok(None)
            }
            _ => {
                let error = std::io::Error::last_os_error();
                unsafe { CloseHandle(handle) };
                Err(error)
            }
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::System::Threading::ReleaseMutex(self.0);
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

use crate::{
    app_state::{Surface, SurfaceState},
    config::Config,
    host_runtime::{HostCommand, HostEvent, HostRuntime},
    native_input,
    panel_controller::PanelController,
    shell_context::ShellContext,
    visual, Baseline,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};
use webtools_ipc::projection::FeatureRow;
use webtools_ipc::settings::{SettingsChange, SettingsError, SettingsPhase};
use webtools_ipc::super_panel::{PanelOperation, PanelStatus};

/// Bumped on every trigger so latency can be split into capture vs. first frame.
pub static TRIGGER_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn timing() -> bool {
    std::env::var_os("WT_PANEL_TIMING").is_some()
}

#[derive(Clone)]
struct PanelResultBinding {
    request_id: String,
    plugin: String,
    feature: String,
    cancellable: bool,
}

#[derive(Clone)]
struct PendingWindowHandoff {
    request_id: String,
    session_id: String,
    source: Surface,
}

pub(crate) fn is_translation_preview_candidate(text: &str) -> bool {
    text.encode_utf16().count() <= 3000
        && text.chars().any(|ch| ch.is_ascii_alphabetic())
        && text.chars().all(|ch| {
            ch.is_ascii_alphanumeric()
                || matches!(
                    ch,
                    ' ' | '\t'
                        | '\r'
                        | '\n'
                        | '.'
                        | ','
                        | '?'
                        | '!'
                        | ':'
                        | ';'
                        | '\''
                        | '"'
                        | '('
                        | ')'
                        | '_'
                        | '-'
                        | '\u{2018}'
                        | '\u{2019}'
                        | '\u{201c}'
                        | '\u{201d}'
                        | '\u{2013}'
                        | '\u{2014}'
                )
        })
}


mod capture;
mod host_events;
mod query;
mod result_icons;

#[cfg(test)]
use host_events::manager_connection_notice;
use query::target_needs_electron;
#[cfg(test)]
use query::{resolve_preserved_selection, targets_should_prewarm};

#[cfg(test)]
mod manager_connection_status_tests {
    use super::*;

    #[test]
    fn reconnect_events_update_the_launcher_notice_and_success_clears_it() {
        assert_eq!(
            manager_connection_notice(&HostEvent::Reconnecting { attempt: 0 }),
            Some("正在连接 WebTools 管理端…")
        );
        assert_eq!(
            manager_connection_notice(&HostEvent::Connected),
            Some("")
        );
        assert_eq!(
            manager_connection_notice(&HostEvent::Disconnected("pipe lost".into())),
            Some("WebTools 管理端连接失败。")
        );
    }

    #[test]
    fn search_prewarm_only_triggers_for_electron_targets() {
        // 精确搜索本地应用（如 antigravity）：首位是本地应用，第 2 条是无条件兜底翻译，不得误触发预热。
        let app_with_fallback_translation = vec![
            visual::Target::Website("https://example.com".into()),
            visual::Target::Translation("antigravity".into()),
            visual::Target::SearchFiles("antigravity".into()),
        ];
        assert!(!targets_should_prewarm(&app_with_fallback_translation, 0));
        // 当用户用方向键移动到兜底翻译项时，target_needs_electron 仍返回 true。
        assert!(target_needs_electron(&app_with_fallback_translation[1]));

        // 首位真实命中插件时，立即触发自动预热。
        let plugin_first = vec![
            visual::Target::Feature {
                plugin: "demo.plugin".into(),
                feature: "format".into(),
                launcher_text: None,
            },
            visual::Target::Translation("json".into()),
        ];
        assert!(targets_should_prewarm(&plugin_first, 0));

        // 插件排在第 2 位、首位为本地应用时，输入期不自动预热；选中第 2 位时可触发。
        let plugin_second = vec![
            visual::Target::FilePath(r"C:\Temp\demo.txt".into()),
            visual::Target::Feature {
                plugin: "demo.plugin".into(),
                feature: "format".into(),
                launcher_text: None,
            },
        ];
        assert!(!targets_should_prewarm(&plugin_second, 0));
        assert!(targets_should_prewarm(&plugin_second, 1));

        // 后台刷新（如 Electron 启动同步插件投影）不得把已下移的焦点重置回列表顶部。
        let previous = app_with_fallback_translation[1].clone();
        let refreshed_with_extra_top_item = vec![
            visual::Target::Website("https://example.com".into()),
            visual::Target::Feature {
                plugin: "extra.plugin".into(),
                feature: "new".into(),
                launcher_text: None,
            },
            visual::Target::Translation("antigravity".into()),
            visual::Target::SearchFiles("antigravity".into()),
        ];
        assert_eq!(
            resolve_preserved_selection(Some(&previous), 1, &refreshed_with_extra_top_item),
            2
        );
        assert_eq!(
            resolve_preserved_selection(Some(&plugin_second[1]), 1, &plugin_second),
            1
        );
    }
}

#[path = "app_pump.rs"]
pub(crate) mod pump;

#[cfg(test)]
#[path = "app_lifecycle_tests.rs"]
mod lifecycle_tests;
#[cfg(test)]
#[path = "app_panel_tests.rs"]
mod panel_tests;
#[cfg(test)]
#[path = "app_responsiveness_tests.rs"]
mod responsiveness_tests;
#[cfg(test)]
#[path = "app_settings_tests.rs"]
mod settings_tests;

pub enum AppEvent {
    ShowLauncher,
    ToggleLauncher,
    TogglePanel,
    InvokePluginFeature { plugin_id: String, feature_id: String, auto_copy: bool },
    PluginFeatureCaptured { plugin_id: String, feature_id: String, selection: Option<webtools_ipc::projection::Selection> },
    Dismiss,
    Escape,
    Quit,
    Captured {
        generation: u64,
        text: String,
        context: Option<ShellContext>,
        captured_image: Option<crate::clipboard::CapturedImage>,
        window_info: Option<crate::visual::WorkWindowInfo>,
        foreground: isize,
        anchor: Option<(i32, i32)>,
    },
    CaptureAborted(u64),
    Action(i32),
    Board(i32),
    PanelHover {
        index: i32,
        board: bool,
        active: bool,
    },
    PanelPrewarmNow {
        index: i32,
        board: bool,
    },
    TogglePanelExplorerBoard,
    HoverPrewarmDue(u64),
    Page(i32),
    BoardContextAction(i32, i32),
    BoardReorder(i32, i32),
    Add,
    Pin(i32),
    CloseResult,
    CopyResult,
    CancelPreview,
    RetryPreview,
    AIConsentDecision(bool),
    SystemThemeChanged,
    AppCatalogReady,
    WebsiteIconsReady {
        websites: Arc<serde_json::Value>,
        references: std::collections::HashMap<String, Vec<String>>,
    },
    AppIconReady { path: String, pixels: Option<(Vec<u8>, u32)> },
    MousePanel(u64),
    TrayPanel,
    TraySettings,
    FileSearchComplete {
        generation: u64,
        result: Result<crate::file_search::SearchOutput, String>,
    },
    FileSearchIconsComplete {
        generation: u64,
        icon_pixels: Vec<Option<(Vec<u8>, u32)>>,
    },
    FileSearchStatus {
        generation: u64,
        status: String,
    },
}

fn plugin_feature_hotkeys(value: &serde_json::Value) -> Vec<native_input::PluginFeatureHotkey> {
    value["pluginFeatureShortcuts"].as_array().into_iter().flatten().filter_map(|entry| {
        Some(native_input::PluginFeatureHotkey {
            plugin_id: entry["pluginId"].as_str()?.to_owned(),
            feature_id: entry["featureId"].as_str()?.to_owned(),
            shortcut: entry["shortcut"].as_str()?.to_owned(),
            auto_copy: entry["autoCopy"].as_bool().unwrap_or(false),
        })
    }).collect()
}

const HOVER_PREWARM_DEBOUNCE: Duration = Duration::from_millis(45);


struct NativeApp {
    launcher: Baseline,
    tray: std::sync::Weak<crate::tray::Tray>,
    app_icon_jobs: result_icons::AppIconJobs,
    website_icon_load: RefCell<Option<Arc<serde_json::Value>>>,
    state: RefCell<SurfaceState>,
    panel: RefCell<Option<PanelController>>,
    rows: RefCell<Vec<FeatureRow>>,
    projection_cache: webtools_ipc::projection_cache::ProjectionCache,
    targets: RefCell<Vec<visual::Target>>,
    website_targets: RefCell<Vec<visual::Target>>,
    plugin_targets: RefCell<Vec<visual::Target>>,
    launcher_icons: RefCell<std::collections::HashMap<String, slint::Image>>,
    config: Config,
    runtime: RefCell<Option<HostRuntime>>,
    mcp_server: RefCell<Option<Arc<crate::mcp_server::McpServerHandle>>>,
    ownership: webtools_ipc::HostOwnership,
    active_session: RefCell<Option<String>>,
    hover_prewarm_generation: Rc<Cell<u64>>,
    pending_handoff: RefCell<Option<PendingWindowHandoff>>,
    focus_request_pending: Cell<bool>,
    launcher_focus_pending: Rc<Cell<bool>>,
    panel_result: RefCell<Option<PanelResultBinding>>,
    host_events: RefCell<Option<Receiver<HostEvent>>>,
    events: Sender<AppEvent>,
    receiver: Receiver<AppEvent>,
    external: Cell<crate::paste_target::PasteTarget>,
    pending_launcher_origin: Cell<Option<crate::paste_target::PasteTarget>>,
    workers: RefCell<Vec<std::thread::JoinHandle<()>>>,
    capture_cancel: RefCell<Option<Arc<AtomicBool>>>,
    settings: RefCell<serde_json::Value>,
    launcher_state: Arc<std::sync::Mutex<webtools_ipc::state::LauncherStateStore>>,
    input: RefCell<Option<native_input::NativeInputHandle>>,
    panel_settings: Rc<RefCell<PanelSettingsController>>,
    search_generation: Arc<AtomicU64>,
    file_hits: RefCell<Vec<crate::file_search::FileHit>>,
    file_icon_pixels: RefCell<Vec<Option<(Vec<u8>, u32)>>>,
    file_category: Cell<crate::file_search::FileCategory>,
    selected_web_engine: RefCell<Option<String>>,
    last_preview_text: RefCell<String>,
    clipboard_capsule: RefCell<Option<crate::clipboard::ClipboardPayload>>,
    prefetch_cancelled: Arc<AtomicBool>,
    quitting: Cell<bool>,
}
impl NativeApp {
    fn update_panel_settings(
        &self,
        operation: PanelOperation,
    ) -> Result<PanelStatus, SettingsError> {
        let PanelOperation::Update(settings) = operation else {
            return Ok(self.panel_settings.borrow().status());
        };
        let mut configured = false;
        let status = self.panel_settings.borrow_mut().update(settings, |s| {
            let ok = self
                .input
                .borrow()
                .as_ref()
                .is_some_and(|input| input.configure_panel(s));
            configured |= ok;
            ok
        });
        if configured {
            let capture_pending = self.state.borrow().is_pending();
            if let Some(cancelled) = self.capture_cancel.borrow_mut().take() {
                cancelled.store(true, Ordering::SeqCst);
            }
            native_input::observe_capture(false);
            if capture_pending {
                self.hide();
            } else {
                self.state.borrow_mut().cancel_pending();
            }
        }
        if !status.settings.enabled && self.state.borrow().active == Surface::Panel {
            self.hide();
        }
        Ok(status)
    }
    fn apply_visual_settings(&self, state: &serde_json::Value) {
        *self.settings.borrow_mut() = state.clone();
        *self.selected_web_engine.borrow_mut() = None;
        self.apply_theme();
        self.refresh_shortcuts();
    }
    fn apply_theme(&self) {
        let settings = self.settings.borrow();
        let preference = settings["theme"]
            .as_str()
            .unwrap_or("dark")
            .to_string();
        let fluenzy = settings["palette"].as_str() == Some("fluenzy");
        drop(settings);
        let light =
            crate::settings_ui::effective_light(&preference, crate::settings_ui::system_light());
        let launcher_theme = self.launcher.global::<crate::HostTheme>();
        launcher_theme.set_light(light);
        launcher_theme.set_fluenzy(fluenzy);
        if let Some(panel) = self.panel.borrow().as_ref() {
            let panel_theme = panel.ui.global::<crate::HostTheme>();
            panel_theme.set_light(light);
            panel_theme.set_fluenzy(fluenzy);
        }
    }
    fn update_native_settings(
        &self,
        phase: SettingsPhase,
        change: &SettingsChange,
    ) -> Result<(), SettingsError> {
        let input = self.input.borrow();
        let input = input.as_ref().ok_or_else(SettingsError::unavailable)?;
        match phase {
            SettingsPhase::Prepare => {
                if change.next["launchOnStartup"] != change.previous["launchOnStartup"] && !crate::startup::available() {
                    return Err(SettingsError {
                        code: "STARTUP_UNAVAILABLE",
                        message: "Portable 预览不修改开机启动项，请在安装版 WebTools 中设置。",
                    });
                }
                if !input.prepare(
                    change.next["quickSearchShortcut"].as_str().unwrap_or(""),
                    plugin_feature_hotkeys(&change.next),
                ) {
                    return Err(SettingsError::hotkey_unavailable());
                }
            }
            SettingsPhase::Commit => {
                if !input.commit() {
                    return Err(SettingsError::unavailable());
                }
                if change.next["launchOnStartup"] != change.previous["launchOnStartup"] {
                    crate::startup::apply(change.next["launchOnStartup"].as_bool().unwrap_or(false))
                        .map_err(|_| SettingsError::unavailable())?;
                }
                self.apply_visual_settings(&change.next);
            }
            SettingsPhase::Rollback => {
                if !input.rollback() {
                    return Err(SettingsError::unavailable());
                }
                if change.next["launchOnStartup"] != change.previous["launchOnStartup"] && crate::startup::available() {
                    crate::startup::apply(change.previous["launchOnStartup"].as_bool().unwrap_or(false))
                        .map_err(|_| SettingsError::unavailable())?;
                }
                if self.settings.borrow()["quickSearchShortcut"] != change.previous["quickSearchShortcut"]
                    || self.settings.borrow()["pluginFeatureShortcuts"] != change.previous["pluginFeatureShortcuts"] {
                    if !input.prepare(
                        change.previous["quickSearchShortcut"]
                            .as_str()
                            .unwrap_or(""),
                        plugin_feature_hotkeys(&change.previous),
                    ) || !input.commit()
                    {
                        return Err(SettingsError::hotkey_unavailable());
                    }
                }
                self.apply_visual_settings(&change.previous);
            }
        }
        Ok(())
    }
    fn wire(self: &Rc<Self>) {
        // Start the lightweight supervisor/timer at tray startup. Electron still
        // starts only when a UI owner or a due scheduled task owns work.
        self.ensure_manager();
        let weak = Rc::downgrade(self);
        self.launcher.on_query_edited(move |query| {
            if let Some(app) = weak.upgrade() {
                app.query(&query);
                if !query.trim().is_empty() && !query.trim().to_ascii_lowercase().starts_with("file:") {
                    app.refresh_app_catalog();
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_move_selection(move |direction| {
            if let Some(app) = weak.upgrade() {
                let next = crate::search::move_selection(
                    app.launcher.get_selected(),
                    direction,
                    app.launcher.get_rows().row_count(),
                );
                app.launcher.set_selected(next);
                if next >= 0
                    && app
                        .targets
                        .borrow()
                        .get(next as usize)
                        .is_some_and(target_needs_electron)
                {
                    app.prewarm_manager_if_needed();
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_submit(move || {
            let Some(app) = weak.upgrade() else { return };
            let target = app
                .targets
                .borrow()
                .get(app.launcher.get_selected().max(0) as usize)
                .cloned();
            app.activate_target(target);
        });
        let events = self.events.clone();
        self.launcher.on_dismiss(move || {
            let _ = events.send(AppEvent::Dismiss);
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_translate(move || {
            if let Some(app) = weak.upgrade() {
                app.open_translation(app.launcher.get_query().to_string());
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_refresh_shortcuts(move || {
            if let Some(app) = weak.upgrade() {
                app.refresh_shortcuts();
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_prewarm_hover_changed(move |active| {
            if let Some(app) = weak.upgrade() {
                app.schedule_hover_prewarm(active);
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_prewarm_now(move || {
            if let Some(app) = weak.upgrade() {
                app.cancel_hover_prewarm();
                app.prewarm_manager_if_needed();
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_row_hovered(move |index, active| {
            if let Some(app) = weak.upgrade() {
                let needs_electron = active
                    && index >= 0
                    && app
                        .targets
                        .borrow()
                        .get(index as usize)
                        .is_some_and(target_needs_electron);
                app.schedule_hover_prewarm(needs_electron);
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_row_pressed(move |index| {
            if let Some(app) = weak.upgrade() {
                if index >= 0
                    && app
                        .targets
                        .borrow()
                        .get(index as usize)
                        .is_some_and(target_needs_electron)
                {
                    app.cancel_hover_prewarm();
                    app.prewarm_manager_if_needed();
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_website_shortcut_chosen(move |index| {
            if let Some(app) = weak.upgrade() {
                let target = app
                    .website_targets
                    .borrow()
                    .get(index.max(0) as usize)
                    .cloned();
                app.activate_target(target);
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_plugin_shortcut_chosen(move |index| {
            if let Some(app) = weak.upgrade() {
                let target = app
                    .plugin_targets
                    .borrow()
                    .get(index.max(0) as usize)
                    .cloned();
                app.activate_target(target);
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_open_manager(move || {
            if let Some(app) = weak.upgrade() {
                app.open_manager_page("favorites");
            }
        });
        let events = self.events.clone();
        self.launcher.on_close_result(move || {
            let _ = events.send(AppEvent::CloseResult);
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_web_engine_chosen(move |engine_id| {
            if let Some(app) = weak.upgrade() {
                *app.selected_web_engine.borrow_mut() = Some(engine_id.to_string());
                let query = app.launcher.get_query().to_string();
                app.query(&query);
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_retry_file_search(move || {
            if let Some(app) = weak.upgrade() {
                let query = app.launcher.get_query().to_string();
                app.query(&query);
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_open_file_settings(move || {
            if let Some(app) = weak.upgrade() {
                app.open_manager_page("settings");
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_file_category_chosen(move |index| {
            if let Some(app) = weak.upgrade() {
                let category = crate::file_search::FileCategory::from_index(index);
                app.file_category.set(category);
                app.launcher.set_file_category_selected(category.index());
                app.present_file_hits();
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_file_context_requested(move |index| {
            if let Some(app) = weak.upgrade() {
                if let Some(visual::Target::FilePath(path)) =
                    app.targets.borrow().get(index.max(0) as usize)
                {
                    app.launcher.set_selected(index);
                    app.launcher.set_file_category_focused(false);
                    app.launcher
                        .set_file_selected_is_folder(std::path::Path::new(path).is_dir());
                    app.launcher.set_file_menu_visible(true);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_file_operation_chosen(move |operation| {
            if let Some(app) = weak.upgrade() {
                app.launcher.set_file_menu_visible(false);
                let selected = app.launcher.get_selected().max(0) as usize;
                let path = match app.targets.borrow().get(selected) {
                    Some(visual::Target::FilePath(path)) => Some(path.clone()),
                    _ => None,
                };
                if let Some(path) = path {
                    if operation == 0 {
                        app.open_launcher_file(path, operation);
                        return;
                    }
                    match crate::file_search::perform_file_operation(&path, operation) {
                        Ok(()) => app.launcher.set_status("操作已完成。".into()),
                        Err(message) => app.launcher.set_status(message.into()),
                    }
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_paste_clipboard(move || {
            if let Some(app) = weak.upgrade() {
                app.paste_clipboard_into_capsule();
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_clear_clipboard_capsule(move || {
            if let Some(app) = weak.upgrade() {
                app.clear_clipboard_capsule(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.launcher.on_edit_clipboard_capsule(move || {
            if let Some(app) = weak.upgrade() {
                app.edit_clipboard_capsule();
            }
        });
        let launcher = self.launcher.as_weak();
        self.launcher.on_drag_window(move || {
            let launcher = launcher.clone();
            // Finish the Slint pointer-down dispatch before entering Windows' move loop.
            slint::Timer::single_shot(Duration::ZERO, move || unsafe {
                use windows_sys::Win32::UI::WindowsAndMessaging::*;
                windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
                let hwnd = crate::window_by_title("WebTools Launcher");
                if hwnd != 0 {
                    SendMessageW(hwnd as _, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
                }
                if let Some(launcher) = launcher.upgrade() {
                    launcher.window().dispatch_event(slint::platform::WindowEvent::PointerExited);
                }
            });
        });
    }
}

pub fn run(panel_first: bool) -> Result<(), Box<dyn std::error::Error>> {
    let Some(_single_instance) = SingleInstanceGuard::acquire()? else {
        eprintln!("app: another Slint NativeHost instance is already running");
        return Ok(());
    };
    let profile_root = crate::config::profile_root();
    let launcher_state = Arc::new(std::sync::Mutex::new(
        webtools_ipc::state::LauncherStateStore::load(&profile_root)?,
    ));
    if crate::startup::available() {
        if let Ok(enabled) = crate::startup::enabled() {
            let mut state = launcher_state.lock().unwrap();
            if state.snapshot()["launchOnStartup"].as_bool() != Some(enabled) {
                state.apply_settings(&serde_json::json!({"launchOnStartup": enabled}))?;
            }
        }
    }
    let settings = launcher_state.lock().unwrap().snapshot();
    let projection_cache = webtools_ipc::projection_cache::ProjectionCache::new(&profile_root);
    let cached_projection = projection_cache.load();
    let initial_rows = cached_projection
        .projection
        .map(|projection| projection.features)
        .unwrap_or_default();
    eprintln!(
        "app: feature-projection-cache={:?} rows={}",
        cached_projection.status,
        initial_rows.len()
    );
    let launcher = Baseline::new()?;
    launcher.set_fixture_icons(false);
    let (events, receiver) = mpsc::channel();
    let catalog_events = events.clone();
    let index_profile = profile_root.clone();
    std::thread::spawn(move || {
        crate::index::load_and_refresh(&index_profile, || {
            let _ = catalog_events.send(AppEvent::AppCatalogReady);
        });
    });
    let prefetch_cancelled = Arc::new(AtomicBool::new(false));
    let tray = Arc::new(crate::tray::install(events.clone()));
    let app = Rc::new(NativeApp {
        launcher,
        tray: Arc::downgrade(&tray),
        app_icon_jobs: Default::default(),
        website_icon_load: RefCell::default(),
        state: RefCell::default(),
        panel: RefCell::new(None),
        rows: RefCell::new(initial_rows),
        projection_cache,
        targets: RefCell::new(Vec::new()),
        website_targets: RefCell::new(Vec::new()),
        plugin_targets: RefCell::new(Vec::new()),
        launcher_icons: RefCell::new(std::collections::HashMap::new()),
        config: crate::config::load(),
        runtime: RefCell::new(None),
        mcp_server: RefCell::new(None),
        ownership: webtools_ipc::HostOwnership::default(),
        active_session: RefCell::new(None),
        hover_prewarm_generation: Rc::new(Cell::new(0)),
        pending_handoff: RefCell::new(None),
        focus_request_pending: Cell::new(false),
        launcher_focus_pending: Rc::new(Cell::new(false)),
        panel_result: RefCell::new(None),
        host_events: RefCell::new(None),
        events: events.clone(),
        receiver,
        external: Cell::new(crate::paste_target::PasteTarget::capture(visual::current_foreground()).unwrap_or_default()),
        pending_launcher_origin: Cell::new(None),
        workers: RefCell::new(Vec::new()),
        capture_cancel: RefCell::new(None),
        settings: RefCell::new(settings.clone()),
        launcher_state,
        input: RefCell::new(None),
        panel_settings: Rc::new(RefCell::new(PanelSettingsController::load(
            &crate::config::profile_root(),
        ))),
        search_generation: Arc::new(AtomicU64::new(0)),
        file_hits: RefCell::new(Vec::new()),
        file_icon_pixels: RefCell::new(Vec::new()),
        file_category: Cell::new(crate::file_search::FileCategory::All),
        selected_web_engine: RefCell::new(None),
        last_preview_text: RefCell::new(String::new()),
        clipboard_capsule: RefCell::new(None),
        prefetch_cancelled: prefetch_cancelled.clone(),
        quitting: Cell::new(false),
    });
    let catalog_events = events.clone();
    let _catalog_watch = crate::catalog_watch::start(move || {
        if crate::index::refresh_shortcuts() { let _ = catalog_events.send(AppEvent::AppCatalogReady); }
        let notify = catalog_events.clone();
        crate::index::invalidate_catalog(crate::config::profile_root(), move || { let _ = notify.send(AppEvent::AppCatalogReady); });
    });
    app.launcher
        .set_file_categories(ModelRc::new(VecModel::from(
            crate::file_search::FileCategory::ALL
                .iter()
                .map(|category| category.label().into())
                .collect::<Vec<slint::SharedString>>(),
        )));
    app.wire();
    let input = native_input::NativeInput::start(
        events.clone(),
        settings["quickSearchShortcut"].as_str().unwrap().into(),
        plugin_feature_hotkeys(&settings),
    );
    app.input.replace(Some(input.handle()));
    app.panel_settings
        .borrow_mut()
        .initialize(|s| input.handle().configure_panel(s));
    eprintln!("panel: settings {:?}", app.panel_settings.borrow().status());
    app.apply_theme();
    let theme_observer = crate::settings_ui::ThemeObserver::install();
    let update_server = if crate::config::production_mode() {
        let update_events = events.clone();
        match webtools_ipc::update_pipe::UpdatePipeServer::start(
            webtools_ipc::update_pipe::UPDATE_PIPE_NAME,
            std::process::id(),
            true,
            move || {
                let _ = update_events.send(AppEvent::Quit);
            },
        ) {
            Ok(server) => Some(server),
            Err(error) => {
                eprintln!("app: update pipe unavailable: {error}");
                None
            }
        }
    } else {
        None
    };
    if let Some(failed) = input.startup_unavailable.first() {
        let count = input.startup_unavailable.len();
        let message = format!("{} 的 {} 无法注册（共 {} 项）。请在插件管理中更换快捷键。", failed.feature_id, failed.shortcut, count);
        if !tray.notify("插件快捷键不可用", &message) {
            app.launcher.set_status(message.into());
        }
    }
    if panel_first {
        app.capture();
    } else if !std::env::args().any(|arg| arg == "--startup") {
        app.show_launcher();
    }
    let prefetch_handle = if !cfg!(test) && app.config.prefetch_manager_cache() {
        app.config.manager_exe().and_then(|exe| {
            crate::prefetch::schedule(
                Some(std::path::PathBuf::from(exe)),
                profile_root.clone(),
                Duration::from_secs(8),
                prefetch_cancelled.clone(),
            )
        })
    } else {
        None
    };
    let weak = Rc::downgrade(&app);
    let timer = slint::Timer::default();
    let mut was_active = false;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(25),
        move || {
            let Some(app) = weak.upgrade() else { return };
            app.pump();
            app.maintain_surfaces();
            let active = app.state.borrow().active == Surface::Launcher
                && visual::current_foreground()
                    == crate::window_by_title("WebTools Launcher");
            if was_active
                && !active
                && app.state.borrow().active == Surface::Launcher
                && !app.launcher_focus_pending.get()
            {
                if app.pending_handoff.borrow().is_some() {
                    app.hide_preserving_manager_session();
                } else {
                    app.hide();
                }
            }
            was_active = active;
        },
    );
    if std::env::var("WT_APP_SMOKE").as_deref() == Ok("1") {
        smoke(app.clone());
    }
    #[cfg(test)]
    let settings_driver =
        std::env::var_os("WT_SETTINGS_TEST_CHILD").map(|_| settings_tests::drive(app.clone()));
    #[cfg(test)]
    let panel_driver =
        std::env::var_os("WT_PANEL_SETTINGS_TEST_CHILD").map(|_| panel_tests::drive(app.clone()));
    pump::run(&app)?;
    prefetch_cancelled.store(true, Ordering::Relaxed);
    if let Some(handle) = prefetch_handle {
        let _ = handle.join();
    }
    #[cfg(test)]
    if let Some(driver) = settings_driver {
        driver.finish();
    }
    #[cfg(test)]
    if let Some(driver) = panel_driver {
        driver.finish();
    }
    timer.stop();
    drop(update_server);
    drop(tray);
    drop(theme_observer);
    drop(input);
    app.hide();
    crate::file_search::shutdown();
    if let Some(server)=app.mcp_server.borrow_mut().take() { server.stop(); }
    if let Some(runtime) = app.runtime.borrow_mut().take() {
        runtime.shutdown();
    }
    for worker in app.workers.borrow_mut().drain(..) {
        // A pending UAC dialog must not block host exit. Its helper checks this
        // host before starting and owns its engine in a kill-on-close job.
        if worker.is_finished() || !crate::file_search::startup_pending() {
            let _ = worker.join();
        }
    }
    eprintln!("app: shutdown complete");
    Ok(())
}
fn smoke(app: Rc<NativeApp>) {
    // Drives the normal controller and actual HWNDs, not a second fixture implementation.
    for (at, step) in [
        (400, 0),
        (900, 1),
        (1500, 2),
        (1900, 3),
        (2250, 4),
        (2600, 5),
    ] {
        let app = app.clone();
        slint::Timer::single_shot(Duration::from_millis(at), move || match step {
            0 => {
                assert!(app.launcher.window().is_visible());
                app.capture();
            }
            1 => {
                assert!(!app.launcher.window().is_visible());
                let panel = app.panel.borrow();
                let panel = panel.as_ref().expect("normal entry must create panel");
                assert!(panel.ui.window().is_visible());
                unsafe {
                    let hwnd = crate::window_by_title("WebTools Super Panel");
                    let style = windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                        hwnd as _, -20,
                    );
                    assert_ne!(style & 0x08000000, 0, "panel NOACTIVATE");
                    let launcher = crate::window_by_title("WebTools Launcher");
                    if launcher != 0 {
                        assert_eq!(
                            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
                                launcher as _,
                                -20
                            ) & 0x08000000,
                            0,
                            "launcher must activate"
                        );
                    }
                }
                panel.ui.invoke_open_search();
            }
            2 => {
                assert!(app.launcher.window().is_visible());
                assert!(app.panel.borrow().is_none());
                app.capture();
            }
            3 => {
                let p = app.panel.borrow();
                let p = p.as_ref().unwrap();
                p.ui.set_result_visible(true);
                app.escape();
                assert!(!p.ui.get_result_visible());
                assert!(p.ui.window().is_visible());
            }
            4 => {
                app.escape();
                assert!(app.panel.borrow().is_none());
                assert!(!app.launcher.window().is_visible());
            }
            _ => {
                eprintln!("PASS app normal-entry shared-surfaces search-return noactivate result-first-escape panel-escape");
                app.event(AppEvent::Quit);
            }
        });
    }
}
