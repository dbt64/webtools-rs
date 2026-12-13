//! Native-side session: answers the manager's handshake exactly as the WPF host
//! does, so a Rust shell can drive the real Electron manager unmodified.

use crate::{Ack, Connection, Envelope, Result};
use std::time::{Duration, Instant};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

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
];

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
    /// The latest projection the manager published. Every row already carries the
    /// contexts its plugin allows, so the panel filters from this, never from a
    /// local idea of what a feature does.
    pub fn projection(&self) -> Option<&crate::projection::Projection> {
        self.projection.as_ref()
    }

    /// Replaces the projection; used by tests and by the host when it restores a
    /// cached snapshot before the manager republishes.
    pub fn set_projection(&mut self, projection: crate::projection::Projection) {
        self.projection = Some(projection);
    }

    /// Drains the quick results the manager published since the last call.
    pub fn take_results(&mut self) -> Vec<crate::quick_result::QuickResult> {
        std::mem::take(&mut self.results)
    }

    pub fn take_confirmations(&mut self) -> Vec<crate::quick_result::AIConfirmation> {
        std::mem::take(&mut self.confirmations)
    }

    /// Sends the user's one-shot decision for a Manager confirmation.
    pub fn decide_ai_confirmation(
        &mut self,
        confirmation: &crate::quick_result::AIConfirmation,
        approved: bool,
    ) -> Result<Ack> {
        let Some(pending) = self.pending_confirmations.remove(&confirmation.consent_id) else {
            return Ok(Ack {
                reply_to_id: String::new(),
                reply_to_type: "feature-ai-decision-v1".into(),
                ok: false,
                result: None,
                error: Some(crate::AckError {
                    code: "STALE_REQUEST".into(),
                    message: "Confirmation is no longer pending.".into(),
                }),
            });
        };
        if pending != *confirmation {
            return Ok(Ack {
                reply_to_id: String::new(),
                reply_to_type: "feature-ai-decision-v1".into(),
                ok: false,
                result: None,
                error: Some(crate::AckError {
                    code: "STALE_REQUEST".into(),
                    message: "Confirmation binding no longer matches.".into(),
                }),
            });
        }
        let payload = serde_json::json!({
            "requestId": confirmation.request_id,
            "ref": {
                "pluginId": confirmation.plugin_id,
                "featureId": confirmation.feature_id,
            },
            "consentId": confirmation.consent_id,
            "approved": approved,
        });
        self.request(
            &Envelope::new("feature-ai-decision-v1", payload),
            Duration::from_secs(5),
        )
    }

    pub fn take_completed_quick_invokes(&mut self) -> Vec<(String, Ack)> {
        std::mem::take(&mut self.completed_quick_invokes)
    }

    fn accept_quick_invoke_ack(&mut self, ack: Ack) {
        if let Some(request_id) = self.pending_quick_invokes.remove(&ack.reply_to_id) {
            self.ownership.complete(&request_id);
            self.completed_quick_invokes.push((request_id, ack));
        }
    }

    /// Dispatch a network-backed preview without blocking later cancel/window commands.
    pub fn begin_feature_quick_result(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        text: &str,
    ) -> Result<bool> {
        let captured = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_millis() as u64)
            .unwrap_or(0);
        let payload = serde_json::json!({
            "requestId":request_id,"ref":{"pluginId":plugin_id,"featureId":feature_id},"source":"super-panel",
            "context":{"type":"text","source":"selected-text","text":text,"capturedAtUnixMs":captured},
            "quickResult":{"version":1},
        });
        if !crate::contract::is_valid_feature_invoke(&payload) || !self.acquire(request_id)?.ok {
            return Ok(false);
        }
        let envelope = Envelope::new("feature-invoke", payload);
        self.pending_quick_invokes
            .insert(envelope.request_id.clone(), request_id.to_string());
        if let Err(error) = self.connection.send(&envelope) {
            self.pending_quick_invokes.remove(&envelope.request_id);
            self.ownership.complete(request_id);
            return Err(error);
        }
        Ok(true)
    }

    /// Declares an intent before dispatch. The manager only executes request
    /// ids it has been told about through this snapshot.
    pub fn acquire(&mut self, request_id: &str) -> Result<Ack> {
        let result = self.acquire_and_sync(request_id);
        if result.is_err() {
            self.ownership.complete(request_id);
        }
        result
    }

    fn acquire_and_sync(&mut self, request_id: &str) -> Result<Ack> {
        if self.closing {
            return Ok(closing_rejected_ack("host-ownership-sync"));
        }
        self.ownership.acquire(request_id);
        let queued = self.sync_ownership()?;
        if !queued.ok || self.closing {
            self.ownership.complete(request_id);
            if !self.closing {
                let _ = self.sync_ownership();
            }
            return Ok(if queued.ok {
                closing_rejected_ack("host-ownership-sync")
            } else {
                queued
            });
        }
        self.ownership.delivered(request_id);
        let delivered = self.sync_ownership()?;
        if !delivered.ok || self.closing {
            self.ownership.complete(request_id);
            if !self.closing {
                let _ = self.sync_ownership();
            }
            return Ok(if delivered.ok {
                closing_rejected_ack("host-ownership-sync")
            } else {
                delivered
            });
        }
        Ok(delivered)
    }

    /// Opens a launcher page in the manager window.
    pub fn open_page(&mut self, request_id: &str, section: &str) -> Result<Ack> {
        let ownership = self.acquire(request_id)?;
        if !ownership.ok {
            return Ok(ownership);
        }
        let payload = serde_json::json!({ "requestId": request_id, "section": section });
        let response = self.request(
            &Envelope::new("open-page", payload),
            Duration::from_secs(45),
        );
        if response.is_ok() {
            self.finish_request(request_id);
        } else {
            self.ownership.complete(request_id);
        }
        response
    }

    /// Invokes one plugin feature with text selected in the Super Panel.
    /// `quick_result` is set only for command-style features that return inline
    /// content; window-style features receive the same context without a card.
    pub fn feature_invoke_with_context(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        text: &str,
        quick_result: bool,
        source: &str,
    ) -> Result<Ack> {
        self.feature_invoke_with_text_context(
            request_id,
            plugin_id,
            feature_id,
            text,
            quick_result,
            source,
            "selected-text",
        )
    }

    /// Invokes one plugin feature with an explicit text context source.
    pub fn feature_invoke_with_text_context(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        text: &str,
        quick_result: bool,
        source: &str,
        context_source: &str,
    ) -> Result<Ack> {
        let captured = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_millis() as u64)
            .unwrap_or(0);
        // Panel invocations ask for a quick result; without this option the manager
        // runs the feature normally and no card ever comes back.
        let mut payload = serde_json::json!({
            "requestId": request_id,
            "ref": { "pluginId": plugin_id, "featureId": feature_id },
            "source": source,
            "context": { "type": "text", "source": context_source, "text": text, "capturedAtUnixMs": captured },
        });
        if quick_result {
            payload["quickResult"] = serde_json::json!({ "version": 1 });
        }
        self.send_invoke(request_id, payload)
    }

    /// Invokes a feature with a file or folder selection attached.
    pub fn feature_invoke_with_selection(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        selection: &crate::projection::Selection,
        source: &str,
    ) -> Result<Ack> {
        let captured = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_millis() as u64)
            .unwrap_or(0);
        let items: Vec<serde_json::Value> = selection
            .items
            .iter()
            .map(|(kind, path)| {
                let kind = if *kind == crate::projection::ContextKind::Files {
                    "file"
                } else {
                    "directory"
                };
                serde_json::json!({ "kind": kind, "path": path })
            })
            .collect();
        let kind = if selection.kind == crate::projection::ContextKind::Files {
            "files"
        } else {
            "directories"
        };
        let payload = serde_json::json!({
            "requestId": request_id,
            "ref": { "pluginId": plugin_id, "featureId": feature_id },
            "source": source,
            "context": {
                "type": kind,
                "source": "explorer-selection",
                "capturedAtUnixMs": captured,
                "items": items,
            },
        });
        self.send_invoke(request_id, payload)
    }

    /// Invokes one plugin feature and returns the manager's acceptance.
    pub fn feature_invoke(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        source: &str,
    ) -> Result<Ack> {
        let payload = serde_json::json!({
            "requestId": request_id,
            "ref": { "pluginId": plugin_id, "featureId": feature_id },
            "source": source,
        });
        self.send_invoke(request_id, payload)
    }

    /// Invokes a Launcher feature with its query only when the projection
    /// advertised the launcher-input context.
    pub fn feature_invoke_with_launcher_text(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        text: &str,
    ) -> Result<Ack> {
        let captured = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_millis() as u64)
            .unwrap_or(0);
        let payload = serde_json::json!({
            "requestId": request_id,
            "ref": { "pluginId": plugin_id, "featureId": feature_id },
            "source": "launcher",
            "context": {
                "type": "text",
                "source": "launcher-input",
                "text": text,
                "capturedAtUnixMs": captured,
            },
        });
        self.send_invoke(request_id, payload)
    }

    /// Opens Translation with the exact Launcher query as its initial text.
    pub fn translation_prefill(
        &mut self,
        request_id: &str,
        text: &str,
        source: &str,
    ) -> Result<Ack> {
        let ownership = self.acquire(request_id)?;
        if !ownership.ok {
            return Ok(ownership);
        }
        let payload = serde_json::json!({
            "requestId": request_id,
            "text": text,
            "source": source,
        });
        let response = self.request(
            &Envelope::new("translation-prefill", payload),
            Duration::from_secs(45),
        );
        if response.is_ok() {
            self.finish_request(request_id);
        } else {
            self.ownership.complete(request_id);
        }
        response
    }

    /// Cancels a pending Super Panel quick-result feature request in the Manager.
    pub fn cancel_quick_result(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
    ) -> Result<Ack> {
        let payload = serde_json::json!({
            "requestId": request_id,
            "ref": { "pluginId": plugin_id, "featureId": feature_id },
        });
        let ack = self.request(
            &Envelope::new("feature-result-cancel-v1", payload),
            Duration::from_secs(5),
        )?;
        if ack.ok {
            self.pending_quick_invokes
                .retain(|_, pending| pending != request_id);
            self.pending_confirmations
                .retain(|_, confirmation| confirmation.request_id != request_id);
            self.confirmations
                .retain(|confirmation| confirmation.request_id != request_id);
            self.ownership.complete(request_id);
        }
        Ok(ack)
    }

    /// Current Launcher data after Manager updates have been applied.
    pub fn launcher_state_snapshot(&self) -> serde_json::Value {
        self.state.lock().unwrap().snapshot()
    }

    /// 为下一次 feature-invoke 附加触发前采集的外部活动窗口快照（仅当对端协商 active-window-context-v1 时生效）。
    pub fn set_next_active_window(&mut self, window: Option<serde_json::Value>) {
        self.next_active_window = window;
    }

    /// 非阻塞推送原生剪贴板变更事件（单向发送，不阻塞 Rust 主循环等待 ack）。
    /// 会话进入退出态后不再向即将退出的 Electron 发起剪贴板业务推送。
    pub fn send_clipboard_changed(&mut self, entry: serde_json::Value) -> Result<()> {
        if self.closing {
            return Ok(());
        }
        self.connection
            .send(&Envelope::new("native-clipboard-changed-v1", entry))
    }

    /// Rejects payloads the manager would refuse anyway, before they hit the wire.
    fn send_invoke(&mut self, request_id: &str, mut payload: serde_json::Value) -> Result<Ack> {
        let active_window = self.next_active_window.take();
        if self.active_window_negotiated {
            if let Some(window) = active_window.filter(|w| crate::contract::is_valid_active_window(w)) {
                let mut probe = payload.clone();
                probe["activeWindow"] = window;
                if serde_json::to_vec(&probe)
                    .map(|b| b.len() <= crate::contract::MAX_INVOKE_BYTES_WITH_CONTEXT)
                    .unwrap_or(false)
                {
                    payload = probe;
                }
            }
        }
        if !crate::contract::is_valid_feature_invoke(&payload) {
            // Local refusal is a terminal business outcome, never a broken pipe.
            return Ok(Ack {
                reply_to_id: request_id.into(),
                reply_to_type: "feature-invoke".into(),
                ok: false,
                result: None,
                error: Some(crate::AckError {
                    code: "INVALID_INVOCATION".into(),
                    message: "插件调用参数无效或超出限制。".into(),
                }),
            });
        }
        let ownership = self.acquire(request_id)?;
        if !ownership.ok {
            return Ok(ownership);
        }
        let response = self.request(
            &Envelope::new("feature-invoke", payload),
            Duration::from_secs(30),
        );
        if response.is_ok() {
            self.finish_request(request_id);
        } else {
            self.ownership.complete(request_id);
        }
        response
    }

    fn finish_request(&mut self, request_id: &str) {
        self.ownership.complete(request_id);
        if self.closing {
            return;
        }
        if let Err(error) = self.sync_ownership() {
            eprintln!("ownership: request completion sync failed: {error}");
        }
    }

    /// Sends the authoritative native ownership state and records the Manager's
    /// idle-exit decision, matching the WPF host's host-ownership-sync flow.
    /// 已进入退出态后不再向该连接发送新的无界 `host-ownership-sync`。
    pub fn sync_ownership(&mut self) -> Result<Ack> {
        if self.closing {
            return Ok(closing_rejected_ack("host-ownership-sync"));
        }
        let snapshot = self.ownership.snapshot();
        let ack = self.request(
            &Envelope::new("host-ownership-sync", snapshot),
            Duration::from_secs(10),
        )?;
        if ack
            .result
            .as_ref()
            .and_then(|value| value.get("exiting"))
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            self.closing = true;
        }
        Ok(ack)
    }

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
    fn service_mcp(&mut self) -> Result<()> {
        if let Some(mut pump) = self.mcp_pump.take() {
            let result=pump(self); self.mcp_pump=Some(pump); result?;
        }
        Ok(())
    }
    pub fn begin_mcp_call(&mut self, request: &crate::mcp::McpCallRequest) -> Result<()> {
        if !self.mcp_negotiated { return Err(crate::ProtocolError::Malformed("MCP capability not negotiated")); }
        request.validate()?;
        self.ownership.acquire(&request.call_id);
        let envelope = Envelope::new("host-ownership-sync", self.ownership.snapshot());
        self.pending_mcp.insert(envelope.request_id.clone(), PendingMcp { request: request.clone(), phase: 0 });
        self.connection.send(&envelope)
    }
    pub fn begin_mcp_cancel(&mut self, call_id: &str) -> Result<()> {
        let key = self.pending_mcp.iter().find(|(_, p)| p.request.call_id == call_id).map(|(key, p)| (key.clone(), p.phase));
        if let Some((key, phase)) = key {
            if phase < 2 {
                self.pending_mcp.remove(&key);
                self.ownership.complete(call_id);
                self.completed_mcp.push(crate::mcp::McpCallReply::failed(call_id, "cancelled", "工具调用已取消。"));
                self.sync_ownership_async()?;
            } else { self.connection.send(&Envelope::new("mcp-call-cancel-v1", serde_json::json!({"callId":call_id})))?; }
        }
        Ok(())
    }
    pub fn take_completed_mcp_calls(&mut self) -> Vec<crate::mcp::McpCallReply> { std::mem::take(&mut self.completed_mcp) }
    /// Called only after a cooperative host exit. Phase 2 already attempted a
    /// tool write and remains an uncertain delivery that must never be replayed.
    pub fn take_undelivered_mcp_calls(&mut self) -> Vec<String> {
        let mut ids=Vec::new();
        self.pending_mcp.retain(|_,pending| {
            if pending.phase >= 2 { return true; }
            self.ownership.complete(&pending.request.call_id);
            ids.push(pending.request.call_id.clone());
            false
        });
        ids
    }
    pub fn request_mcp_sync(&mut self) -> Result<()> { self.connection.send(&Envelope::new("mcp-sync-v1", serde_json::json!({}))) }
    pub fn sync_ownership_async(&mut self) -> Result<()> {
        if self.closing {
            return Ok(());
        }
        self.connection.send(&Envelope::new("host-ownership-sync", self.ownership.snapshot()))
    }
    fn accept_async_ack(&mut self, ack: Ack) -> Result<()> {
        let Some(mut pending) = self.pending_mcp.remove(&ack.reply_to_id) else {
            if ack.reply_to_type == "host-ownership-sync" && ack.result.as_ref().is_some_and(|v|v["exiting"]==true) { self.closing = true; }
            self.accept_quick_invoke_ack(ack); return Ok(());
        };
        let expected = if pending.phase < 2 { "host-ownership-sync" } else { "mcp-call-v1" };
        if ack.reply_to_type != expected { self.pending_mcp.insert(ack.reply_to_id,pending); return Ok(()); }
        if pending.phase < 2 && (self.closing
            || ack.result.as_ref().is_some_and(|v| v["exiting"]==true)
            || ack.error.as_ref().is_some_and(|e|e.code=="HOST_CLOSING")) {
            self.closing=true;
            self.pending_mcp.insert(ack.reply_to_id,pending);
            return Ok(());
        }
        if !ack.ok || pending.phase == 2 {
            let id = &pending.request.call_id;
            let reply = if ack.ok { ack.result.and_then(|v|serde_json::from_value::<crate::mcp::McpCallReply>(v).ok())
                .filter(|r|r.call_id==*id && ["completed","cancelled","failed","outcome-unknown"].contains(&r.status.as_str())) }
                else { None };
            self.completed_mcp.push(reply.unwrap_or_else(||crate::mcp::McpCallReply::failed(id,"failed","MCP 执行或所有权确认失败。")));
            self.ownership.complete(id); return Ok(());
        }
        let envelope = if pending.phase == 0 {
            self.ownership.delivered(&pending.request.call_id);
            Envelope::new("host-ownership-sync", self.ownership.snapshot())
        } else { Envelope::new("mcp-call-v1",serde_json::to_value(&pending.request)?) };
        pending.phase += 1;
        self.pending_mcp.insert(envelope.request_id.clone(),pending);
        self.connection.send(&envelope)
    }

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

    /// 通知 Manager 协作式退出并等待确认。
    ///
    /// 在发送请求前即建立 `closing = true` 退出态与发送/等待联合 `deadline`：
    /// 等待 `shutdown-manager` ACK 期间使用专用退出分发路径，不触发 `service_mcp()`，
    /// 不推进尚未实际发送的 MCP 请求，不调用可能阻塞在 UI 线程 join 上的业务回调，
    /// 同时可在剩余超时预算内正常应答提前到达的 `electron-host-closing`。
    pub fn shutdown_manager(&mut self, timeout: Duration) -> Result<()> {
        self.closing = true;
        let envelope = Envelope::new("shutdown-manager", serde_json::json!({}));
        let ack = self.request_for_shutdown(&envelope, timeout)?;
        if ack.ok {
            Ok(())
        } else {
            Err(crate::ProtocolError::Malformed("shutdown-manager rejected"))
        }
    }

    /// 退出握手专用等待循环：仅接收与退出收尾相关的控制消息（`electron-host-closing`、
    /// 剪贴板退订、`manager-renderer-not-ready`、异步 `ack`），绝不调度 `service_mcp()`，
    /// 绝不触发可能与 UI 线程 `HostRuntime::drop()` 死锁的业务回调，且回复写入受 `timeout` 约束。
    pub fn pump_for_shutdown(&mut self, timeout: Duration) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        self.pump_for_shutdown_until(timeout, deadline)
    }

    /// 退出握手专用等待循环（分离单次轮询切片与总写入截止时间）：
    /// 轮询读取最多等待 `poll_timeout`，收到消息后的所有退出回复写入严格受 `write_deadline` 约束。
    pub fn pump_for_shutdown_until(
        &mut self,
        poll_timeout: Duration,
        write_deadline: Instant,
    ) -> Result<bool> {
        self.closing = true;
        let Some(message) = self.connection.poll(poll_timeout)? else {
            return Ok(false);
        };
        self.dispatch_during_shutdown(message, write_deadline)?;
        Ok(true)
    }

    fn request_for_shutdown(&mut self, envelope: &Envelope, timeout: Duration) -> Result<Ack> {
        self.closing = true;
        let deadline = Instant::now() + timeout;
        self.connection.send_until(envelope, deadline)?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(crate::ProtocolError::Malformed("ack timeout"));
            }
            let Some(message) = self
                .connection
                .poll(remaining.min(Duration::from_millis(20)))?
            else {
                continue;
            };
            if message.kind == "ack" {
                let Ok(ack) = serde_json::from_value::<Ack>(message.payload.clone()) else {
                    continue;
                };
                if ack.reply_to_id == envelope.request_id && ack.reply_to_type == envelope.kind {
                    return Ok(ack);
                }
                self.accept_async_ack(ack)?;
                continue;
            }
            self.dispatch_during_shutdown(message, deadline)?;
        }
    }

    /// 退出收尾专用消息分发：最小白名单应答退出握手，其余业务请求一律立即拒绝 `HOST_CLOSING`。
    /// 所有回复写入均受 `deadline` 约束；`closing_acknowledged` 仅在 ACK 实际写入成功后置位。
    fn dispatch_during_shutdown(&mut self, message: Envelope, deadline: Instant) -> Result<()> {
        if std::env::var("WT_PROTOCOL_TRACE").is_ok() {
            eprintln!("<- [shutdown] {}", message.kind);
        }
        match message.kind.as_str() {
            "ack" => {
                if let Ok(ack) = serde_json::from_value::<Ack>(message.payload) {
                    self.accept_async_ack(ack)?;
                }
                Ok(())
            }
            "electron-host-closing" => {
                self.closing = true;
                self.connection
                    .reply_until(&message, true, Some(serde_json::json!({})), deadline)?;
                self.closing_acknowledged = true;
                Ok(())
            }
            "manager-renderer-not-ready" => self.connection.reply_until(
                &message,
                true,
                Some(serde_json::json!({})),
                deadline,
            ),
            "plugin-clipboard-subscribe-v1" => {
                // 仅允许退出清理期间的退订（enabled == false），拒绝新增订阅
                if has_exact_fields(&message.payload, &["enabled"])
                    && message.payload["enabled"].as_bool() == Some(false)
                {
                    if let Some(handler) = self.clipboard_history_handler.as_mut() {
                        return match handler(ClipboardHistoryRequest::SetSubscribed(false)) {
                            Ok(result) => self
                                .connection
                                .reply_until(&message, true, Some(result), deadline),
                            Err(err) => {
                                self.reply_error_until(&message, "CLIPBOARD_ERROR", &err, deadline)
                            }
                        };
                    }
                    return self.connection.reply_until(
                        &message,
                        true,
                        Some(serde_json::json!({ "subscribed": false })),
                        deadline,
                    );
                }
                self.reply_error_until(
                    &message,
                    "HOST_CLOSING",
                    "Native Host is closing Manager; new requests are rejected.",
                    deadline,
                )
            }
            _ => self.reply_error_until(
                &message,
                "HOST_CLOSING",
                "Native Host is closing Manager; new requests are rejected.",
                deadline,
            ),
        }
    }

    /// Toggles the current temporary Manager/plugin window without starting Electron.
    pub fn toggle_current_temporary_window(&mut self) -> Result<bool> {
        let negotiated = self.hello.as_ref().is_some_and(|hello| {
            hello
                .capabilities
                .iter()
                .any(|capability| capability == "launcher-feature-surfaces-v1")
        });
        if !negotiated {
            return Ok(false);
        }
        let ack = self.request(
            &Envelope::new("toggle-current-temporary-window", serde_json::json!({})),
            Duration::from_secs(2),
        )?;
        Ok(ack.ok
            && ack
                .result
                .as_ref()
                .and_then(|value| value.get("handled"))
                .and_then(serde_json::Value::as_bool)
                == Some(true))
    }

    pub fn notify_panel_settings(
        &mut self,
        status: &crate::super_panel::PanelStatus,
    ) -> Result<()> {
        if self.hello.as_ref().is_some_and(|h| {
            h.capabilities
                .iter()
                .any(|c| c == crate::super_panel::CAPABILITY)
        }) {
            self.connection.send(&Envelope::new(
                "super-panel-settings-changed",
                serde_json::to_value(status)?,
            ))?;
        }
        Ok(())
    }

    fn update_settings(
        &mut self,
        update: &serde_json::Value,
    ) -> std::result::Result<serde_json::Value, crate::settings::SettingsError> {
        use crate::settings::{SettingsChange, SettingsError, SettingsPhase};
        if let Some(shortcut) = update
            .get("quickSearchShortcut")
            .and_then(serde_json::Value::as_str)
        {
            if !crate::state::is_valid_hotkey(shortcut) {
                return Err(SettingsError {
                    code: "INVALID_HOTKEY",
                    message: "快捷键格式无效。",
                });
            }
        }
        let change = {
            let store = self.state.lock().unwrap();
            SettingsChange {
                previous: store.snapshot(),
                next: store
                    .preview_settings(update)
                    .map_err(|_| SettingsError::unavailable())?,
            }
        };
        let handler = self
            .settings_handler
            .as_mut()
            .ok_or_else(SettingsError::unavailable)?;
        handler(SettingsPhase::Prepare, &change)?;
        let persisted = match self.state.lock().unwrap().apply_settings(update) {
            Ok(state) => state,
            Err(_) => {
                if handler(SettingsPhase::Rollback, &change).is_err() {
                    eprintln!("settings: native rollback failed after persistence error");
                }
                return Err(SettingsError::unavailable());
            }
        };
        if let Err(error) = handler(SettingsPhase::Commit, &change) {
            if self
                .state
                .lock()
                .unwrap()
                .apply_settings(&change.previous)
                .is_err()
            {
                eprintln!("settings: persistence rollback failed after native commit error");
            }
            if handler(SettingsPhase::Rollback, &change).is_err() {
                eprintln!("settings: native rollback failed after commit error");
            }
            return Err(error);
        }
        Ok(persisted)
    }

    /// Reads one message and answers it if it is a request.
    /// Returns false when nothing arrived inside the timeout.
    pub fn pump(&mut self, timeout: Duration) -> Result<bool> {
        self.service_mcp()?;
        let Some(message) = self.connection.poll(timeout)? else {
            return Ok(false);
        };
        self.dispatch(message)?;
        self.service_mcp()?;
        Ok(true)
    }

    fn dispatch(&mut self, message: Envelope) -> Result<()> {
        if std::env::var("WT_PROTOCOL_TRACE").is_ok() {
            eprintln!("<- {}", message.kind);
        }
        match message.kind.as_str() {
            "mcp-gateway-negotiate-v1" => {
                if message.payload["capability"] != crate::mcp::CAPABILITY || self.mcp_handler.is_none() {
                    return self.reply_error(&message,"CAPABILITY_REQUIRED","MCP gateway is unavailable.");
                }
                let result = self.mcp_handler.as_mut().unwrap()(&message.kind,&message.payload);
                if let Err(error) = result { return self.reply_error(&message,"CAPABILITY_REQUIRED",&error); }
                self.mcp_negotiated = true;
                self.connection.reply(&message,true,Some(serde_json::json!({"capability":crate::mcp::CAPABILITY})))
            }
            "mcp-tools-update-v1" | "mcp-admin-get-v1" | "mcp-admin-set-enabled-v1" | "mcp-admin-set-plugin-enabled-v1" | "mcp-admin-preferences-v1" => {
                if !self.mcp_negotiated { return self.reply_error(&message,"CAPABILITY_REQUIRED","MCP gateway not negotiated."); }
                match self.mcp_handler.as_mut().unwrap()(&message.kind,&message.payload) {
                    Ok(value)=>self.connection.reply(&message,true,Some(value)),
                    Err(error)=>self.reply_error(&message,"MCP_UNAVAILABLE",&error),
                }
            }
            "plugin-tasks-request" | "plugin-tasks-list" | "plugin-tasks-remove" | "plugin-tasks-suspend"
            | "plugin-tasks-admin-list" | "plugin-tasks-admin-remove" => {
                let result = self.scheduled_tasks.as_ref().ok_or_else(|| "Schedule store unavailable".to_string())
                    .and_then(|tasks| tasks.lock().unwrap().operation(&message.kind, &message.payload));
                match result {
                    Ok(value) => self.connection.reply(&message, true, Some(value)),
                    Err(error) => self.reply_error(&message, "SCHEDULE_ERROR", &error),
                }
            }
            "ack" => {
                if let Ok(ack) = serde_json::from_value::<Ack>(message.payload) {
                    self.accept_async_ack(ack)?;
                }
                Ok(())
            }
            "hello" => {
                let info = HelloInfo {
                    process_id: message.payload["processId"].as_u64().unwrap_or(0) as u32,
                    manager_version: message.payload["managerVersion"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_string(),
                    capabilities: message.payload["capabilities"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                // Only echo the capabilities the manager actually offered, exactly as
                // the WPF host does, and always report hostProcessId: the manager uses
                // it to decide the host is real before it publishes anything.
                let negotiated: Vec<&str> = SUPPORTED_FEATURES
                    .iter()
                    .filter(|capability| {
                        info.capabilities
                            .iter()
                            .any(|offered| offered == *capability)
                    })
                    .filter(|capability| {
                        **capability != crate::super_panel::CAPABILITY
                            || self.panel_handler.is_some()
                    })
                    .copied()
                    .collect();
                self.hello = Some(info);
                let result = serde_json::json!({
                    "state": self.state.lock().unwrap().snapshot(),
                    "hostProcessId": std::process::id(),
                    "supportedFeatures": negotiated,
                });
                self.connection.reply(&message, true, Some(result))
            }
            "manager-renderer-not-ready" => {
                self.connection
                    .reply(&message, true, Some(serde_json::json!({})))
            }
            "manager-renderer-ready" => {
                self.renderer_ready = true;
                self.connection
                    .reply(&message, true, Some(serde_json::json!({})))
            }
            "electron-host-closing" => {
                self.closing = true;
                let deadline = Instant::now() + self.closing_reply_timeout;
                self.connection
                    .reply_until(&message, true, Some(serde_json::json!({})), deadline)?;
                self.closing_acknowledged = true;
                Ok(())
            }
            "super-panel-settings-get" | "super-panel-settings-update" => {
                use crate::super_panel::{PanelOperation, PanelSettings, CAPABILITY};
                if self.panel_handler.is_none()
                    || !self
                        .hello
                        .as_ref()
                        .is_some_and(|h| h.capabilities.iter().any(|c| c == CAPABILITY))
                {
                    return self.reply_error(
                        &message,
                        "CAPABILITY_REQUIRED",
                        "Super Panel settings are unavailable for this session.",
                    );
                }
                let update = message.kind == "super-panel-settings-update";
                let operation = if update {
                    let Some(settings) = PanelSettings::parse(&message.payload) else {
                        return self.reply_error(
                            &message,
                            "INVALID_PAYLOAD",
                            "Super Panel 设置字段无效。",
                        );
                    };
                    PanelOperation::Update(settings)
                } else {
                    if !message.payload.as_object().is_some_and(|o| o.is_empty()) {
                        return self.reply_error(
                            &message,
                            "INVALID_PAYLOAD",
                            "Super Panel 读取请求无效。",
                        );
                    }
                    PanelOperation::Read
                };
                match self.panel_handler.as_mut().unwrap()(operation) {
                    Ok(status) => {
                        self.connection.reply(
                            &message,
                            true,
                            Some(serde_json::to_value(&status)?),
                        )?;
                        if update {
                            self.notify_panel_settings(&status)?;
                        }
                        Ok(())
                    }
                    Err(error) => self.reply_error(&message, error.code, error.message),
                }
            }
            "launcher-settings-update" => match self.update_settings(&message.payload) {
                Ok(state) => self.connection.reply(&message, true, Some(state)),
                Err(error) => self.reply_error(&message, error.code, error.message),
            },
            "websites-update" => {
                let update = self
                    .state
                    .lock()
                    .unwrap()
                    .replace_websites(&message.payload["websites"]);
                match update {
                    Ok(count) => self.connection.reply(
                        &message,
                        true,
                        Some(serde_json::json!({"count":count})),
                    ),
                    Err(_) => self.reply_error(
                        &message,
                        "INVALID_PAYLOAD",
                        "Manager request payload was invalid or could not be persisted.",
                    ),
                }
            }
            "plugins-update" => {
                let count = message.payload["plugins"]
                    .as_array()
                    .map(|items| items.len())
                    .unwrap_or(0);
                self.connection
                    .reply(&message, true, Some(serde_json::json!({ "count": count })))
            }
            "feature-text-match-negotiate-v1" => {
                let capability = if message.payload["capability"].as_str()
                    == Some("selected-text-match-http-url-v1")
                {
                    "selected-text-match-http-url-v1"
                } else {
                    ""
                };
                self.connection.reply(
                    &message,
                    true,
                    Some(serde_json::json!({ "capability": capability })),
                )
            }
            "features-update" => {
                // The projection is the plugin's own statement about the panel, so an
                // unreadable snapshot is dropped rather than half-applied.
                match crate::projection::parse_projection(&message.payload) {
                    Some(parsed) => {
                        if std::env::var("WT_PROTOCOL_TRACE").is_ok() {
                            eprintln!(
                                "   projection rows={} revision={}",
                                parsed.features.len(),
                                parsed.revision
                            );
                        }
                        self.projection = Some(parsed);
                    }
                    None => {
                        if std::env::var("WT_PROTOCOL_TRACE").is_ok() {
                            eprintln!("   projection REJECTED by parser");
                        }
                    }
                }
                let count = self
                    .projection
                    .as_ref()
                    .map(|projection| projection.features.len())
                    .unwrap_or(0);
                // The manager validates that the acknowledged session matches the
                // hostSessionId it projected, so echo whatever it sent.
                let host_session_id = message.payload["hostSessionId"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| self.session_id.clone());
                let revision = message.payload["revision"]
                    .as_u64()
                    .unwrap_or(self.ownership.revision());
                let result = serde_json::json!({
                    "count": count,
                    "hostSessionId": host_session_id,
                    "revision": revision,
                });
                self.connection.reply(&message, true, Some(result))
            }
            "app-memory-get" => {
                let Some(query) = message.payload["query"]
                    .as_str()
                    .filter(|s| s.encode_utf16().count() <= 128)
                else {
                    return self.reply_error(&message, "INVALID_QUERY", "搜索内容无效。");
                };
                self.connection.reply(
                    &message,
                    true,
                    Some(serde_json::json!({ "appId": self.state.lock().unwrap().remembered(query) })),
                )
            }
            "app-memory-remember" => {
                let Some((query, app_id)) = message.payload["query"]
                    .as_str()
                    .zip(message.payload["appId"].as_str())
                else {
                    return self.reply_error(&message, "INVALID_APP_MEMORY", "应用搜索记忆无效。");
                };
                let remembered = self.state.lock().unwrap().remember(query, app_id);
                match remembered {
                    Ok(()) => self.connection.reply(&message, true, None),
                    Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                        self.reply_error(&message, "INVALID_APP_MEMORY", "应用搜索记忆无效。")
                    }
                    Err(_) => self.reply_error(
                        &message,
                        "INVALID_PAYLOAD",
                        "Manager request payload was invalid or could not be persisted.",
                    ),
                }
            }
            "electron-host-ownership-get" => {
                self.connection
                    .reply(&message, true, Some(self.ownership.snapshot()))
            }
            "electron-host-ready" => {
                let snapshot = self.ownership.snapshot();
                let revision = snapshot["revision"].as_u64().unwrap_or_default();
                let synchronized = message.payload["ownershipRevision"].as_u64() == Some(revision);
                let result = serde_json::json!({
                    "synchronized": synchronized,
                    "snapshot": snapshot,
                });
                self.connection.reply(&message, true, Some(result))?;
                if synchronized {
                    self.host_ready = true;
                }
                Ok(())
            }
            "feature-quick-result-negotiate-v1" => {
                // The manager only starts sending cards after the host accepts the
                // capability, and only when the panel surfaces are negotiated.
                let offered = message
                    .payload
                    .get("capability")
                    .and_then(serde_json::Value::as_str)
                    == Some(crate::quick_result::CAPABILITY);
                let surfaces = self
                    .hello
                    .as_ref()
                    .map(|hello| {
                        ["super-panel-context-v1", "launcher-feature-surfaces-v1"]
                            .iter()
                            .all(|capability| {
                                hello
                                    .capabilities
                                    .iter()
                                    .any(|offered| offered == capability)
                            })
                    })
                    .unwrap_or(false);
                self.quick_result_negotiated = offered && surfaces;
                let result = serde_json::json!({
                    "capability": crate::quick_result::CAPABILITY,
                    "acceptedResult": self.quick_result_negotiated,
                });
                self.connection
                    .reply(&message, self.quick_result_negotiated, Some(result))
            }
            "feature-result-v1" => {
                // A malformed card is dropped: the manager already reported success,
                // so the honest answer is "nothing to show", not a guessed body.
                match crate::quick_result::parse_quick_result(&message.payload) {
                    Some(result) => {
                        if std::env::var("WT_PROTOCOL_TRACE").is_ok() {
                            eprintln!("   quick result {} chars", result.text.chars().count());
                        }
                        self.pending_confirmations.retain(|_, confirmation| {
                            confirmation.request_id != result.request_id
                                || confirmation.plugin_id != result.plugin_id
                                || confirmation.feature_id != result.feature_id
                        });
                        self.confirmations.retain(|confirmation| {
                            confirmation.request_id != result.request_id
                                || confirmation.plugin_id != result.plugin_id
                                || confirmation.feature_id != result.feature_id
                        });
                        self.results.push(result);
                    }
                    None => {
                        if std::env::var("WT_PROTOCOL_TRACE").is_ok() {
                            eprintln!("   quick result REJECTED by parser");
                        }
                    }
                }
                self.connection
                    .reply(&message, true, Some(serde_json::json!({})))
            }
            "feature-result-clear-v1" => {
                let Some((request_id, plugin_id, feature_id)) =
                    crate::quick_result::parse_control(&message.payload)
                else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid result clear.");
                };
                self.results.retain(|result| {
                    result.request_id != request_id
                        || result.plugin_id != plugin_id
                        || result.feature_id != feature_id
                });
                self.pending_confirmations.retain(|_, confirmation| {
                    confirmation.request_id != request_id
                        || confirmation.plugin_id != plugin_id
                        || confirmation.feature_id != feature_id
                });
                self.confirmations.retain(|confirmation| {
                    confirmation.request_id != request_id
                        || confirmation.plugin_id != plugin_id
                        || confirmation.feature_id != feature_id
                });
                self.connection
                    .reply(&message, true, Some(serde_json::json!({})))
            }
            "feature-ai-confirm-v1" => {
                if !self.quick_result_negotiated {
                    return self.reply_error(
                        &message,
                        "CAPABILITY_REQUIRED",
                        "Quick Result was not negotiated.",
                    );
                }
                let Some(confirmation) =
                    crate::quick_result::parse_ai_confirmation(&message.payload)
                else {
                    return self.reply_error(
                        &message,
                        "INVALID_REQUEST",
                        "Invalid AI confirmation.",
                    );
                };
                if self
                    .pending_confirmations
                    .contains_key(&confirmation.consent_id)
                {
                    return self.reply_error(
                        &message,
                        "STALE_REQUEST",
                        "Confirmation is already pending.",
                    );
                }
                self.pending_confirmations
                    .insert(confirmation.consent_id.clone(), confirmation.clone());
                self.confirmations.push(confirmation);
                self.connection
                    .reply(&message, true, Some(serde_json::json!({})))
            }
            // @deprecated: 保留供未协商 plugin-paste-v1 的旧版 Manager 回退调用。
            "plugin-paste-text-v1" => {
                if !has_exact_fields(&message.payload, &["text"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid paste request.");
                }
                let Some(text) = message.payload["text"].as_str().filter(|text| !text.is_empty() && text.len() <= 65536 && !text.contains('\0')) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid paste text.");
                };
                let pasted = self.surface_request_handler.as_mut().is_some_and(|handler| handler(SurfaceRequest::PasteText { text: text.to_string() }));
                self.connection.reply(&message, true, Some(serde_json::json!({ "pasted": pasted })))
            }
            // @deprecated: 保留供未协商 plugin-paste-v1 的旧版 Manager 回退调用。
            "plugin-paste-clipboard-v1" => {
                if !has_exact_fields(&message.payload, &[]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid paste clipboard request.");
                }
                let pasted = self.surface_request_handler.as_mut().is_some_and(|handler| handler(SurfaceRequest::PasteClipboard));
                self.connection.reply(&message, true, Some(serde_json::json!({ "pasted": pasted })))
            }
            "plugin-host-capabilities-negotiate-v1" => {
                if !has_exact_fields(&message.payload, &["capabilities"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid capability negotiation request.");
                }
                let Some(offered) = message.payload["capabilities"].as_array() else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid capabilities list.");
                };
                if offered.len() > 32 || offered.iter().any(|item| item.as_str().is_none()) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid capability entries.");
                }
                let negotiated: Vec<&str> = PLUGIN_HOST_CAPABILITIES
                    .iter()
                    .filter(|cap| offered.iter().any(|item| item.as_str() == Some(**cap)))
                    .filter(|cap| match **cap {
                        "plugin-paste-v1" => self.surface_request_handler.is_some(),
                        "plugin-clipboard-files-v1" => self.clipboard_files_handler.is_some(),
                        "plugin-clipboard-history-v1" => self.clipboard_history_handler.is_some(),
                        "active-window-context-v1" => true,
                        "plugin-input-sim-v1" => self.input_sim_handler.is_some(),
                        "plugin-screen-pixel-v1" => self.screen_pixel_handler.is_some(),
                        _ => true,
                    })
                    .copied()
                    .collect();
                // 每次重协商均按本次协商结果覆盖，避免降级时残留旧的 activeWindow 开启态
                self.active_window_negotiated = negotiated.contains(&"active-window-context-v1");
                self.connection.reply(&message, true, Some(serde_json::json!({ "capabilities": negotiated })))
            }
            "plugin-clipboard-subscribe-v1" => {
                if !has_exact_fields(&message.payload, &["enabled"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid clipboard subscribe request.");
                }
                let Some(enabled) = message.payload["enabled"].as_bool() else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid enabled flag.");
                };
                let Some(handler) = self.clipboard_history_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native clipboard history handler unavailable.");
                };
                match handler(ClipboardHistoryRequest::SetSubscribed(enabled)) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err(err) => self.reply_error(&message, "CLIPBOARD_ERROR", &err),
                }
            }
            "plugin-clipboard-history-v1" => {
                let Some(obj) = message.payload.as_object() else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid clipboard history query.");
                };
                if obj.keys().any(|k| !matches!(k.as_str(), "sinceSeq" | "limit" | "types")) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Unexpected field in clipboard history query.");
                }
                let since_seq = match obj.get("sinceSeq") {
                    None => None,
                    Some(v) => match v.as_u64() {
                        Some(n) => Some(n),
                        None => return self.reply_error(&message, "INVALID_REQUEST", "Invalid sinceSeq."),
                    },
                };
                let limit = match obj.get("limit") {
                    None => 50usize,
                    Some(v) => match v.as_u64() {
                        Some(n) if (1..=50).contains(&n) => n as usize,
                        _ => return self.reply_error(&message, "INVALID_REQUEST", "Invalid limit."),
                    },
                };
                let types = match obj.get("types") {
                    None => None,
                    Some(v) => {
                        let Some(arr) = v.as_array().filter(|a| !a.is_empty() && a.len() <= 3) else {
                            return self.reply_error(&message, "INVALID_REQUEST", "Invalid types filter.");
                        };
                        let mut list = Vec::with_capacity(arr.len());
                        for item in arr {
                            let Some(kind) = item.as_str().filter(|k| matches!(*k, "text" | "image" | "files")) else {
                                return self.reply_error(&message, "INVALID_REQUEST", "Invalid clipboard entry kind.");
                            };
                            list.push(kind.to_string());
                        }
                        Some(list)
                    }
                };
                let Some(handler) = self.clipboard_history_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native clipboard history handler unavailable.");
                };
                match handler(ClipboardHistoryRequest::Query { since_seq, limit, types }) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err(err) => self.reply_error(&message, "CLIPBOARD_ERROR", &err),
                }
            }
            "plugin-clipboard-history-image-file-v1" => {
                if !has_exact_fields(&message.payload, &["seq"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid image lookup request.");
                }
                let Some(seq) = message.payload["seq"].as_u64().filter(|n| *n >= 1) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid seq.");
                };
                let Some(handler) = self.clipboard_history_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native clipboard history handler unavailable.");
                };
                match handler(ClipboardHistoryRequest::ResolveImageFile { seq }) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err(err) => self.reply_error(&message, "CLIPBOARD_ERROR", &err),
                }
            }
            "plugin-paste-v1" => {
                let Some(obj) = message.payload.as_object() else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid unified paste request.");
                };
                let Some(kind) = obj.get("kind").and_then(serde_json::Value::as_str) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Missing paste kind.");
                };
                let fire_and_forget = match obj.get("fireAndForget") {
                    None => false,
                    Some(v) => match v.as_bool() {
                        Some(b) => b,
                        None => return self.reply_error(&message, "INVALID_REQUEST", "Invalid fireAndForget flag."),
                    },
                };
                let allowed_extra = match kind {
                    "text" => Some("text"),
                    "files" => Some("paths"),
                    "clipboard" => None,
                    _ => return self.reply_error(&message, "INVALID_REQUEST", "Unsupported paste kind."),
                };
                if obj.keys().any(|k| {
                    k != "kind" && k != "fireAndForget" && allowed_extra.is_none_or(|extra| k != extra)
                }) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Unexpected field in unified paste request.");
                }
                let payload = match kind {
                    "text" => {
                        let Some(text) = obj.get("text").and_then(serde_json::Value::as_str)
                            .filter(|t| !t.is_empty() && t.len() <= 65536 && !t.contains('\0'))
                        else {
                            return self.reply_error(&message, "INVALID_REQUEST", "Invalid paste text.");
                        };
                        PastePayload::Text(text.to_string())
                    }
                    "files" => {
                        let Some(arr) = obj.get("paths").and_then(serde_json::Value::as_array)
                            .filter(|a| !a.is_empty() && a.len() <= 256)
                        else {
                            return self.reply_error(&message, "INVALID_REQUEST", "Invalid paste file paths.");
                        };
                        let mut paths = Vec::with_capacity(arr.len());
                        for item in arr {
                            let Some(path) = item.as_str()
                                .filter(|p| !p.is_empty() && p.len() <= 32768 && !p.chars().any(|c| c < ' '))
                            else {
                                return self.reply_error(&message, "INVALID_REQUEST", "Invalid file path in paste request.");
                            };
                            paths.push(path.to_string());
                        }
                        PastePayload::Files(paths)
                    }
                    "clipboard" => PastePayload::Clipboard,
                    _ => unreachable!(),
                };
                let pasted = self.surface_request_handler.as_mut().is_some_and(|handler| {
                    handler(SurfaceRequest::PasteUnified {
                        payload,
                        fire_and_forget,
                    })
                });
                self.connection.reply(&message, true, Some(serde_json::json!({ "pasted": pasted })))
            }
            "plugin-clipboard-files-read-v1" => {
                if !has_exact_fields(&message.payload, &[]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid clipboard files read request.");
                }
                let Some(handler) = self.clipboard_files_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native clipboard files handler unavailable.");
                };
                match handler(None) {
                    Ok(paths) => self.connection.reply(&message, true, Some(serde_json::json!({ "paths": paths }))),
                    Err(err) => self.reply_error(&message, "CLIPBOARD_ERROR", &err),
                }
            }
            "plugin-clipboard-files-write-v1" => {
                if !has_exact_fields(&message.payload, &["paths"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid clipboard files write request.");
                }
                let Some(arr) = message.payload["paths"].as_array().filter(|a| !a.is_empty() && a.len() <= 256) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid clipboard file paths.");
                };
                let mut paths = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(path) = item.as_str()
                        .filter(|p| !p.is_empty() && p.len() <= 32768 && !p.chars().any(|c| c < ' '))
                    else {
                        return self.reply_error(&message, "INVALID_REQUEST", "Invalid file path.");
                    };
                    paths.push(path.to_string());
                }
                let Some(handler) = self.clipboard_files_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native clipboard files handler unavailable.");
                };
                match handler(Some(paths)) {
                    Ok(_) => self.connection.reply(&message, true, Some(serde_json::json!({ "written": true }))),
                    Err(err) => self.reply_error(&message, "CLIPBOARD_ERROR", &err),
                }
            }
            "plugin-input-keyboard-tap-v1" => {
                let Some(obj) = message.payload.as_object() else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid keyboard tap request.");
                };
                if !obj.contains_key("key") || obj.keys().any(|k| k != "key" && k != "modifiers") {
                    return self.reply_error(&message, "INVALID_REQUEST", "Unexpected field in keyboard tap request.");
                }
                let Some(raw_key) = obj.get("key").and_then(serde_json::Value::as_str) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid key.");
                };
                if !is_allowed_tap_key(raw_key) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Unsupported key.");
                }
                let mut modifiers = Vec::new();
                if let Some(raw_mods) = obj.get("modifiers") {
                    let Some(arr) = raw_mods.as_array() else {
                        return self.reply_error(&message, "INVALID_REQUEST", "Invalid modifiers.");
                    };
                    if arr.len() > 4 {
                        return self.reply_error(&message, "INVALID_REQUEST", "Too many modifiers.");
                    }
                    let mut seen = BTreeSet::new();
                    for item in arr {
                        let Some(m) = item.as_str() else {
                            return self.reply_error(&message, "INVALID_REQUEST", "Invalid modifier item.");
                        };
                        let lower = m.to_ascii_lowercase();
                        if !matches!(lower.as_str(), "ctrl" | "shift" | "alt" | "meta") || !seen.insert(lower.clone()) {
                            return self.reply_error(&message, "INVALID_REQUEST", "Invalid or duplicate modifier.");
                        }
                        modifiers.push(lower);
                    }
                }
                let lower_key = raw_key.to_ascii_lowercase();
                if is_forbidden_key_combo(&lower_key, &modifiers) {
                    return self.reply_error(
                        &message,
                        "UNSUPPORTED_COMBINATION",
                        "Protected or dangerous system key combination is disallowed.",
                    );
                }
                let Some(handler) = self.input_sim_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native input simulation handler unavailable.");
                };
                match handler(InputSimRequest::KeyboardTap { key: lower_key, modifiers }) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err((code, err)) => self.reply_error(&message, &code, &err),
                }
            }
            "plugin-input-type-text-v1" => {
                if !has_exact_fields(&message.payload, &["text"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid typeText request.");
                }
                let Some(text) = message.payload["text"].as_str() else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid text.");
                };
                let count = text.chars().count();
                if count == 0 || text.chars().any(|c| (c <= '\u{1f}' && c != '\t' && c != '\n' && c != '\r') || c == '\u{7f}') {
                    return self.reply_error(&message, "INVALID_REQUEST", "Text is empty or contains disallowed control characters.");
                }
                if count > 4096 {
                    return self.reply_error(&message, "LIMIT_EXCEEDED", "Text exceeds 4096 characters.");
                }
                let Some(handler) = self.input_sim_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native input simulation handler unavailable.");
                };
                match handler(InputSimRequest::TypeText { text: text.to_string() }) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err((code, err)) => self.reply_error(&message, &code, &err),
                }
            }
            "plugin-input-mouse-move-v1" => {
                if !has_exact_fields(&message.payload, &["x", "y"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid mouseMove request.");
                }
                let (Some(x), Some(y)) = (
                    message.payload["x"].as_i64().filter(|v| (-32768..=32768).contains(v)),
                    message.payload["y"].as_i64().filter(|v| (-32768..=32768).contains(v)),
                ) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid mouse coordinates.");
                };
                let Some(handler) = self.input_sim_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native input simulation handler unavailable.");
                };
                match handler(InputSimRequest::MouseMove { x: x as i32, y: y as i32 }) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err((code, err)) => self.reply_error(&message, &code, &err),
                }
            }
            "plugin-input-mouse-click-v1" => {
                let Some(obj) = message.payload.as_object() else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid mouseClick request.");
                };
                if obj.keys().any(|k| k != "button" && k != "double") {
                    return self.reply_error(&message, "INVALID_REQUEST", "Unexpected field in mouseClick request.");
                }
                let button = match obj.get("button") {
                    None => "left".to_string(),
                    Some(v) => match v.as_str().filter(|b| matches!(*b, "left" | "right" | "middle")) {
                        Some(b) => b.to_string(),
                        None => return self.reply_error(&message, "INVALID_REQUEST", "Invalid mouse button."),
                    },
                };
                let double = match obj.get("double") {
                    None => false,
                    Some(v) => match v.as_bool() {
                        Some(b) => b,
                        None => return self.reply_error(&message, "INVALID_REQUEST", "Invalid double flag."),
                    },
                };
                let Some(handler) = self.input_sim_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native input simulation handler unavailable.");
                };
                match handler(InputSimRequest::MouseClick { button, double }) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err((code, err)) => self.reply_error(&message, &code, &err),
                }
            }
            "plugin-input-cursor-point-v1" => {
                if !has_exact_fields(&message.payload, &[]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Cursor point takes no arguments.");
                }
                let Some(handler) = self.input_sim_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native input simulation handler unavailable.");
                };
                match handler(InputSimRequest::GetCursorPoint) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err((code, err)) => self.reply_error(&message, &code, &err),
                }
            }
            "plugin-screen-pixel-color-v1" => {
                if !has_exact_fields(&message.payload, &["x", "y"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid pixel color request.");
                }
                let (Some(x), Some(y)) = (
                    message.payload["x"].as_i64().filter(|v| (-32768..=32768).contains(v)),
                    message.payload["y"].as_i64().filter(|v| (-32768..=32768).contains(v)),
                ) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid pixel coordinates.");
                };
                let Some(handler) = self.screen_pixel_handler.as_mut() else {
                    return self.reply_error(&message, "NOT_AVAILABLE", "Native screen pixel handler unavailable.");
                };
                match handler(x as i32, y as i32) {
                    Ok(result) => self.connection.reply(&message, true, Some(result)),
                    Err(err) => self.reply_error(&message, "SCREEN_ERROR", &err),
                }
            }
            "launcher-show-empty" => {
                if !has_exact_fields(&message.payload, &[]) {
                    return self.reply_error(
                        &message,
                        "INVALID_REQUEST",
                        "Launcher return takes no arguments.",
                    );
                }
                let shown = self
                    .surface_request_handler
                    .as_mut()
                    .is_some_and(|handler| handler(SurfaceRequest::ShowEmptyLauncher));
                self.connection
                    .reply(&message, true, Some(serde_json::json!({ "shown": shown })))
            }
            "launcher-refocus" => {
                if !self.hello.as_ref().is_some_and(|hello| {
                    hello
                        .capabilities
                        .iter()
                        .any(|capability| capability == "launcher-feature-surfaces-v1")
                }) {
                    return self.reply_error(
                        &message,
                        "CAPABILITY_REQUIRED",
                        "Launcher Features were not negotiated.",
                    );
                }
                if !has_exact_fields(&message.payload, &[]) {
                    return self.reply_error(
                        &message,
                        "INVALID_REQUEST",
                        "Launcher refocus takes no arguments.",
                    );
                }
                let focused = self
                    .surface_request_handler
                    .as_mut()
                    .is_some_and(|handler| handler(SurfaceRequest::FocusLauncher));
                self.connection.reply(
                    &message,
                    true,
                    Some(serde_json::json!({ "focused": focused })),
                )
            }
            "feature-window-presented" => {
                if !self.hello.as_ref().is_some_and(|hello| {
                    hello
                        .capabilities
                        .iter()
                        .any(|capability| capability == "launcher-feature-surfaces-v1")
                }) {
                    return self.reply_error(
                        &message,
                        "CAPABILITY_REQUIRED",
                        "Launcher Features were not negotiated.",
                    );
                }
                if !has_exact_fields(&message.payload, &["requestId", "windowHandle"]) {
                    return self.reply_error(
                        &message,
                        "INVALID_REQUEST",
                        "Invalid window presentation acknowledgement.",
                    );
                }
                let request_id = message.payload["requestId"].as_str().unwrap_or_default();
                let window_handle = message.payload["windowHandle"]
                    .as_str()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or_default();
                let process_id = self
                    .hello
                    .as_ref()
                    .map(|hello| hello.process_id)
                    .unwrap_or_default();
                if request_id.is_empty()
                    || request_id.len() > crate::MAX_REQUEST_ID
                    || window_handle == 0
                    || process_id == 0
                {
                    return self.reply_error(
                        &message,
                        "INVALID_REQUEST",
                        "Invalid window presentation acknowledgement.",
                    );
                }
                let handed_off = self
                    .surface_request_handler
                    .as_mut()
                    .is_some_and(|handler| {
                        handler(SurfaceRequest::WindowPresented {
                            request_id: request_id.to_string(),
                            window_handle,
                            process_id,
                        })
                    });
                self.connection.reply(
                    &message,
                    true,
                    Some(serde_json::json!({ "handedOff": handed_off })),
                )
            }
            other => {
                let payload = serde_json::json!({
                    "replyToId": message.request_id,
                    "replyToType": message.kind,
                    "ok": false,
                    "error": { "code": "UNKNOWN_MESSAGE", "message": format!("unsupported: {other}") },
                });
                self.connection.send(&Envelope::new("ack", payload))
            }
        }
    }

    fn reply_error(&mut self, message: &Envelope, code: &str, description: &str) -> Result<()> {
        self.connection.send(&Envelope::new(
            "ack",
            serde_json::json!({
                "replyToId":message.request_id,"replyToType":message.kind,"ok":false,
                "error":{"code":code,"message":description}
            }),
        ))
    }

    fn reply_error_until(
        &mut self,
        message: &Envelope,
        code: &str,
        description: &str,
        deadline: Instant,
    ) -> Result<()> {
        self.connection.send_until(
            &Envelope::new(
                "ack",
                serde_json::json!({
                    "replyToId":message.request_id,"replyToType":message.kind,"ok":false,
                    "error":{"code":code,"message":description}
                }),
            ),
            deadline,
        )
    }

    /// Serves messages until the manager's hello has been answered.
    pub fn wait_for_hello(&mut self, timeout: Duration) -> Result<HelloInfo> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !self.pump(Duration::from_millis(50))? && self.hello.is_some() {
                break;
            }
        }
        self.hello
            .clone()
            .ok_or(crate::ProtocolError::Malformed("no hello"))
    }

    /// Serves messages until the renderer reports ready (or the timeout).
    pub fn wait_for_renderer_ready(&mut self, timeout: Duration) -> Result<bool> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            self.pump(Duration::from_millis(50))?;
            if self.renderer_ready {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Sends one request and waits for its ack while still serving inbound
    /// manager requests. A real host must never stop answering during a wait:
    /// the manager asks for renderer state and feature projections in parallel,
    /// and each unanswered request stalls its startup sequence.
    pub fn request(&mut self, envelope: &Envelope, timeout: Duration) -> Result<Ack> {
        if self.closing {
            return Err(crate::ProtocolError::Malformed("session closing"));
        }
        self.connection.send(envelope)?;
        let deadline = Instant::now() + timeout;
        loop {
            self.service_mcp()?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(crate::ProtocolError::Malformed("ack timeout"));
            }
            let Some(message) = self
                .connection
                .poll(remaining.min(Duration::from_millis(25)))?
            else {
                continue;
            };
            if message.kind == "ack" {
                let Ok(ack) = serde_json::from_value::<Ack>(message.payload.clone()) else {
                    continue;
                };
                if ack.reply_to_id == envelope.request_id && ack.reply_to_type == envelope.kind {
                    return Ok(ack);
                }
                self.accept_async_ack(ack)?;
                continue;
            }
            if self.closing {
                let write_deadline = deadline.min(Instant::now() + self.closing_reply_timeout);
                self.dispatch_during_shutdown(message, write_deadline)?;
            } else {
                self.dispatch(message)?;
            }
        }
    }
}

