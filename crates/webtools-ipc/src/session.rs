//! Native-side session: answers the manager's handshake exactly as the WPF host
//! does, so a Rust shell can drive the real Electron manager unmodified.

use crate::{Ack, Connection, Envelope, Result};
use std::time::{Duration, Instant};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};


mod dispatch;
mod requests;
mod shutdown;

use dispatch::has_exact_fields;

/// The capability strings the manager accepts in its hello whitelist.
pub const SUPPORTED_FEATURES: &[&str] = &[
    crate::quick_result::CAPABILITY,
    "feature-projection-v2",
    "electron-host-lifecycle-v1",
    "launcher-feature-surfaces-v1",
    "super-panel-context-v1",
    "super-panel-settings-v2",
];

/// Post-hello 扩展能力清单（避免修改旧版 hello 严格白名单导致老宿主握手失败）。
pub const PLUGIN_HOST_CAPABILITIES: &[&str] = &[
    "plugin-paste-v1",
    "plugin-clipboard-files-v1",
    "plugin-clipboard-history-v1",
    "active-window-context-v1",
    "plugin-input-sim-v1",
    "plugin-screen-pixel-v1",
    "feature-invoke-interactive-defer-v1",
    "feature-invoke-interactive-defer-v2",
];

pub const FEATURE_INVOKE_DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const FEATURE_INVOKE_HARD_WALL_TIMEOUT: Duration = Duration::from_secs(210);

pub(super) struct PendingFeatureInvoke {
    pub wire_request_id: String,
    pub business_request_id: String,
    pub started_at: Instant,
    pub deadline: Instant,
    pub deferred: bool,
}

#[derive(Debug, Clone)]
pub enum BeginFeatureInvokeOutcome {
    Immediate(Ack),
    Pending {
        wire_request_id: String,
        business_request_id: String,
    },
}

#[derive(Debug, Clone)]
pub struct CompletedFeatureInvoke {
    pub wire_request_id: String,
    pub business_request_id: String,
    pub outcome: std::result::Result<Ack, String>,
}

