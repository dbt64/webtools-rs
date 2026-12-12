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

fn manager_connection_notice(event: &HostEvent) -> Option<&'static str> {
    match event {
        HostEvent::Reconnecting { .. } => Some("正在连接 WebTools 管理端…"),
        HostEvent::Connected => Some(""),
        HostEvent::Disconnected(_) => Some("WebTools 管理端连接失败。"),
        _ => None,
    }
}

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

/// 判断两个搜索目标是否指向同一业务条目，用于在后台数据刷新时保留当前高亮项。
fn target_identity_matches(left: &visual::Target, right: &visual::Target) -> bool {
    match (left, right) {
        (
            visual::Target::Application(left_catalog, left_idx),
            visual::Target::Application(right_catalog, right_idx),
        ) => left_catalog
            .apps
            .get(*left_idx)
            .zip(right_catalog.apps.get(*right_idx))
            .is_some_and(|(a, b)| a.id == b.id),
        (
            visual::Target::SavedWebsite { recent_key: a, .. },
            visual::Target::SavedWebsite { recent_key: b, .. },
        ) => a == b,
        (visual::Target::Website(a), visual::Target::Website(b))
        | (visual::Target::WebSearch(a), visual::Target::WebSearch(b))
        | (visual::Target::FilePath(a), visual::Target::FilePath(b))
        | (visual::Target::SearchFiles(a), visual::Target::SearchFiles(b)) => a == b,
        (
            visual::Target::Feature {
                plugin: lp,
                feature: lf,
                ..
            },
            visual::Target::Feature {
                plugin: rp,
                feature: rf,
                ..
            },
        ) => lp == rp && lf == rf,
        (visual::Target::Translation(_), visual::Target::Translation(_)) => true,
        _ => false,
    }
}

/// 后台刷新列表时计算应保留的高亮索引：优先追踪原选中目标，否则钳制旧索引。
fn resolve_preserved_selection(
    previous_target: Option<&visual::Target>,
    previous_selected: i32,
    new_targets: &[visual::Target],
) -> i32 {
    if new_targets.is_empty() {
        return -1;
    }
    if let Some(previous) = previous_target {
        if let Some(position) = new_targets
            .iter()
            .position(|candidate| target_identity_matches(previous, candidate))
        {
            return position as i32;
        }
    }
    if previous_selected >= 0 {
        previous_selected.min((new_targets.len() - 1) as i32)
    } else {
        0
    }
}

/// 判断搜索目标是否需要 Electron 宿主执行（用于键盘移动与鼠标悬停预热）。
fn target_needs_electron(target: &visual::Target) -> bool {
    matches!(
        target,
        visual::Target::Feature { .. } | visual::Target::Translation(_)
    )
}

/// 判断搜索输入期是否应自动触发 Electron 预热。
/// 仅当当前高亮项为真实命中的插件（`Target::Feature`）时触发，避免被尾部兜底翻译项误触发。
fn targets_should_prewarm(targets: &[visual::Target], selected: i32) -> bool {
    selected >= 0
        && targets
            .get(selected as usize)
            .is_some_and(|target| matches!(target, visual::Target::Feature { .. }))
}