impl Drop for HostSession {
    fn drop(&mut self) {
        for pending in self.pending_mcp.values() { self.ownership.complete(&pending.request.call_id); }
        for request_id in self.pending_quick_invokes.values() {
            self.ownership.complete(request_id);
        }
    }
}

fn closing_rejected_ack(reply_to_type: &str) -> Ack {
    Ack {
        reply_to_id: String::new(),
        reply_to_type: reply_to_type.into(),
        ok: false,
        result: Some(serde_json::json!({ "exiting": true })),
        error: Some(crate::AckError {
            code: "HOST_CLOSING".into(),
            message: "Native Host session is closing; new request skipped.".into(),
        }),
    }
}

fn has_exact_fields(value: &serde_json::Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == fields.len() && fields.iter().all(|field| object.contains_key(*field))
    })
}

fn is_allowed_tap_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 16 {
        return false;
    }
    let lower = key.to_ascii_lowercase();
    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        return b.is_ascii_lowercase() || b.is_ascii_digit();
    }
    matches!(
        lower.as_str(),
        "f1"
            | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
            | "enter"
            | "tab"
            | "escape"
            | "space"
            | "backspace"
            | "delete"
            | "insert"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "up"
            | "down"
            | "left"
            | "right"
    )
}

fn is_forbidden_key_combo(lower_key: &str, modifiers: &[String]) -> bool {
    let has = |target: &str| modifiers.iter().any(|m| m == target);
    if lower_key == "delete" && has("ctrl") && has("alt") {
        return true;
    }
    if has("meta") && matches!(lower_key, "l" | "r" | "x") {
        return true;
    }
    if lower_key == "f4" && has("alt") {
        return true;
    }
    false
}