#[derive(Debug, Clone, Default)]
pub struct HelloInfo {
    pub process_id: u32,
    pub manager_version: String,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PastePayload {
    Text(String),
    Files(Vec<String>),
    Clipboard,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceRequest {
    ShowEmptyLauncher,
    FocusLauncher,
    PasteText { text: String },
    PasteClipboard,
    PasteUnified {
        payload: PastePayload,
        fire_and_forget: bool,
    },
    WindowPresented {
        request_id: String,
        window_handle: u64,
        process_id: u32,
    },
}

pub type SurfaceRequestHandler = Box<dyn FnMut(SurfaceRequest) -> bool + Send>;
/// 原生剪贴板文件读写回调：`None` 表示读取文件路径列表，`Some(paths)` 表示写入文件路径列表。
pub type ClipboardFilesHandler =
    Box<dyn FnMut(Option<Vec<String>>) -> std::result::Result<Vec<String>, String> + Send>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardHistoryRequest {
    SetSubscribed(bool),
    Query {
        since_seq: Option<u64>,
        limit: usize,
        types: Option<Vec<String>>,
    },
    ResolveImageFile {
        seq: u64,
    },
}

/// 原生剪贴板历史服务回调（订阅开关、分页增量查询、按 seq 解析安全图片文件名）。
pub type ClipboardHistoryHandler =
    Box<dyn FnMut(ClipboardHistoryRequest) -> std::result::Result<serde_json::Value, String> + Send>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputSimRequest {
    KeyboardTap { key: String, modifiers: Vec<String> },
    TypeText { text: String },
    MouseMove { x: i32, y: i32 },
    MouseClick { button: String, double: bool },
    GetCursorPoint,
}

/// 原生键鼠模拟回调：错误元组为 (error_code, message)，支持 UNSUPPORTED_COMBINATION / LIMIT_EXCEEDED / INPUT_ERROR。
pub type InputSimHandler =
    Box<dyn FnMut(InputSimRequest) -> std::result::Result<serde_json::Value, (String, String)> + Send>;

/// 原生原子像素取色回调：输入 (x, y)，返回 `{ hex, r, g, b, x, y }`。
pub type ScreenPixelHandler =
    Box<dyn FnMut(i32, i32) -> std::result::Result<serde_json::Value, String> + Send>;

pub type McpHandler = Box<dyn FnMut(&str, &serde_json::Value) -> std::result::Result<serde_json::Value, String> + Send>;
pub type McpPump = Box<dyn FnMut(&mut HostSession) -> Result<()> + Send>;
struct PendingMcp { request: crate::mcp::McpCallRequest, phase: u8 }

pub struct HostSession {
    connection: Connection,
    pub hello: Option<HelloInfo>,
    /// A queued open-page may arrive after process creation. This hint only
    /// permits preparing a hidden renderer. It does not authorize navigation.
    pub prepare_manager_window: bool,
    /// Electron sends this only after initializing its business services and
    /// synchronizing native ownership. A connected pipe alone is not ready.
    pub host_ready: bool,
    pub renderer_ready: bool,
    pub closing: bool,
    /// 记录本会话是否已收到并应答对端发来的 `electron-host-closing` 退出握手请求。
    pub closing_acknowledged: bool,
    /// 普通 `dispatch()` 首次收到 `electron-host-closing` 时回复 ACK 的独立有界写入预算
    /// （与 `pump(Duration::ZERO)` 的读取轮询切片分离，默认复用 `DEFAULT_SHUTDOWN_ACK_TIMEOUT`）。
    closing_reply_timeout: Duration,
    ownership: HostOwnership,
    session_id: String,
    results: Vec<crate::quick_result::QuickResult>,
    confirmations: Vec<crate::quick_result::AIConfirmation>,
    pending_confirmations: BTreeMap<String, crate::quick_result::AIConfirmation>,
    pending_quick_invokes: BTreeMap<String, String>,
    completed_quick_invokes: Vec<(String, Ack)>,
    projection: Option<crate::projection::Projection>,
    quick_result_negotiated: bool,
    state: std::sync::Arc<std::sync::Mutex<crate::state::LauncherStateStore>>,
    settings_handler: Option<crate::settings::SettingsHandler>,
    panel_handler: Option<crate::super_panel::PanelHandler>,
    surface_request_handler: Option<SurfaceRequestHandler>,
    clipboard_files_handler: Option<ClipboardFilesHandler>,
    clipboard_history_handler: Option<ClipboardHistoryHandler>,
    input_sim_handler: Option<InputSimHandler>,
    screen_pixel_handler: Option<ScreenPixelHandler>,
    active_window_negotiated: bool,
    interactive_invoke_defer_negotiated: bool,
    interactive_invoke_defer_v2_negotiated: bool,
    pending_feature_invokes: BTreeMap<String, PendingFeatureInvoke>,
    completed_feature_invokes: Vec<CompletedFeatureInvoke>,
    next_active_window: Option<serde_json::Value>,
    scheduled_tasks: Option<Arc<Mutex<crate::scheduled_tasks::ScheduledTasks>>>,
    mcp_handler: Option<McpHandler>,
    mcp_negotiated: bool,
    pending_mcp: BTreeMap<String, PendingMcp>,
    completed_mcp: Vec<crate::mcp::McpCallReply>,
    mcp_pump: Option<McpPump>,
}

#[derive(Default)]
struct OwnershipState {
    revision: u64,
    sessions: BTreeSet<String>,
    requests: BTreeMap<String, String>,
}

/// The native shell's live ownership snapshot, shared with the pipe session.
/// Session and request changes are reflected in the next Manager handshake or sync.
#[derive(Clone, Default)]
pub struct HostOwnership(Arc<Mutex<OwnershipState>>);

impl HostOwnership {
    pub fn begin_session(&self, id: &str) {
        let mut state = self.0.lock().unwrap();
        if state.sessions.insert(id.to_owned()) {
            state.revision += 1;
        }
    }

    pub fn end_session(&self, id: &str) {
        let mut state = self.0.lock().unwrap();
        if state.sessions.remove(id) {
            state.revision += 1;
        }
    }

    pub fn has_owners(&self) -> bool {
        let state = self.0.lock().unwrap();
        !state.sessions.is_empty() || !state.requests.is_empty()
    }

    fn acquire(&self, id: &str) {
        let mut state = self.0.lock().unwrap();
        if !state.requests.contains_key(id) {
            state.requests.insert(id.to_owned(), "queued".into());
            state.revision += 1;
        }
    }

    fn delivered(&self, id: &str) {
        let mut state = self.0.lock().unwrap();
        if let Some(current) = state.requests.get_mut(id) {
            if current != "delivered" {
                *current = "delivered".into();
                state.revision += 1;
            }
        }
    }

    fn complete(&self, id: &str) {
        let mut state = self.0.lock().unwrap();
        if state.requests.remove(id).is_some() {
            state.revision += 1;
        }
    }

    fn snapshot(&self) -> serde_json::Value {
        let state = self.0.lock().unwrap();
        let sessions: Vec<_> = state.sessions.iter().cloned().collect();
        let requests: Vec<_> = state.requests.iter().map(|(request_id, status)| {
            serde_json::json!({ "requestId": request_id, "state": status })
        }).collect();
        serde_json::json!({ "revision": state.revision, "sessionIds": sessions, "requests": requests })
    }

    fn revision(&self) -> u64 {
        self.0.lock().unwrap().revision
    }
}

/// WPF launcher defaults, retained for callers that use an in-memory session.
pub use crate::state::default_launcher_state;


impl HostSession {
    pub fn new(connection: Connection) -> Self {
        Self::with_state_store(connection, crate::state::LauncherStateStore::memory())
    }

    pub fn with_state_store(
        connection: Connection,
        state: crate::state::LauncherStateStore,
    ) -> Self {
        let ownership = HostOwnership::default();
        ownership.begin_session(&crate::new_request_id());
        Self::with_ownership(connection, state, ownership)
    }

    pub fn with_ownership(
        connection: Connection,
        state: crate::state::LauncherStateStore,
        ownership: HostOwnership,
    ) -> Self {
        Self::with_shared_state(
            connection,
            std::sync::Arc::new(std::sync::Mutex::new(state)),
            ownership,
        )
    }

    pub fn with_shared_state(
        connection: Connection,
        state: std::sync::Arc<std::sync::Mutex<crate::state::LauncherStateStore>>,
        ownership: HostOwnership,
    ) -> Self {
        Self {
            connection,
            hello: None,
            prepare_manager_window: false,
            host_ready: false,
            renderer_ready: false,
            closing: false,
            closing_acknowledged: false,
            closing_reply_timeout: crate::host::DEFAULT_SHUTDOWN_ACK_TIMEOUT,
            ownership,
            session_id: crate::new_request_id(),
            results: Vec::new(),
            confirmations: Vec::new(),
            pending_confirmations: BTreeMap::new(),
            pending_quick_invokes: BTreeMap::new(),
            completed_quick_invokes: Vec::new(),
            projection: None,
            quick_result_negotiated: false,
            state,
            settings_handler: None,
            scheduled_tasks: None,
            mcp_handler: None,
            mcp_negotiated: false,
            pending_mcp: BTreeMap::new(),
            completed_mcp: Vec::new(),
            mcp_pump: None,
            panel_handler: None,
            surface_request_handler: None,
            clipboard_files_handler: None,
            clipboard_history_handler: None,
            input_sim_handler: None,
            screen_pixel_handler: None,
            active_window_negotiated: false,
            interactive_invoke_defer_negotiated: false,
            interactive_invoke_defer_v2_negotiated: false,
            pending_feature_invokes: BTreeMap::new(),
            completed_feature_invokes: Vec::new(),
            next_active_window: None,
        }
    }

    pub fn connection(&mut self) -> &mut Connection {
        &mut self.connection
    }

    /// 调整普通路径首次回复 `electron-host-closing` ACK 的独立有界写入预算（主要用于受控测试）。
    pub fn set_closing_reply_timeout(&mut self, timeout: Duration) {
        self.closing_reply_timeout = timeout;
    }

    pub fn set_settings_handler(&mut self, handler: crate::settings::SettingsHandler) {
        self.settings_handler = Some(handler);
    }

    pub fn set_scheduled_tasks(&mut self, tasks: Arc<Mutex<crate::scheduled_tasks::ScheduledTasks>>) {
        self.scheduled_tasks = Some(tasks);
    }
    pub fn set_panel_handler(&mut self, handler: crate::super_panel::PanelHandler) {
        self.panel_handler = Some(handler);
    }

    pub fn set_mcp_handler(&mut self, handler: McpHandler) { self.mcp_handler = Some(handler); }
    pub fn set_mcp_pump(&mut self, pump: McpPump) { self.mcp_pump = Some(pump); }

    pub fn set_surface_request_handler(&mut self, handler: SurfaceRequestHandler) {
        self.surface_request_handler = Some(handler);
    }

    pub fn set_clipboard_files_handler(&mut self, handler: ClipboardFilesHandler) {
        self.clipboard_files_handler = Some(handler);
    }

    pub fn set_clipboard_history_handler(&mut self, handler: ClipboardHistoryHandler) {
        self.clipboard_history_handler = Some(handler);
    }

    pub fn set_input_sim_handler(&mut self, handler: InputSimHandler) {
        self.input_sim_handler = Some(handler);
    }

    pub fn set_screen_pixel_handler(&mut self, handler: ScreenPixelHandler) {
        self.screen_pixel_handler = Some(handler);
    }
}

impl Drop for HostSession {
    fn drop(&mut self) {
        for pending in self.pending_mcp.values() { self.ownership.complete(&pending.request.call_id); }
        for request_id in self.pending_quick_invokes.values() {
            self.ownership.complete(request_id);
        }
        for pending in self.pending_feature_invokes.values() {
            self.ownership.complete(&pending.business_request_id);
        }
    }
}