struct NativeApp {
    launcher: Baseline,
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
                    match crate::file_search::perform_file_operation(&path, operation) {
                        Ok(()) if operation == 0 => app.hide(),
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
    fn record_recent(&self, key: String) {
        if let Err(error) = self.launcher_state.lock().unwrap().record_recent(key) {
            eprintln!("search memory: failed to save recent command: {error}");
        }
    }

    fn open_launcher_url(&self, url: &str, recent_key: Option<String>) {
        if crate::shell::open_url(url) {
            if let Some(key) = recent_key {
                self.record_recent(key);
            }
            self.hide();
        } else {
            self.launcher.set_status_is_error(true);
            self.launcher.set_status("无法打开该网址".into());
        }
    }

    fn activate_target(&self, target: Option<visual::Target>) {
        match target {
            Some(visual::Target::Application(catalog, index)) => {
                match catalog.launch(index) {
                    Ok(_) => {
                        let query = self.launcher.get_query().to_string();
                        let app = &catalog.apps[index];
                        if let Err(error) = self.launcher_state.lock().unwrap()
                            .record_app_launch(&query, &app.id, app.recent_key()) {
                            eprintln!("search memory: failed to record launch: {error}");
                        }
                        self.hide();
                    }
                    Err(error) => {
                        self.launcher.set_status_is_error(true);
                        self.launcher
                            .set_status(format!("启动失败：{error}").into());
                    }
                }
            }
            Some(visual::Target::SavedWebsite { url, recent_key }) => {
                self.open_launcher_url(&url, Some(recent_key));
            }
            Some(visual::Target::Website(url) | visual::Target::WebSearch(url)) => {
                self.open_launcher_url(&url, None);
            }
            Some(visual::Target::FilePath(path)) => {
                match crate::file_search::perform_file_operation(&path, 0) {
                    Ok(()) => self.hide(),
                    Err(error) => {
                        self.launcher.set_status_is_error(true);
                        self.launcher.set_status(error.into());
                    }
                }
            }
            Some(visual::Target::RevealFile(path)) => {
                match crate::file_search::perform_file_operation(&path, 1) {
                    Ok(()) => self.hide(),
                    Err(error) => {
                        self.launcher.set_status_is_error(true);
                        self.launcher.set_status(error.into());
                    }
                }
            }
            Some(visual::Target::Feature {
                plugin,
                feature,
                launcher_text,
            }) => {
                let command =
                    HostCommand::invoke_launcher(plugin.clone(), feature.clone(), launcher_text);
                if self.is_command_feature(&plugin, &feature) {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在执行插件功能…".into());
                    self.command(command);
                } else {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在打开插件功能…".into());
                    self.open_manager_target(command);
                }
            }
            Some(visual::Target::FeatureWithSelection {
                plugin,
                feature,
                selection,
            }) => {
                let command = HostCommand::invoke_launcher_with_selection(
                    plugin.clone(),
                    feature.clone(),
                    selection,
                );
                if self.is_command_feature(&plugin, &feature) {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在执行插件功能…".into());
                    self.command(command);
                } else {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在打开插件功能…".into());
                    self.open_manager_target(command);
                }
            }
            Some(visual::Target::Translation(text)) => self.open_translation(text),
            Some(visual::Target::SearchFiles(query)) => {
                self.record_recent("webtools.files/search/文件搜索".into());
                self.clear_clipboard_capsule(false);
                let file_query = format!("file:{query}");
                self.launcher.set_query(file_query.clone().into());
                self.query(&file_query);
                self.launcher.invoke_focus_input_at_end(file_query.len() as i32);
            }
            None => {}
        }
    }

    fn refresh_shortcuts(&self) {
        if self.state.borrow().active != Surface::Launcher {
            return;
        }
        let websites = self.settings.borrow()["websites"].clone();
        let features = self.rows.borrow();
        let (sites, plugins) = crate::launcher_shortcuts::project(&websites, &features);
        let mut images =
            crate::icons::saved_website_icons(&crate::config::profile_root(), &websites);
        for shortcut in &plugins {
            if let Some(image) = shortcut
                .icon_reference
                .as_deref()
                .and_then(crate::icons::from_data_url)
            {
                images.insert(shortcut.id.clone(), image);
            }
        }
        let render = |items: &[crate::launcher_shortcuts::Shortcut]| {
            items
                .iter()
                .map(|item| item.visual(images.get(&item.id).cloned()))
                .collect::<Vec<_>>()
        };
        self.launcher
            .set_website_shortcuts(ModelRc::new(VecModel::from(render(&sites))));
        self.launcher
            .set_plugin_shortcuts(ModelRc::new(VecModel::from(render(&plugins))));
        *self.website_targets.borrow_mut() = sites.into_iter().map(|site| site.target).collect();
        *self.plugin_targets.borrow_mut() =
            plugins.into_iter().map(|plugin| plugin.target).collect();
        *self.launcher_icons.borrow_mut() = images;
        if self.launcher.get_website_shortcuts().row_count() <= 6 {
            self.launcher.set_websites_expanded(false);
        }
    }

    fn query(&self, text: &str) {
        self.query_with_selection(text, false);
    }
    /// 后台刷新（如 Electron 启动同步插件/网址或应用目录就绪）时调用，保持用户当前选中的高亮项不回跳。
    fn query_preserving_selection(&self, text: &str) {
        self.query_with_selection(text, true);
    }
    fn request_full_launcher_repaint(&self) {
        self.launcher.window().request_redraw();
        visual::invalidate_launcher_window();
        let launcher = self.launcher.as_weak();
        slint::Timer::single_shot(Duration::from_millis(24), move || {
            if let Some(launcher) = launcher.upgrade() {
                if launcher.window().is_visible() {
                    launcher.window().request_redraw();
                    visual::invalidate_launcher_window();
                }
            }
        });
    }

    fn apply_clipboard_capsule(&self, payload: crate::clipboard::ClipboardPayload) {
        let payload = match payload {
            crate::clipboard::ClipboardPayload::Image {
                width,
                height,
                png_path: None,
            } => {
                if let Some(captured) = crate::clipboard::capture_clipboard_image_to_temp() {
                    crate::clipboard::ClipboardPayload::Image {
                        width: captured.width,
                        height: captured.height,
                        png_path: Some(captured.png_path),
                    }
                } else {
                    crate::clipboard::ClipboardPayload::Image {
                        width,
                        height,
                        png_path: None,
                    }
                }
            }
            other => other,
        };
        self.launcher.set_search_mode("".into());
        self.launcher
            .set_web_engines(ModelRc::new(VecModel::from(Vec::<crate::WebEngineOption>::new())));
        self.launcher.set_file_search_mode(false);
        self.launcher.set_file_menu_visible(false);
        self.launcher.set_file_category_focused(false);
        self.launcher.set_has_clipboard_capsule(true);
        self.launcher
            .set_clipboard_capsule_kind(payload.kind().into());
        self.launcher
            .set_clipboard_capsule_label(payload.capsule_label().into());
        self.launcher.set_query("".into());
        *self.clipboard_capsule.borrow_mut() = Some(payload);
        self.query("");
        self.launcher.invoke_focus_input();
        self.request_full_launcher_repaint();
    }

    fn paste_clipboard_into_capsule(&self) {
        // 手动 Ctrl+V 不受自动带入 TTL 限制，同时消费当前新鲜度避免关窗重开重复带入
        crate::clipboard::mark_consumed();
        if let Some(payload) = crate::clipboard::read_paste_payload() {
            self.apply_clipboard_capsule(payload);
        }
    }

    fn clear_clipboard_capsule(&self, refresh_query: bool) {
        let had = self.clipboard_capsule.borrow_mut().take().is_some();
        self.launcher.set_has_clipboard_capsule(false);
        self.launcher.set_clipboard_capsule_label("".into());
        self.launcher.set_clipboard_capsule_kind("".into());
        if had && refresh_query {
            let current = self.launcher.get_query().to_string();
            self.query(&current);
            self.launcher.invoke_focus_input();
            self.request_full_launcher_repaint();
        }
    }

    fn edit_clipboard_capsule(&self) {
        let existing = self.clipboard_capsule.borrow_mut().take();
        self.launcher.set_has_clipboard_capsule(false);
        self.launcher.set_clipboard_capsule_label("".into());
        self.launcher.set_clipboard_capsule_kind("".into());
        if let Some(crate::clipboard::ClipboardPayload::Text(text)) = existing {
            let single = text.replace(['\r', '\n'], " ");
            self.launcher.set_query(single.clone().into());
            self.query(&single);
            self.launcher.invoke_focus_input_at_end(single.len() as i32);
        } else {
            self.query("");
            self.launcher.invoke_focus_input();
        }
    }

    fn query_with_selection(&self, text: &str, preserve_selection: bool) {
        let generation = self.search_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(payload) = self.clipboard_capsule.borrow().clone() {
            self.launcher.set_status_is_error(false);
            self.launcher.set_file_retry_visible(false);
            self.launcher.set_file_settings_visible(false);
            self.launcher.set_search_mode("".into());
            self.launcher.set_web_engines(ModelRc::new(VecModel::from(
                Vec::<crate::WebEngineOption>::new(),
            )));
            self.launcher.set_file_search_mode(false);
            self.launcher.set_file_menu_visible(false);
            self.launcher.set_file_category_focused(false);
            self.launcher.set_file_engine_source("".into());
            let settings = self.settings.borrow().clone();
            let features = self.rows.borrow().clone();
            let (rows, targets) = visual::build_for_clipboard(
                &payload,
                text,
                &features,
                &settings,
                &self.launcher_icons.borrow(),
            );
            let next_selected = if rows.is_empty() {
                -1
            } else if preserve_selection {
                self.launcher
                    .get_selected()
                    .clamp(0, (rows.len() as i32) - 1)
            } else {
                0
            };
            *self.targets.borrow_mut() = targets;
            self.launcher.set_selected(next_selected);
            self.launcher.set_rows(ModelRc::new(VecModel::from(rows)));
            self.launcher.set_status("".into());
            return;
        }
        let raw = text.trim();
        self.launcher.set_status_is_error(false);
        self.launcher.set_file_retry_visible(false);
        self.launcher.set_file_settings_visible(false);
        if raw
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
        {
            self.launcher.set_search_mode("".into());
            self.launcher
                .set_web_engines(ModelRc::new(VecModel::from(Vec::<crate::WebEngineOption>::new())));
            self.launcher.set_file_search_mode(true);
            self.launcher.set_file_menu_visible(false);
            self.launcher.set_file_category_focused(false);
            self.launcher.set_file_engine_source("".into());
            self.launcher
                .set_file_category_counts(ModelRc::new(VecModel::from(vec![0; crate::file_search::FileCategory::ALL.len()])));
            self.file_hits.borrow_mut().clear();
            self.file_icon_pixels.borrow_mut().clear();
            self.file_category
                .set(crate::file_search::FileCategory::All);
            self.launcher.set_file_category_selected(0);
            let query = raw[5..].trim().to_string();
            self.launcher
                .set_rows(ModelRc::new(VecModel::from(Vec::<crate::VisualRow>::new())));
            self.targets.borrow_mut().clear();
            self.launcher.set_selected(-1);
            let settings = self.settings.borrow();
            if settings["everythingEnabled"] != true {
                self.launcher.set_file_settings_visible(true);
                self.launcher
                    .set_status("请先在 WebTools 设置中启用文件搜索，并关联便携或本机 Everything 引擎。".into());
            } else if query.is_empty() {
                self.launcher.set_file_engine_source("Everything · 已就绪".into());
                self.launcher
                    .set_status("在 file: 后输入文件名关键词即可按左侧 9 类筛选文件；选中后按 Shift+F10 或点击 ⋮ 调出操作菜单。".into());
            } else {
                self.launcher.set_status("正在搜索 Everything…".into());
                let path = settings["everythingEsPath"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                drop(settings);
                let events = self.events.clone();
                let current = self.search_generation.clone();
                self.workers.borrow_mut().push(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(160));
                    if current.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let result = crate::file_search::search_with_progress(
                        &path,
                        &query,
                        || current.load(Ordering::SeqCst) == generation,
                        |status| {
                            let _ = events.send(AppEvent::FileSearchStatus {
                                generation,
                                status: status.into(),
                            });
                        },
                    );
                    let icon_paths = result
                        .as_ref()
                        .map(|output| {
                            output
                                .hits
                                .iter()
                                .take(20)
                                .map(|hit| hit.path.clone())
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if current.load(Ordering::SeqCst) == generation {
                        let _ = events.send(AppEvent::FileSearchComplete { generation, result });
                    }
                    if !icon_paths.is_empty() {
                        let mut icon_pixels = Vec::with_capacity(icon_paths.len());
                        for path in icon_paths {
                            if current.load(Ordering::SeqCst) != generation {
                                return;
                            }
                            icon_pixels.push(crate::icons::file_path_pixels(&path));
                        }
                        if current.load(Ordering::SeqCst) == generation {
                            let _ = events.send(AppEvent::FileSearchIconsComplete {
                                generation,
                                icon_pixels,
                            });
                        }
                    }
                }));
            }
            return;
        }
        self.launcher.set_file_search_mode(false);
        self.launcher.set_file_menu_visible(false);
        self.launcher.set_file_category_focused(false);
        self.launcher.set_file_engine_source("".into());
        self.file_hits.borrow_mut().clear();
        self.file_icon_pixels.borrow_mut().clear();
        let websites = self.settings.borrow()["websites"].clone();
        let settings = self.settings.borrow().clone();
        let features = self.rows.borrow().clone();
        let mode = if raw.starts_with('?') {
            "web"
        } else if raw.starts_with('/') {
            "websites"
        } else {
            ""
        };
        self.launcher.set_search_mode(mode.into());
        let engine_override = self.selected_web_engine.borrow().clone();
        if mode == "web" {
            let (_, active_name, _, options) =
                visual::resolve_web_engine(&settings, engine_override.as_deref());
            self.launcher.set_active_engine_name(active_name.into());
            self.launcher
                .set_web_engines(ModelRc::new(VecModel::from(options)));
        } else {
            self.launcher
                .set_web_engines(ModelRc::new(VecModel::from(Vec::<crate::WebEngineOption>::new())));
        }
        let previous_selected = self.launcher.get_selected();
        let previous_target = if preserve_selection && previous_selected >= 0 {
            self.targets
                .borrow()
                .get(previous_selected as usize)
                .cloned()
        } else {
            None
        };
        let (remembered_app, recent_apps, recent_cmd_keys) = {
            let state = self.launcher_state.lock().unwrap();
            (state.remembered(text), state.recent_app_ids(50), state.recent_cmd_keys().to_vec())
        };
        let (rows, targets) = visual::build_with_memory(
            text,
            crate::index::try_global(),
            &websites,
            &features,
            &settings,
            &self.launcher_icons.borrow(),
            remembered_app.as_deref(),
            &recent_apps,
            &recent_cmd_keys,
            engine_override.as_deref(),
        );
        let selected = if preserve_selection {
            resolve_preserved_selection(previous_target.as_ref(), previous_selected, &targets)
        } else if rows.is_empty() {
            -1
        } else {
            0
        };
        let should_prewarm = !preserve_selection && targets_should_prewarm(&targets, selected);
        *self.targets.borrow_mut() = targets;
        self.launcher.set_selected(selected);
        self.launcher.set_rows(ModelRc::new(VecModel::from(rows)));
        self.launcher.set_status("".into());
        if should_prewarm {
            self.prewarm_manager_if_needed();
        }
    }

    fn present_file_hits(&self) {
        let category = self.file_category.get();
        let raw_query = self.launcher.get_query();
        let query = raw_query.as_str().get(5..).unwrap_or_default().trim();
        let mut rows = Vec::new();
        let mut targets = Vec::new();
        let mut counts = vec![0i32; crate::file_search::FileCategory::ALL.len()];
        let hits = self.file_hits.borrow();
        let icon_pixels = self.file_icon_pixels.borrow();
        for (hit_index, hit) in hits.iter().enumerate() {
            let kind = crate::file_search::FileCategory::classify(
                &hit.path,
                std::path::Path::new(&hit.path).is_dir(),
            );
            counts[0] += 1;
            if let Some(slot) = counts.get_mut(kind.index().max(0) as usize) {
                *slot += 1;
            }
            if category != crate::file_search::FileCategory::All && category != kind {
                continue;
            }
            let icon = icon_pixels
                .get(hit_index)
                .and_then(Option::as_ref)
                .map(|(bytes, edge)| crate::icons::image_from_pixels(bytes, *edge));
            rows.push(crate::VisualRow {
                title: hit.name.as_str().into(),
                title_parts: visual::highlight_parts(&hit.name, query),
                subtitle: hit.location.as_str().into(),
                icon_index: kind.index(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                ..Default::default()
            });
            targets.push(visual::Target::FilePath(hit.path.clone()));
        }
        self.launcher
            .set_file_category_counts(ModelRc::new(VecModel::from(counts)));
        *self.targets.borrow_mut() = targets;
        self.launcher
            .set_selected(if rows.is_empty() { -1 } else { 0 });
        self.launcher.set_rows(ModelRc::new(VecModel::from(rows)));
        if self.launcher.get_rows().row_count() == 0 && !self.file_hits.borrow().is_empty() {
            self.launcher
                .set_status("此文件类型没有匹配的项目。".into());
        } else if self.file_hits.borrow().is_empty() {
            if self.launcher.get_file_engine_source().is_empty() {
                self.launcher
                    .set_file_engine_source("Everything · 已就绪".into());
            }
            self.launcher
                .set_status("没有找到匹配的文件或文件夹。".into());
        } else {
            self.launcher.set_status("".into());
        }
    }
    fn hide(&self) {
        self.hide_surface(false);
    }
    fn hide_preserving_manager_session(&self) {
        self.hide_surface(true);
    }
    fn hide_surface(&self, preserve_manager_session: bool) {
        self.cancel_hover_prewarm();
        self.launcher_focus_pending.set(false);
        self.launcher.set_plugin_loading(false);
        self.clear_clipboard_capsule(false);
        self.search_generation.fetch_add(1, Ordering::SeqCst);
        visual::cancel_surface_window_show_hook();
        if let Some(cancelled) = self.capture_cancel.borrow_mut().take() {
            cancelled.store(true, Ordering::SeqCst);
        }
        self.state.borrow_mut().hide();
        native_input::observe_capture(false);
        native_input::observe_panel(0);
        self.cancel_panel_result();
        self.panel.borrow_mut().take();
        let _ = self.launcher.hide();
        // Only transient render/query data is cleared; persistent data belongs to state stores.
        self.launcher.set_query("".into());
        self.launcher.set_search_mode("".into());
        self.launcher
            .set_web_engines(ModelRc::new(VecModel::from(Vec::<crate::WebEngineOption>::new())));
        self.launcher.set_status("".into());
        self.launcher.set_status_is_error(false);
        self.launcher.set_file_retry_visible(false);
        self.launcher.set_file_settings_visible(false);
        self.launcher.set_file_search_mode(false);
        self.launcher.set_file_menu_visible(false);
        self.launcher.set_file_category_focused(false);
        self.launcher.set_file_engine_source("".into());
        self.launcher.set_file_category_counts(ModelRc::default());
        self.last_preview_text.borrow_mut().clear();
        self.file_hits.borrow_mut().clear();
        self.file_icon_pixels.borrow_mut().clear();
        self.launcher
            .set_rows(ModelRc::new(VecModel::from(Vec::<crate::VisualRow>::new())));
        self.targets.borrow_mut().clear();
        self.website_targets.borrow_mut().clear();
        self.plugin_targets.borrow_mut().clear();
        self.launcher_icons.borrow_mut().clear();
        self.launcher.set_website_shortcuts(ModelRc::default());
        self.launcher.set_plugin_shortcuts(ModelRc::default());
        self.launcher.set_websites_expanded(false);
        if !preserve_manager_session {
            self.end_manager_session();
            self.pending_handoff.borrow_mut().take();
        }
        eprintln!("app: surface=hidden");
    }
    fn begin_manager_session(&self) -> String {
        self.begin_manager_session_with_sync(true)
    }
    fn begin_manager_session_with_sync(&self, notify_runtime: bool) -> String {
        if let Some(id) = self.active_session.borrow().clone() {
            return id;
        }
        let id = webtools_ipc::new_request_id();
        self.ownership.begin_session(&id);
        self.active_session.replace(Some(id.clone()));
        if notify_runtime {
            if let Some(runtime) = self.runtime.borrow().as_ref() {
                let _ = runtime.handle().send(HostCommand::SyncOwnership);
            }
        }
        id
    }
    fn end_manager_session(&self) {
        let Some(id) = self.active_session.borrow_mut().take() else {
            return;
        };
        self.ownership.end_session(&id);
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            let _ = runtime.handle().send(HostCommand::SyncOwnership);
        }
    }
    /// 按需获取会话所有权并确保 Electron 监管运行时已启动。
    fn prewarm_manager_if_needed(&self) {
        self.prefetch_cancelled.store(true, Ordering::Relaxed);
        self.begin_manager_session();
        self.ensure_manager();
    }
    /// 取消尚未触发的悬停防抖预热定时器。
    fn cancel_hover_prewarm(&self) {
        self.hover_prewarm_generation
            .set(self.hover_prewarm_generation.get().wrapping_add(1));
    }
    /// 80ms 悬停防抖预热：快速划过不触发，停稳准备点击时提前拉起 Electron。
    fn schedule_hover_prewarm(&self, active: bool) {
        let generation = self.hover_prewarm_generation.get().wrapping_add(1);
        self.hover_prewarm_generation.set(generation);
        if !active || self.active_session.borrow().is_some() {
            return;
        }
        let events = self.events.clone();
        slint::Timer::single_shot(HOVER_PREWARM_DEBOUNCE, move || {
            let _ = events.send(AppEvent::HoverPrewarmDue(generation));
        });
    }
    fn show_launcher(&self) -> bool {
        self.show_launcher_with_ack(None)
    }
    fn refresh_app_catalog(&self) {
        let events = self.events.clone();
        crate::index::request_refresh(crate::config::profile_root(), move || {
            let _ = events.send(AppEvent::AppCatalogReady);
        });
    }
    fn show_launcher_with_ack(
        &self,
        shown_reply: Option<std::sync::mpsc::SyncSender<bool>>,
    ) -> bool {
        self.show_launcher_from_origin(shown_reply, None)
    }
    fn capture_external_target(&self, hwnd: isize) -> Option<crate::paste_target::PasteTarget> {
        let electron_pid = self
            .runtime
            .borrow()
            .as_ref()
            .and_then(HostRuntime::electron_pid);
        let origin = crate::paste_target::PasteTarget::capture_excluding(hwnd, electron_pid);
        if let Some(target) = origin {
            self.external.set(target);
            visual::record_last_active_window(target.window);
        } else if hwnd == 0
            || visual::window_info(hwnd)
                .is_none_or(|info| visual::is_desktop_window_class(&info.class_name))
        {
            // 从桌面唤起或前台窗口已销毁时显式清空过时的外部窗口快照（不误清切自自身宿主窗口的场景）
            visual::clear_last_active_window();
        }
        origin
    }

    fn show_launcher_from_origin(
        &self,
        mut shown_reply: Option<std::sync::mpsc::SyncSender<bool>>,
        origin: Option<crate::paste_target::PasteTarget>,
    ) -> bool {
        let returning_from_temporary_window = shown_reply.is_some();
        if !returning_from_temporary_window {
            if let Some(origin) = origin {
                self.external.set(origin);
            } else {
                self.capture_external_target(visual::current_foreground());
            }
        }
        self.hide();
        self.launcher_focus_pending
            .set(returning_from_temporary_window);
        self.state.borrow_mut().launcher();
        self.launcher
            .set_expanded(self.settings.borrow()["launcherDisplayMode"] == "expanded");
        self.apply_theme();
        self.refresh_shortcuts();
        // 仅在有效期内且尚未被消费的新鲜用户复制才自动带入胶囊（判完立即清零，一次性消费）
        let pending_capsule = if !returning_from_temporary_window {
            let ttl = self.config.clipboard_auto_paste_ttl();
            if crate::clipboard::consume_fresh_copy(ttl) {
                crate::clipboard::read_paste_payload()
            } else {
                None
            }
        } else {
            crate::clipboard::mark_consumed();
            None
        };
        let launcher_hwnd = crate::window_by_title("WebTools Launcher");
        if launcher_hwnd == 0 {
            let _ = visual::arm_surface_window_show_hook();
        } else {
            visual::disable_window_transitions(launcher_hwnd);
        }
        if let Err(error) = self.launcher.show() {
            eprintln!("app: Launcher show failed: {error}");
            self.launcher_focus_pending.set(false);
            self.state.borrow_mut().hide();
            if let Some(reply) = shown_reply.take() {
                let _ = reply.send(false);
            }
            return false;
        }
        let launcher_hwnd = crate::window_by_title("WebTools Launcher");
        if launcher_hwnd != 0 && !visual::disable_window_transitions(launcher_hwnd) {
            eprintln!("app: Launcher window preparation failed hwnd=0x{launcher_hwnd:x}");
        }
        visual::place_launcher_now();
        if let Some(payload) = pending_capsule {
            self.apply_clipboard_capsule(payload);
        }
        let active = visual::focus_launcher_window(launcher_hwnd);
        if active {
            self.launcher.invoke_focus_input();
            // HWND creation queues winit activation events on the first show.
            // Restore the editor after those events, without stealing focus if
            // the user has already switched to another window.
            let launcher = self.launcher.as_weak();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(launcher) = launcher.upgrade() {
                    let hwnd = crate::window_by_title("WebTools Launcher");
                    if launcher.window().is_visible() && hwnd != 0 && visual::current_foreground() == hwnd
                        && visual::focus_launcher_window(hwnd) { launcher.invoke_focus_input(); }
                }
            });
        }
        if !active && std::env::var("WT_FOCUS_TRACE").is_ok() {
            eprintln!("app: Launcher is visible but Windows did not activate it on first request");
        }
        // This acknowledgement means the Launcher surface was shown. Electron
        // closes the temporary window after this reply, then sends a second
        // focus request. Keep blur-to-hide suppressed until that handoff ends.
        if let Some(reply) = shown_reply.take() {
            let _ = reply.send(self.launcher.window().is_visible());
        }
        if !active && !returning_from_temporary_window {
            retry_launcher_focus(
                self.launcher.as_weak(),
                self.launcher_focus_pending.clone(),
                10,
            );
        }
        eprintln!("app: surface=launcher pid={}", std::process::id());
        true
    }
    fn refocus_launcher_after_handoff(&self) -> bool {
        if self.state.borrow().active != Surface::Launcher || !self.launcher.window().is_visible() {
            self.launcher_focus_pending.set(false);
            return false;
        }
        self.launcher_focus_pending.set(true);
        visual::place_launcher_now();
        let hwnd = crate::window_by_title("WebTools Launcher");
        let active = visual::focus_launcher_window(hwnd);
        if active {
            self.launcher_focus_pending.set(false);
            self.launcher.invoke_focus_input();
        } else {
            retry_launcher_focus(
                self.launcher.as_weak(),
                self.launcher_focus_pending.clone(),
                10,
            );
        }
        active
    }
    fn capture(&self) {
        self.capture_with_source(false);
    }
    fn capture_with_source(&self, from_mouse: bool) {
        if !self.panel_settings.borrow().enabled() {
            return;
        }
        *TRIGGER_AT.lock().unwrap() = Some(std::time::Instant::now());
        let toggle_off = {
            let state = self.state.borrow();
            state.active == Surface::Panel || state.is_pending()
        };
        if toggle_off {
            self.hide();
            return;
        }
        let panel_anchor = visual::cursor_position();
        let raw_foreground = visual::current_foreground();
        let original_foreground =
            if raw_foreground == crate::window_by_title("WebTools Launcher") {
                self.external.get().window
            } else {
                raw_foreground
            };
        let point_window = if from_mouse {
            visual::work_window_at(panel_anchor)
        } else {
            None
        };
        let (foreground, window_info) = match point_window {
            Some(info) if visual::is_capturable_point_window(&info) => {
                if info.hwnd != original_foreground
                    && !visual::is_desktop_window_class(&info.class_name)
                {
                    self.hide_preserving_manager_session();
                    if visual::focus_window_for_capture(info.hwnd) {
                        (info.hwnd, Some(info))
                    } else {
                        (
                            original_foreground,
                            visual::window_info(original_foreground),
                        )
                    }
                } else {
                    self.hide_preserving_manager_session();
                    (info.hwnd, Some(info))
                }
            }
            _ => {
                self.hide_preserving_manager_session();
                (
                    original_foreground,
                    visual::window_info(original_foreground),
                )
            }
        };
        self.capture_external_target(foreground);
        visual::restore_foreground(foreground);
        let generation = self.state.borrow_mut().capture();
        native_input::observe_capture(true);
        let capture_token = native_input::capture_token();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.capture_cancel.replace(Some(cancelled.clone()));
        if !self.state.borrow_mut().show_pending_panel(generation) {
            self.hide();
            return;
        }
        let mut panel = match PanelController::new(
            String::new(),
            None,
            window_info.clone(),
            &self.rows.borrow(),
            self.events.clone(),
            self.panel_settings.clone(),
        ) {
            Ok(panel) => panel,
            Err(error) => {
                eprintln!("app: panel creation failed: {error}");
                self.hide();
                return;
            }
        };
        let (_, engine_name, _, _) = visual::resolve_web_engine(
            &self.settings.borrow(),
            self.selected_web_engine.borrow().as_deref(),
        );
        panel.set_search_engine_name(engine_name);
        // 先以九宫格（board）模式 0ms 即时展示，后台异步捕获若命中文本/文件/图像再无缝切换为上下文卡片；
        // 无选中内容时避免先显示空白捕获占位并苦等 250~400ms。
        let launcher_theme = self.launcher.global::<crate::HostTheme>();
        let panel_theme = panel.ui.global::<crate::HostTheme>();
        panel_theme.set_light(launcher_theme.get_light());
        panel_theme.set_fluenzy(launcher_theme.get_fluenzy());
        let panel_hwnd = crate::window_by_title("WebTools Super Panel");
        if panel_hwnd == 0 {
            let _ = visual::arm_surface_window_show_hook();
        } else {
            visual::prepare_panel_window_before_show(panel_hwnd);
        }
        if panel.ui.show().is_err() {
            visual::cancel_surface_window_show_hook();
            self.hide();
            return;
        }
        let hwnd = crate::window_by_title("WebTools Super Panel");
        if !visual::disable_window_transitions(hwnd) {
            eprintln!("app: DWM transition disable failed for Super Panel hwnd=0x{hwnd:x}");
        }
        visual::prepare_panel(&panel.ui, panel_anchor);
        native_input::observe_panel(hwnd);
        if visual::current_foreground() == hwnd {
            visual::restore_foreground(foreground);
        }
        if timing() {
            if let Some(at) = *TRIGGER_AT.lock().unwrap() {
                eprintln!("timing: first-frame={:?}", at.elapsed());
            }
        }
        let weak = panel.ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(40), move || {
            if let Some(panel) = weak.upgrade() {
                if panel.window().is_visible() {
                    let hwnd = crate::window_by_title("WebTools Super Panel");
                    if hwnd != 0 {
                        visual::disable_window_transitions(hwnd);
                    }
                    visual::prepare_panel(&panel, panel_anchor);
                    native_input::observe_panel(hwnd);
                    if visual::current_foreground() == hwnd {
                        visual::restore_foreground(foreground);
                    }
                }
            }
        });
        self.panel.replace(Some(panel));
        let events = self.events.clone();
        self.workers.borrow_mut().push(std::thread::spawn(move || {
            let fixture = std::env::var("WT_PANEL_FAKE_SELECTION").ok();
            let current = || {
                !cancelled.load(Ordering::SeqCst)
                    && native_input::capture_current(capture_token)
                    && (fixture.is_some() || visual::current_foreground() == foreground)
            };
            if !current() {
                let _ = events.send(AppEvent::CaptureAborted(generation));
                return;
            }
            // 诊断桩跳过外部应用键鼠输入捕获
            let (text, context, captured_image) = if let Some(text) = fixture.as_ref() {
                (text.clone(), None, None)
            } else {
                let shell = crate::shell_context::capture_from(
                    windows::Win32::Foundation::HWND(foreground as *mut _),
                );
                if shell.is_some() {
                    (String::new(), shell, None)
                } else {
                    match visual::capture_selection_payload_while(current) {
                        Some(visual::CapturedSelection::Text(text)) => (text, None, None),
                        Some(visual::CapturedSelection::Image(image)) => {
                            (String::new(), None, Some(image))
                        }
                        Some(visual::CapturedSelection::Files(paths)) => (
                            String::new(),
                            Some(ShellContext {
                                kind: crate::shell_context::ShellKind::Files,
                                folder_path: String::new(),
                                folder_name: String::new(),
                                items: paths,
                            }),
                            None,
                        ),
                        None => (String::new(), None, None),
                    }
                }
            };
            if !current() {
                let _ = events.send(AppEvent::CaptureAborted(generation));
                return;
            }
            if timing() {
                if let Some(at) = *TRIGGER_AT.lock().unwrap() {
                    eprintln!(
                        "timing: capture={:?} text={} shell={} image={}",
                        at.elapsed(),
                        text.chars().count() > 0,
                        context.is_some(),
                        captured_image.is_some()
                    );
                }
            }
            pump::activate(&events, AppEvent::Captured {
                generation,
                text,
                context,
                captured_image,
                window_info,
                foreground,
                anchor: panel_anchor,
            });
        }));
        eprintln!("app: surface=panel pid={} hwnd={hwnd}", std::process::id());
    }
    fn present(
        &self,
        generation: u64,
        text: String,
        context: Option<ShellContext>,
        captured_image: Option<crate::clipboard::CapturedImage>,
        window_info: Option<crate::visual::WorkWindowInfo>,
        foreground: isize,
        anchor: Option<(i32, i32)>,
    ) {
        if std::env::var_os("WT_PANEL_FAKE_SELECTION").is_none()
            && visual::current_foreground() != foreground
        {
            let cancelled = self.state.borrow_mut().cancel(generation);
            if cancelled {
                self.hide();
            }
            return;
        }
        if !self.state.borrow_mut().present(generation) {
            return;
        }
        if captured_image.is_some() {
            // 同步消费剪贴板新鲜度，避免面板刚捕获的贴图在随后呼出搜索框时重复弹出胶囊
            crate::clipboard::mark_consumed();
        }
        let preview_text = text.clone();
        // 仅纯文本选区触发翻译预览；避免图像/文件上下文误触发
        let selected_text_context = context.is_none() && captured_image.is_none();
        native_input::observe_capture(false);
        let mut panel_slot = self.panel.borrow_mut();
        let Some(panel) = panel_slot.as_mut() else {
            drop(panel_slot);
            self.hide();
            return;
        };
        let empty_capture =
            text.trim().is_empty() && context.is_none() && captured_image.is_none();
        if empty_capture && panel.ui.get_mode() != "capturing" {
            // 面板已以九宫格模式 0ms 展示且本次未捕获到选区，保持界面纹丝不动，避免闪烁或打断鼠标操作
            drop(panel_slot);
            *self.last_preview_text.borrow_mut() = String::new();
            return;
        }
        let (_, engine_name, _, _) = visual::resolve_web_engine(
            &self.settings.borrow(),
            self.selected_web_engine.borrow().as_deref(),
        );
        panel.set_search_engine_name(engine_name);
        panel.set_context(
            text,
            context,
            captured_image,
            window_info,
            &self.rows.borrow(),
        );
        let hwnd = crate::window_by_title("WebTools Super Panel");
        if timing() {
            if let Some(at) = *TRIGGER_AT.lock().unwrap() {
                eprintln!("timing: context-ready={:?}", at.elapsed());
            }
        }
        visual::prepare_panel(&panel.ui, anchor);
        panel.ui.window().request_redraw();
        visual::invalidate_window(hwnd);
        let weak = panel.ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(40), move || {
            if let Some(panel) = weak.upgrade() {
                if panel.window().is_visible() {
                    let hwnd = crate::window_by_title("WebTools Super Panel");
                    if hwnd != 0 {
                        visual::disable_window_transitions(hwnd);
                    }
                    visual::prepare_panel(&panel, anchor);
                    panel.window().request_redraw();
                    visual::invalidate_window(hwnd);
                    native_input::observe_panel(hwnd);
                    eprintln!("app: panel-mapped hwnd={hwnd}");
                    if visual::current_foreground() == hwnd {
                        visual::restore_foreground(foreground);
                    }
                }
            }
        });
        drop(panel_slot);
        if selected_text_context {
            *self.last_preview_text.borrow_mut() = preview_text.clone();
            self.start_translation_preview(&preview_text);
        } else {
            self.last_preview_text.borrow_mut().clear();
        }
        eprintln!("app: panel-context-ready hwnd={hwnd}");
    }
    fn cancel_pending_capture_after_interaction(&self) {
        if !self.state.borrow().is_pending() {
            return;
        }
        if let Some(cancelled) = self.capture_cancel.borrow_mut().take() {
            cancelled.store(true, Ordering::SeqCst);
        }
        native_input::observe_capture(false);
        self.state.borrow_mut().cancel_pending();
    }
    fn ensure_manager(&self) {
        self.ensure_manager_with_hint(None);
    }
    fn ensure_manager_with_hint(&self, initial_surface_hint: Option<&'static str>) {
        let finished = self
            .runtime
            .borrow()
            .as_ref()
            .is_some_and(HostRuntime::is_finished);
        if finished {
            if let Some(server)=self.mcp_server.borrow_mut().take() { server.stop(); }
            if let Some(runtime) = self.runtime.borrow_mut().take() {
                runtime.shutdown();
            }
            self.host_events.borrow_mut().take();
            eprintln!("app: replacing finished Manager runtime");
        }
        if self.runtime.borrow().is_some() {
            return;
        }
        let Some(exe) = self.config.manager_exe() else {
            return;
        };
        let args = self
            .config
            .manager_args
            .clone()
            .unwrap_or_else(|| crate::config::default_manager_args(crate::config::production_mode()));
        // The experimental host must not start a Manager against a production profile.
        if !crate::config::production_mode() && !args.iter().any(|arg| arg == "--phase4g-manager-test") {
            eprintln!(
                "app: Manager configuration needs --phase4g-manager-test for isolated development"
            );
            return;
        }
        let (events, receiver) = mpsc::channel();
        let mcp_root=crate::config::profile_root();
        // Only phase4g uses HostOptions.profile; production Manager keeps the established Nook userData.
        let manager_profile=if args.iter().any(|arg|arg=="--phase4g-manager-test") {
            webtools_ipc::mcp_store::mcp_profile_path(&mcp_root)
        } else { mcp_root.clone() };
        let runtime = HostRuntime::start_with_options(
            exe,
            args,
            Duration::from_secs(self.config.idle_trim_seconds.unwrap_or(30)),
            self.config.manager_grace_period(),
            initial_surface_hint,
            self.prefetch_cancelled.clone(),
            events,
            self.ownership.clone(),
            self.launcher_state.clone(),
            self.projection_cache.clone(),
        );
        match crate::mcp_server::McpServerHandle::new(&mcp_root,&manager_profile,runtime.mcp_dispatch(),runtime.handle()) {
            Ok(server)=>{
                let handler=server.clone(); runtime.set_mcp_handler(Box::new(move|kind,payload|handler.operation(kind,payload)));
                if server.start_saved().is_err() { eprintln!("mcp: listener unavailable; Launcher remains usable"); }
                self.mcp_server.replace(Some(server));
            },
            Err(_)=>{
                runtime.set_mcp_handler(Box::new(move|kind,_| {
                    match kind {
                        "mcp-gateway-negotiate-v1"=>Ok(serde_json::json!({})),
                        "mcp-admin-get-v1"=>Ok(serde_json::json!({"enabled":false,"running":false,"phase":"error","catalogReady":false,"activeCalls":0,"error":{"code":"MCP_CONFIG_INVALID","message":"无法读取本地 MCP 服务配置，原文件已保留。"}})),
                        _=>Err("无法读取本地 MCP 服务配置，原文件已保留。".into())
                    }
                }));
            }
        }
        self.host_events.replace(Some(receiver));
        self.runtime.replace(Some(runtime));
        eprintln!("app: manager-owner=session-scoped");
    }
    fn command(&self, command: HostCommand) -> bool {
        let temporary_session = if self.active_session.borrow().is_none() {
            Some(self.begin_manager_session_with_sync(false))
        } else {
            None
        };
        let command = command.with_request_ownership(temporary_session.clone());
        if let Some(id) = command.request_id() {
            crate::startup::trace_window("activation", Some(id), self.runtime.borrow().as_ref().and_then(HostRuntime::electron_pid));
        }
        self.prefetch_cancelled.store(true, Ordering::Relaxed);
        self.ensure_manager();
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            match runtime.handle().send(command) {
                Ok(()) => true,
                Err(_) => {
                    if temporary_session.is_some() {
                        self.end_manager_session();
                    }
                    self.launcher.set_status_is_error(true);
                    self.launcher.set_status("管理端未就绪".into());
                    false
                }
            }
        } else {
            if temporary_session.is_some() {
                self.end_manager_session();
            }
            self.launcher.set_status_is_error(true);
            self.launcher.set_status("管理端未就绪".into());
            false
        }
    }
    fn open_manager_page(&self, section: &'static str) {
        self.open_manager_target(HostCommand::open_page(section));
    }
    fn open_translation(&self, text: String) {
        self.open_manager_target(HostCommand::translation(text, "launcher"));
    }
    fn open_manager_target(&self, command: HostCommand) {
        let source = self.state.borrow().active;
        if source == Surface::Launcher {
            self.launcher.set_plugin_loading(true);
        }
        // 不提前发送 SyncOwnership，避免在冷启动时抢占队列头部导致
        // initial_surface_hint_for_command 读不到 OpenPage 而使并行预建窗失效；
        // 若已有前一个未完成的交接请求，为本次请求分配独立所有权会话，防止前序 SessionEnded 误伤本次交接。
        let session = if self.pending_handoff.borrow().is_some() {
            let id = webtools_ipc::new_request_id();
            self.ownership.begin_session(&id);
            id
        } else {
            self.begin_manager_session_with_sync(false)
        };
        let command = command.with_request_ownership(Some(session.clone()));
        let request_id = command.request_id().unwrap_or_default().to_owned();
        if !request_id.is_empty() {
            crate::startup::trace_window("activation", Some(&request_id), self.runtime.borrow().as_ref().and_then(HostRuntime::electron_pid));
            self.pending_handoff.replace(Some(PendingWindowHandoff {
                request_id,
                session_id: session.clone(),
                source,
            }));
            match source {
                Surface::Launcher => {
                    self.launcher.set_status_is_error(false);
                    self.launcher.set_status("正在打开窗口…".into());
                }
                Surface::Panel => {
                    if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_is_error(false);
                        panel.ui.set_status_text("正在打开窗口…".into());
                    }
                }
                Surface::Hidden => {}
            }
        }
        self.prefetch_cancelled.store(true, Ordering::Relaxed);
        let surface_hint = crate::host_runtime::initial_surface_hint_for_command(&command);
        self.ensure_manager_with_hint(surface_hint);
        let sent = self
            .runtime
            .borrow()
            .as_ref()
            .is_some_and(|runtime| runtime.handle().send(command).is_ok());
        if sent {
            // Keep the source visible until Electron reports that its target
            // HWND is ready. The request owns this session through that reply.
        } else {
            self.pending_handoff.borrow_mut().take();
            if source == Surface::Launcher {
                self.launcher.set_plugin_loading(false);
            }
            if self.active_session.borrow().as_deref() == Some(session.as_str()) {
                self.end_manager_session();
            } else {
                self.ownership.end_session(&session);
            }
            match source {
                Surface::Launcher => {
                    self.launcher.set_status_is_error(true);
                    self.launcher.set_status("管理端未就绪".into());
                }
                Surface::Panel => {
                    if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_is_error(true);
                        panel.ui.set_status_text("管理端未就绪".into());
                    }
                }
                Surface::Hidden => {}
            }
        }
    }

    fn is_command_feature(&self, plugin: &str, feature: &str) -> bool {
        self.rows.borrow().iter().any(|row| {
            row.plugin_id == plugin
                && row.feature_id == feature
                && row.presentation.as_deref() == Some("command")
        })
    }

    fn complete_window_handoff(&self, request_id: &str, handle: u64, process_id: u32) -> bool {
        let Some(pending) = self
            .pending_handoff
            .borrow()
            .as_ref()
            .filter(|pending| pending.request_id == request_id)
            .cloned()
        else {
            return false;
        };
        let source = if self.state.borrow().active == pending.source {
            match pending.source {
                Surface::Launcher => crate::window_by_title("WebTools Launcher"),
                Surface::Panel => crate::window_by_title("WebTools Super Panel"),
                Surface::Hidden => 0,
            }
        } else {
            0
        };
        if !visual::show_target_and_hide_surface(handle, process_id, source) {
            if pending.source == Surface::Launcher {
                self.launcher.set_plugin_loading(false);
            }
            match pending.source {
                Surface::Launcher => {
                    self.launcher.set_status_is_error(true);
                    self.launcher
                        .set_status("插件窗口交接失败，请重试。".into());
                }
                Surface::Panel => {
                    if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_is_error(true);
                        panel
                            .ui
                            .set_status_text("插件窗口交接失败，请重试。".into());
                    }
                }
                Surface::Hidden => {}
            }
            return false;
        }
        if self
            .pending_handoff
            .borrow()
            .as_ref()
            .is_some_and(|current| current.request_id == request_id)
        {
            self.pending_handoff.borrow_mut().take();
        }
        self.hide_surface(true);
        true
    }

    fn toggle_launcher_or_temporary_window(&self) {
        if self.state.borrow().active == Surface::Launcher {
            self.hide();
            return;
        }
        if self.focus_request_pending.get() {
            let connected = self
                .runtime
                .borrow()
                .as_ref()
                .is_some_and(HostRuntime::is_connected);
            if connected {
                return;
            }
            self.focus_request_pending.set(false);
        }
        // The pipe roundtrip may change foreground. Capture the input control
        // while the user is still in the originating application.
        let origin = self.capture_external_target(visual::current_foreground());
        self.pending_launcher_origin.set(origin);
        let sent = self.runtime.borrow().as_ref().is_some_and(|runtime| {
            if !runtime.is_connected() {
                return false;
            }
            self.focus_request_pending.set(true);
            if runtime.toggle_current_temporary_window() {
                true
            } else {
                self.focus_request_pending.set(false);
                false
            }
        });
        if !sent {
            self.show_launcher_from_origin(None, self.pending_launcher_origin.take());
        }
    }
    fn fallback_pending_focus_to_launcher(&self) {
        if !self.focus_request_pending.replace(false) {
            return;
        }
        let should_show = self.state.borrow().active == Surface::Hidden
            && !self.state.borrow().is_pending();
        if should_show {
            self.show_launcher_from_origin(None, self.pending_launcher_origin.take());
        }
    }
    fn cancel_panel_result(&self) {
        let binding = self.panel_result.borrow_mut().take();
        if let Some(panel) = self.panel.borrow_mut().as_mut() {
            panel.clear_confirmation();
        }
        let Some(binding) = binding.filter(|binding| binding.cancellable) else {
            return;
        };
        let session_id = webtools_ipc::new_request_id();
        self.ownership.begin_session(&session_id);
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            let tx = runtime.handle();
            if tx.send(HostCommand::SyncOwnership).is_ok()
                && tx
                    .send(HostCommand::CancelResult {
                        request_id: binding.request_id,
                        plugin: binding.plugin,
                        feature: binding.feature,
                        session_id: session_id.clone(),
                    })
                    .is_ok()
            {
                return;
            }
        }
        self.ownership.end_session(&session_id);
    }
    fn send_ai_consent_decision(
        &self,
        confirmation: webtools_ipc::quick_result::AIConfirmation,
        approved: bool,
    ) {
        if let Some(runtime) = self.runtime.borrow().as_ref() {
            let _ = runtime.handle().send(HostCommand::AIConsentDecision {
                confirmation,
                approved,
            });
        }
    }
    fn start_translation_preview(&self, text: &str) {
        if !self.panel_settings.borrow().auto_translation_preview()
            || !is_translation_preview_candidate(text)
        {
            return;
        }
        let request_id = webtools_ipc::new_request_id();
        let plugin = "webtools.translation".to_string();
        let feature = "translate-text".to_string();
        self.panel_result.replace(Some(PanelResultBinding {
            request_id: request_id.clone(),
            plugin: plugin.clone(),
            feature: feature.clone(),
            cancellable: true,
        }));
        if let Some(panel) = self.panel.borrow().as_ref() {
            panel.ui.set_result_error(false);
            panel.ui.set_result_cancelled(false);
            panel.ui.set_result_copied(false);
            panel.ui.set_result_source("自动翻译 · 请求中".into());
            panel.ui.set_result_body("正在获取译文预览…".into());
            panel.ui.set_result_cancel_visible(true);
            panel.ui.set_result_visible(true);
        }
        let command = HostCommand::preview_translation(text.to_string(), request_id);
        self.prewarm_manager_if_needed();
        let sent = self
            .runtime
            .borrow()
            .as_ref()
            .is_some_and(|runtime| runtime.handle().send(command).is_ok());
        if !sent {
            self.panel_result.borrow_mut().take();
            if let Some(panel) = self.panel.borrow().as_ref() {
                panel.ui.set_result_cancel_visible(false);
                panel.ui.set_result_error(true);
                panel
                    .ui
                    .set_result_body("翻译预览暂不可用，请重试或点击下方翻译按钮进入独立窗口。".into());
            }
        }
    }
    fn invoke_panel_action(&self, i: i32, is_board: bool) {
        self.cancel_pending_capture_after_interaction();
        let action = self
            .panel
            .borrow()
            .as_ref()
            .and_then(|p| p.action(i, is_board));
        if let Some((plugin, feature, selection)) = action {
            if plugin == "webtools.host" {
                let opened = match feature.as_str() {
                    "search-selected-text" => {
                        let text = selection
                            .as_ref()
                            .filter(|selection| {
                                selection.kind == webtools_ipc::projection::ContextKind::Text
                            })
                            .and_then(|selection| selection.text.as_deref())
                            .unwrap_or_default();
                        let (_, _, template, _) = visual::resolve_web_engine(
                            &self.settings.borrow(),
                            self.selected_web_engine.borrow().as_deref(),
                        );
                        !text.is_empty() && crate::shell::open_search_template(&template, text)
                    }
                    "open-selected-link" => selection
                        .as_ref()
                        .filter(|selection| {
                            selection.kind == webtools_ipc::projection::ContextKind::Text
                        })
                        .and_then(|selection| selection.text.as_deref())
                        .is_some_and(|text| crate::shell::open_url(text.trim())),
                    "open-captured-image" => selection
                        .as_ref()
                        .and_then(|selection| selection.items.first())
                        .map(|(_, path)| path.as_str())
                        .is_some_and(crate::shell::open_file),
                    "save-captured-image" => selection
                        .as_ref()
                        .and_then(|selection| selection.items.first())
                        .map(|(_, path)| path.as_str())
                        .and_then(crate::clipboard::save_captured_image_to_desktop)
                        .is_some_and(|saved| {
                            let saved_str = saved.to_string_lossy();
                            crate::shell::show_file_in_folder(&saved_str, false)
                        }),
                    "reveal-captured-image" => selection
                        .as_ref()
                        .and_then(|selection| selection.items.first())
                        .map(|(_, path)| path.as_str())
                        .is_some_and(|path| crate::shell::show_file_in_folder(path, false)),
                    "open-explorer-terminal" | "open-explorer-cmd" | "open-explorer-powershell" => {
                        let folder = selection
                            .as_ref()
                            .and_then(|selection| selection.items.first())
                            .map(|(_, path)| path.as_str())
                            .unwrap_or_default();
                        if folder.is_empty() {
                            false
                        } else {
                            match feature.as_str() {
                                "open-explorer-terminal" => crate::shell::open_terminal(folder),
                                "open-explorer-cmd" => crate::shell::open_cmd(folder),
                                "open-explorer-powershell" => crate::shell::open_powershell(folder),
                                _ => false,
                            }
                        }
                    }
                    _ => false,
                };
                if opened {
                    self.hide();
                } else if let Some(panel) = self.panel.borrow().as_ref() {
                    panel.ui.set_status_is_error(true);
                    panel.ui.set_status_text("无法打开所选内容。".into());
                }
            } else if plugin == "webtools.translation" && feature == "translate-text" {
                let selected_text = selection
                    .as_ref()
                    .filter(|selection| {
                        selection.kind == webtools_ipc::projection::ContextKind::Text
                    })
                    .and_then(|selection| selection.text.clone());
                self.cancel_panel_result();
                let command = selected_text.map_or_else(
                    || HostCommand::invoke(plugin, feature, selection),
                    |text| HostCommand::translation(text, "super-panel"),
                );
                self.open_manager_target(command);
            } else if let Some(selection) = selection {
                let command_feature = self.is_command_feature(&plugin, &feature);
                if selection.kind == webtools_ipc::projection::ContextKind::Text && command_feature {
                    let request_id = webtools_ipc::new_request_id();
                    self.cancel_panel_result();
                    self.panel_result.replace(Some(PanelResultBinding {
                        request_id: request_id.clone(),
                        plugin: plugin.clone(),
                        feature: feature.clone(),
                        cancellable: true,
                    }));
                    self.command(HostCommand::invoke_with_request_id(
                        plugin,
                        feature,
                        Some(selection),
                        request_id,
                    ));
                } else {
                    let command = HostCommand::invoke(plugin, feature, Some(selection));
                    if command_feature {
                        self.command(command);
                    } else {
                        self.open_manager_target(command);
                    }
                }
            } else {
                let command_feature = self.is_command_feature(&plugin, &feature);
                let command = HostCommand::invoke(plugin, feature, None);
                if command_feature {
                    self.command(command);
                } else {
                    self.open_manager_target(command);
                }
            }
        }
    }
    fn escape(&self) {
        let consent_visible = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.ui.get_consent_visible());
        if consent_visible {
            if let Some(confirmation) = self
                .panel
                .borrow_mut()
                .as_mut()
                .and_then(PanelController::take_confirmation)
            {
                self.send_ai_consent_decision(confirmation, false);
            }
            return;
        }
        let result_visible = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.ui.get_result_visible());
        if result_visible {
            if let Some(panel) = self.panel.borrow().as_ref() {
                panel.close_result();
            }
            self.cancel_panel_result();
            return;
        }
        let chooser_visible = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| panel.ui.get_chooser_visible());
        if chooser_visible {
            if let Some(panel) = self.panel.borrow().as_ref() {
                panel.ui.set_chooser_visible(false);
            }
            return;
        }
        self.hide();
    }
    fn event(&self, event: AppEvent) {
        if self.quitting.get() && !matches!(event, AppEvent::Quit) {
            return;
        }
        match event {
            AppEvent::ShowLauncher => {
                self.show_launcher();
            }
            AppEvent::ToggleLauncher => self.toggle_launcher_or_temporary_window(),
            AppEvent::TogglePanel => self.capture_with_source(false),
            AppEvent::InvokePluginFeature { plugin_id, feature_id, auto_copy } => {
                let foreground = visual::current_foreground();
                self.capture_external_target(foreground);
                if auto_copy {
                    let events = self.events.clone();
                    self.workers.borrow_mut().push(std::thread::spawn(move || {
                        let current = || visual::current_foreground() == foreground;
                        let shell = if current() { crate::shell_context::capture_from(windows::Win32::Foundation::HWND(foreground as *mut _)) } else { None };
                        let (text, captured_image, files_ctx) = if shell.is_none() && current() {
                            match visual::capture_selection_payload_while(current) {
                                Some(visual::CapturedSelection::Text(text)) => (text, None, None),
                                Some(visual::CapturedSelection::Image(image)) => (String::new(), Some(image), None),
                                Some(visual::CapturedSelection::Files(paths)) => (
                                    String::new(),
                                    None,
                                    Some(ShellContext {
                                        kind: crate::shell_context::ShellKind::Files,
                                        folder_path: String::new(),
                                        folder_name: String::new(),
                                        items: paths,
                                    }),
                                ),
                                None => (String::new(), None, None),
                            }
                        } else {
                            (String::new(), None, None)
                        };
                        let selection = if current() {
                            crate::panel_model::selection_for(
                                &shell.or(files_ctx),
                                &text,
                                captured_image.as_ref(),
                            )
                        } else {
                            None
                        };
                        pump::activate(&events, AppEvent::PluginFeatureCaptured { plugin_id, feature_id, selection });
                    }));
                } else {
                    pump::activate(&self.events, AppEvent::PluginFeatureCaptured { plugin_id, feature_id, selection: None });
                }
            }
            AppEvent::PluginFeatureCaptured { plugin_id, feature_id, selection } => {
                let command = HostCommand::invoke_hotkey(plugin_id.clone(), feature_id.clone(), selection);
                if self.is_command_feature(&plugin_id, &feature_id) {
                    self.command(command);
                } else {
                    self.open_manager_target(command);
                }
            }
            AppEvent::MousePanel(version) => {
                if version == native_input::panel_version() {
                    self.capture_with_source(true);
                }
            }
            AppEvent::TrayPanel => {
                if self.panel_settings.borrow().enabled() {
                    self.capture_with_source(false);
                } else {
                    self.command(HostCommand::open_page("settings"));
                }
            }
            AppEvent::TraySettings => self.open_manager_page("settings"),
            AppEvent::AppCatalogReady => {
                let query = self.launcher.get_query();
                if !query.is_empty() && !self.launcher.get_file_search_mode() {
                    self.query_preserving_selection(&query);
                }
            }
            AppEvent::Dismiss => {
                if self.pending_handoff.borrow().is_some() {
                    self.hide_preserving_manager_session();
                } else {
                    self.hide();
                }
            }
            AppEvent::Escape => self.escape(),
            AppEvent::Quit => {
                self.quitting.set(true);
                self.hide();
                crate::file_search::shutdown();
                let _ = slint::quit_event_loop();
            }
            AppEvent::Captured {
                generation,
                text,
                context,
                captured_image,
                window_info,
                foreground,
                anchor,
            } => self.present(
                generation,
                text,
                context,
                captured_image,
                window_info,
                foreground,
                anchor,
            ),
            AppEvent::CaptureAborted(generation) => {
                let cancelled = self.state.borrow_mut().cancel(generation);
                if cancelled {
                    self.hide();
                }
            }
            AppEvent::PanelHover {
                index,
                board,
                active,
            } => {
                let needs_electron = active
                    && self
                        .panel
                        .borrow()
                        .as_ref()
                        .is_some_and(|panel| panel.should_allow_hover_prewarm(index, board));
                self.schedule_hover_prewarm(needs_electron);
            }
            AppEvent::PanelPrewarmNow { index, board } => {
                if self
                    .panel
                    .borrow()
                    .as_ref()
                    .is_some_and(|panel| panel.should_allow_hover_prewarm(index, board))
                {
                    self.cancel_hover_prewarm();
                    self.prewarm_manager_if_needed();
                }
            }
            AppEvent::TogglePanelExplorerBoard => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(panel) = self.panel.borrow_mut().as_mut() {
                    panel.toggle_explorer_board(&self.rows.borrow());
                }
            }
            AppEvent::HoverPrewarmDue(generation) => {
                if self.hover_prewarm_generation.get() == generation
                    && self.state.borrow().active != Surface::Hidden
                {
                    self.prewarm_manager_if_needed();
                }
            }
            AppEvent::Action(i) => self.invoke_panel_action(i, false),
            AppEvent::Board(i) => self.invoke_panel_action(i, true),
            AppEvent::Page(delta) => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(p) = self.panel.borrow_mut().as_mut() {
                    p.page(delta, &self.rows.borrow());
                }
            }
            AppEvent::BoardContextAction(index, action) => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(panel) = self.panel.borrow_mut().as_mut() {
                    panel.board_context_action(index, action, &self.rows.borrow());
                }
            }
            AppEvent::BoardReorder(from, to) => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(panel) = self.panel.borrow_mut().as_mut() {
                    panel.reorder_board(from, to, &self.rows.borrow());
                }
            }
            AppEvent::Add => {
                self.cancel_hover_prewarm();
                self.cancel_pending_capture_after_interaction();
                if let Some(p) = self.panel.borrow_mut().as_mut() {
                    p.add(&self.rows.borrow());
                }
            }
            AppEvent::Pin(i) => {
                self.cancel_pending_capture_after_interaction();
                if let Some(p) = self.panel.borrow_mut().as_mut() {
                    p.pin(i, &self.rows.borrow());
                }
            }
            AppEvent::CloseResult => {
                if let Some(p) = self.panel.borrow().as_ref() {
                    p.close_result();
                }
                self.cancel_panel_result();
            }
            AppEvent::CopyResult => {
                if let Some(panel) = self.panel.borrow().as_ref() {
                    let body = panel.ui.get_result_body();
                    if !body.is_empty() && crate::clipboard::set_text(body.as_str()) {
                        panel.ui.set_result_copied(true);
                    }
                }
            }
            AppEvent::CancelPreview => {
                self.cancel_panel_result();
                if let Some(panel) = self.panel.borrow().as_ref() {
                    panel.ui.set_result_cancel_visible(false);
                    panel.ui.set_result_error(false);
                    panel.ui.set_result_cancelled(true);
                    panel.ui.set_result_visible(true);
                }
            }
            AppEvent::RetryPreview => {
                let text = self.last_preview_text.borrow().clone();
                if !text.is_empty() {
                    self.start_translation_preview(&text);
                }
            }
            AppEvent::AIConsentDecision(approved) => {
                let confirmation = self
                    .panel
                    .borrow_mut()
                    .as_mut()
                    .and_then(PanelController::take_confirmation);
                if let Some(confirmation) = confirmation {
                    self.send_ai_consent_decision(confirmation, approved);
                    if let Some(panel) = self.panel.borrow().as_ref() {
                        panel.ui.set_status_text(
                            if approved {
                                "正在执行…"
                            } else {
                                "已取消发送。"
                            }
                            .into(),
                        );
                    }
                }
            }
            AppEvent::SystemThemeChanged => {
                if self.settings.borrow()["theme"] == "system" {
                    self.apply_theme();
                }
            }
            AppEvent::FileSearchComplete { generation, result } => {
                if self.search_generation.load(Ordering::SeqCst) != generation
                    || self.state.borrow().active != Surface::Launcher
                {
                    return;
                }
                match result {
                    Ok(output) => {
                        let hit_count = output.hits.len();
                        *self.file_hits.borrow_mut() = output.hits;
                        *self.file_icon_pixels.borrow_mut() =
                            std::iter::repeat_with(|| None).take(hit_count).collect();
                        self.launcher
                            .set_file_engine_source(output.engine_source.into());
                        self.present_file_hits();
                    }
                    Err(error) => {
                        self.file_hits.borrow_mut().clear();
                        self.file_icon_pixels.borrow_mut().clear();
                        self.targets.borrow_mut().clear();
                        self.launcher.set_file_category_counts(ModelRc::new(VecModel::from(
                            vec![0; crate::file_search::FileCategory::ALL.len()],
                        )));
                        self.launcher
                            .set_rows(ModelRc::new(VecModel::from(Vec::<crate::VisualRow>::new())));
                        self.launcher.set_status_is_error(true);
                        self.launcher.set_file_retry_visible(true);
                        self.launcher.set_file_settings_visible(true);
                        self.launcher.set_file_engine_source("Everything · 启动失败".into());
                        self.launcher.set_status(error.into());
                    }
                }
            }
            AppEvent::FileSearchIconsComplete {
                generation,
                icon_pixels,
            } => {
                if self.search_generation.load(Ordering::SeqCst) != generation
                    || self.state.borrow().active != Surface::Launcher
                {
                    return;
                }
                let mut current = self.file_icon_pixels.borrow_mut();
                for (slot, icon) in current.iter_mut().zip(icon_pixels) {
                    *slot = icon;
                }
                drop(current);
                self.present_file_hits();
            }
            AppEvent::FileSearchStatus { generation, status } => {
                if self.search_generation.load(Ordering::SeqCst) == generation
                    && self.state.borrow().active == Surface::Launcher
                {
                    self.launcher.set_status(status.into());
                }
            }
        }
    }
    fn pump(&self) {
        pump::exclusive(|| self.drain_events());
    }
    fn drain_events(&self) {
        while let Ok(event) = self.receiver.try_recv() {
            self.event(event);
            if self.quitting.get() { return; }
        }
        if let Some(events) = self.host_events.borrow().as_ref() {
            while let Ok(event) = events.try_recv() {
                if let Some(notice) = manager_connection_notice(&event) {
                    self.launcher.set_connection_status(notice.into());
                }
                match event {
                    HostEvent::Settings {
                        phase,
                        change,
                        reply,
                    } => {
                        let _ = reply.send(self.update_native_settings(phase, &change));
                    }
                    HostEvent::PanelSettings { operation, reply } => {
                        let _ = reply.send(self.update_panel_settings(operation));
                    }
                    HostEvent::SurfaceRequest { request, reply } => {
                        match request {
                            webtools_ipc::session::SurfaceRequest::ShowEmptyLauncher => {
                                self.show_launcher_with_ack(Some(reply));
                            }
                            webtools_ipc::session::SurfaceRequest::FocusLauncher => {
                                let _ = reply.send(self.refocus_launcher_after_handoff());
                            }
                            webtools_ipc::session::SurfaceRequest::PasteText { text } => {
                                let target = self.external.get();
                                // Keep Slint's message loop running while Windows
                                // transfers activation and keyboard focus.
                                self.workers.borrow_mut().push(std::thread::spawn(move || {
                                    let _ = reply.send(target.paste_text(&text));
                                }));
                            }
                            webtools_ipc::session::SurfaceRequest::PasteClipboard => {
                                let target = self.external.get();
                                self.workers.borrow_mut().push(std::thread::spawn(move || {
                                    let _ = reply.send(target.paste_current_clipboard());
                                }));
                            }
                            webtools_ipc::session::SurfaceRequest::PasteUnified {
                                payload,
                                fire_and_forget,
                            } => {
                                let target = self.external.get();
                                if fire_and_forget {
                                    let valid = target.is_valid();
                                    let _ = reply.send(valid);
                                    if valid {
                                        self.workers.borrow_mut().push(std::thread::spawn(move || {
                                            let pasted = match payload {
                                                webtools_ipc::session::PastePayload::Text(text) => {
                                                    target.paste_text(&text)
                                                }
                                                webtools_ipc::session::PastePayload::Files(paths) => {
                                                    target.paste_files(&paths)
                                                }
                                                webtools_ipc::session::PastePayload::Clipboard => {
                                                    target.paste_current_clipboard()
                                                }
                                            };
                                            if !pasted {
                                                eprintln!(
                                                    "[paste] warning: fire-and-forget paste failed for target hwnd={}",
                                                    target.window
                                                );
                                            }
                                        }));
                                    }
                                } else {
                                    self.workers.borrow_mut().push(std::thread::spawn(move || {
                                        let pasted = match payload {
                                            webtools_ipc::session::PastePayload::Text(text) => {
                                                target.paste_text(&text)
                                            }
                                            webtools_ipc::session::PastePayload::Files(paths) => {
                                                target.paste_files(&paths)
                                            }
                                            webtools_ipc::session::PastePayload::Clipboard => {
                                                target.paste_current_clipboard()
                                            }
                                        };
                                        let _ = reply.send(pasted);
                                    }));
                                }
                            }
                            webtools_ipc::session::SurfaceRequest::WindowPresented {
                                request_id,
                                window_handle,
                                process_id,
                            } => {
                                let result = self.complete_window_handoff(&request_id, window_handle, process_id);
                                let _ = reply.send(result);
                            }
                        }
                    }
                    HostEvent::TemporaryWindowToggleHandled(handled) => {
                        self.focus_request_pending.set(false);
                        let origin = self.pending_launcher_origin.take();
                        let show_launcher = !handled
                            && self.state.borrow().active == Surface::Hidden
                            && !self.state.borrow().is_pending();
                        if show_launcher {
                            self.show_launcher_from_origin(None, origin);
                        }
                    }
                    HostEvent::Features(rows) => {
                        *self.rows.borrow_mut() = rows;
                        if let Some(panel) = self.panel.borrow_mut().as_mut() {
                            panel.refresh(&self.rows.borrow());
                        }
                        self.refresh_shortcuts();
                        let query = self.launcher.get_query().to_string();
                        if !query.is_empty() && !self.launcher.get_file_search_mode() {
                            self.query_preserving_selection(&query);
                        }
                    }
                    HostEvent::FeatureLaunched { plugin, feature } => {
                        let rows = self.rows.borrow();
                        if let Some(row) = rows.iter().find(|row| {
                            row.plugin_id == plugin && row.feature_id == feature
                        }) {
                            self.record_recent(row.recent_key());
                        } else if plugin == "webtools.translation" && feature == "translate-text" {
                            self.record_recent("webtools.translation/translate-text/翻译".into());
                        }
                    }
                    HostEvent::Websites(websites) => {
                        self.settings.borrow_mut()["websites"] = websites;
                        self.refresh_shortcuts();
                        let query = self.launcher.get_query().to_string();
                        if !query.is_empty() && !self.launcher.get_file_search_mode() {
                            self.query_preserving_selection(&query);
                        }
                    }
                    HostEvent::Result {
                        request_id,
                        plugin,
                        feature,
                        text,
                    } => {
                        let mut binding = self.panel_result.borrow_mut();
                        if let Some(current) = binding.as_mut().filter(|current| {
                            current.request_id == request_id
                                && current.plugin == plugin
                                && current.feature == feature
                        }) {
                            current.cancellable = false;
                            if let Some(panel) = self.panel.borrow_mut().as_mut() {
                                panel.clear_confirmation();
                                panel.ui.set_result_error(false);
                                panel.ui.set_result_cancelled(false);
                                panel.ui.set_result_copied(false);
                                panel.ui.set_result_source(
                                    if plugin == "webtools.translation"
                                        && feature == "translate-text"
                                    {
                                        "自动翻译 · 预览结果".into()
                                    } else {
                                        format!("{plugin} · {feature}").into()
                                    },
                                );
                                panel.ui.set_result_body(text.into());
                                panel.ui.set_result_cancel_visible(false);
                                panel.ui.set_result_visible(true);
                            }
                        }
                    }
                    HostEvent::AIConfirmation(confirmation) => {
                        let current = self.panel_result.borrow().as_ref().is_some_and(|binding| {
                            binding.request_id == confirmation.request_id
                                && binding.plugin == confirmation.plugin_id
                                && binding.feature == confirmation.feature_id
                        });
                        if current {
                            if let Some(panel) = self.panel.borrow_mut().as_mut() {
                                panel.show_confirmation(confirmation);
                            }
                        } else {
                            self.send_ai_consent_decision(confirmation, false);
                        }
                    }
                    HostEvent::SessionEnded(id) => {
                        if self.active_session.borrow().as_deref() == Some(id.as_str()) {
                            self.active_session.borrow_mut().take();
                        }
                        let abandoned = self
                            .pending_handoff
                            .borrow()
                            .as_ref()
                            .filter(|pending| pending.session_id == id)
                            .cloned();
                        if let Some(pending) = abandoned {
                            self.pending_handoff.borrow_mut().take();
                            if pending.source == Surface::Launcher {
                                self.launcher.set_plugin_loading(false);
                            }
                            if self.state.borrow().active == pending.source {
                                match pending.source {
                                    Surface::Launcher => {
                                        self.launcher.set_status_is_error(true);
                                        self.launcher.set_status("窗口未能打开，请重试。".into());
                                    }
                                    Surface::Panel => {
                                        if let Some(panel) = self.panel.borrow().as_ref() {
                                            panel.ui.set_status_is_error(true);
                                            panel
                                                .ui
                                                .set_status_text("窗口未能打开，请重试。".into());
                                        }
                                    }
                                    Surface::Hidden => {}
                                }
                            }
                        }
                    }
                    HostEvent::PreviewFinished {
                        request_id,
                        status,
                        reason,
                    } => {
                        if matches!(status.as_str(), "failed" | "rejected" | "cancelled") {
                            let mut binding = self.panel_result.borrow_mut();
                            if let Some(current) = binding
                                .as_mut()
                                .filter(|current| current.request_id == request_id)
                            {
                                current.cancellable = false;
                                if let Some(panel) = self.panel.borrow().as_ref() {
                                    panel.ui.set_result_cancel_visible(false);
                                    if status == "cancelled" {
                                        panel.ui.set_result_error(false);
                                        panel.ui.set_result_cancelled(true);
                                    } else {
                                        panel.ui.set_result_cancelled(false);
                                        panel.ui.set_result_error(true);
                                        panel.ui.set_result_body(format!("翻译预览未完成（{reason}），可打开翻译页面查看服务状态。").into());
                                    }
                                }
                            }
                        }
                    }
                    HostEvent::Reconnecting { attempt } => {
                        eprintln!("app: Manager reconnect attempt={attempt}");
                        self.fallback_pending_focus_to_launcher();
                    }
                    HostEvent::Connected => {
                        eprintln!("app: Manager connection established");
                    }
                    HostEvent::Disconnected(reason) => {
                        eprintln!("app: Manager disconnected {reason}");
                        self.fallback_pending_focus_to_launcher();
                        if matches!(
                            reason.as_str(),
                            "manager did not start" | "reconnect attempts exhausted"
                        ) {
                            self.end_manager_session();
                            if let Some(pending) = self.pending_handoff.borrow_mut().take() {
                                if pending.source == Surface::Launcher {
                                    self.launcher.set_plugin_loading(false);
                                }
                                if self.state.borrow().active == pending.source {
                                    match pending.source {
                                        Surface::Launcher => {
                                            self.launcher.set_status_is_error(true);
                                            self.launcher
                                                .set_status("窗口未能打开，请重试。".into());
                                        }
                                        Surface::Panel => {
                                            if let Some(panel) = self.panel.borrow().as_ref() {
                                                panel.ui.set_status_is_error(true);
                                                panel.ui.set_status_text(
                                                    "窗口未能打开，请重试。".into(),
                                                );
                                            }
                                        }
                                        Surface::Hidden => {}
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    fn maintain_surfaces(&self) {
        let panel_closed = self
            .panel
            .borrow()
            .as_ref()
            .is_some_and(|panel| !panel.ui.window().is_visible());
        if panel_closed {
            self.hide();
        }
        let mut workers = self.workers.borrow_mut();
        let mut index = 0;
        while index < workers.len() {
            if workers[index].is_finished() {
                let _ = workers.swap_remove(index).join();
            } else {
                index += 1;
            }
        }
    }
}

fn retry_launcher_focus(
    launcher: slint::Weak<Baseline>,
    handoff_pending: Rc<Cell<bool>>,
    attempts_left: u8,
) {
    slint::Timer::single_shot(Duration::from_millis(20), move || {
        let Some(launcher) = launcher.upgrade() else {
            handoff_pending.set(false);
            return;
        };
        if !launcher.window().is_visible() {
            if attempts_left > 1 {
                retry_launcher_focus(
                    launcher.as_weak(),
                    handoff_pending.clone(),
                    attempts_left - 1,
                );
            } else {
                handoff_pending.set(false);
            }
            return;
        }

        visual::place_launcher_now();
        let hwnd = crate::window_by_title("WebTools Launcher");
        let active = visual::focus_launcher_window(hwnd);
        if active {
            launcher.invoke_focus_input();
            handoff_pending.set(false);
            return;
        }

        if attempts_left > 1 {
            retry_launcher_focus(
                launcher.as_weak(),
                handoff_pending.clone(),
                attempts_left - 1,
            );
        } else {
            handoff_pending.set(false);
        }
    });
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
    let app = Rc::new(NativeApp {
        launcher,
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
    let tray = crate::tray::install(events.clone());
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
