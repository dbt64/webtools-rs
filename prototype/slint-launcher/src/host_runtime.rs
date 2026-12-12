//! Background supervisor for the real WebTools Manager.
//!
//! One thread owns the pipe, the manager process and the session. The UI thread
//! only pushes commands through a channel, so nothing in the interface can block
//! on a 45-second IPC round trip.
//!
//! If the manager dies while there are owners, the supervisor retries with a new
//! pipe name and linear backoff. When no owner remains it waits for the next use.

use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    mpsc::{self, Receiver, RecvTimeoutError, Sender},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use crate::mcp_dispatch::McpDispatch;
type McpHandlerSlot = Arc<Mutex<Option<webtools_ipc::session::McpHandler>>>;

/// What the supervisor reports back to the UI thread.
pub enum HostEvent {
    PanelSettings {
        operation: webtools_ipc::super_panel::PanelOperation,
        reply: mpsc::SyncSender<
            Result<webtools_ipc::super_panel::PanelStatus, webtools_ipc::settings::SettingsError>,
        >,
    },
    Settings {
        phase: webtools_ipc::settings::SettingsPhase,
        change: webtools_ipc::settings::SettingsChange,
        reply: mpsc::SyncSender<Result<(), webtools_ipc::settings::SettingsError>>,
    },
    /// The plugin projection, sent whenever the manager republishes it.
    Features(Vec<webtools_ipc::projection::FeatureRow>),
    SurfaceRequest {
        request: webtools_ipc::session::SurfaceRequest,
        reply: mpsc::SyncSender<bool>,
    },
    TemporaryWindowToggleHandled(bool),
    Websites(serde_json::Value),
    FeatureLaunched { plugin: String, feature: String },
    Result {
        request_id: String,
        plugin: String,
        feature: String,
        text: String,
    },
    AIConfirmation(webtools_ipc::quick_result::AIConfirmation),
    PreviewFinished {
        request_id: String,
        status: String,
        reason: String,
    },
    /// A surface session was released after its Manager request was acknowledged.
    SessionEnded(String),
    Reconnecting {
        attempt: u32,
    },
    Connected,
    Disconnected(String),
}

#[derive(Clone)]
pub enum HostCommand {
    McpWake,
    ScheduledTask {
        task: webtools_ipc::scheduled_tasks::ScheduledTask,
        store: Arc<Mutex<webtools_ipc::scheduled_tasks::ScheduledTasks>>,
        owner: String,
    },
    OpenPage {
        section: &'static str,
        request_id: String,
        end_session_after: Option<String>,
    },
    Invoke {
        request_id: String,
        source: &'static str,
        plugin: String,
        feature: String,
        selection: Option<webtools_ipc::projection::Selection>,
        launcher_text: Option<String>,
        quick_result: bool,
        end_session_after: Option<String>,
    },
    Translation {
        request_id: String,
        text: String,
        source: &'static str,
        end_session_after: Option<String>,
    },
    CancelResult {
        request_id: String,
        plugin: String,
        feature: String,
        session_id: String,
    },
    AIConsentDecision {
        confirmation: webtools_ipc::quick_result::AIConfirmation,
        approved: bool,
    },
    PreviewTranslation {
        request_id: String,
        text: String,
    },
    ToggleCurrentTemporaryWindow {
        connection_generation: u64,
    },
    SyncOwnership,
    Shutdown,
}

impl HostCommand {
    pub fn request_id(&self) -> Option<&str> {
        match self {
            Self::OpenPage { request_id, .. }
            | Self::Invoke { request_id, .. }
            | Self::Translation { request_id, .. } => Some(request_id),
            _ => None,
        }
    }

    pub fn open_page(section: &'static str) -> Self {
        Self::OpenPage {
            section,
            request_id: String::new(),
            end_session_after: None,
        }
    }
    pub fn invoke(
        plugin: String,
        feature: String,
        selection: Option<webtools_ipc::projection::Selection>,
    ) -> Self {
        Self::Invoke {
            request_id: String::new(),
            source: "super-panel",
            plugin,
            feature,
            selection,
            launcher_text: None,
            quick_result: false,
            end_session_after: None,
        }
    }
    pub fn invoke_with_request_id(
        plugin: String,
        feature: String,
        selection: Option<webtools_ipc::projection::Selection>,
        request_id: String,
    ) -> Self {
        Self::Invoke {
            request_id,
            source: "super-panel",
            plugin,
            feature,
            selection,
            launcher_text: None,
            quick_result: true,
            end_session_after: None,
        }
    }
    pub fn preview_translation(text: String, request_id: String) -> Self {
        Self::PreviewTranslation { text, request_id }
    }
    pub fn invoke_launcher(plugin: String, feature: String, text: Option<String>) -> Self {
        Self::Invoke {
            request_id: String::new(),
            source: "launcher",
            plugin,
            feature,
            selection: None,
            launcher_text: text,
            quick_result: false,
            end_session_after: None,
        }
    }
    pub fn invoke_launcher_with_selection(
        plugin: String,
        feature: String,
        selection: webtools_ipc::projection::Selection,
    ) -> Self {
        Self::Invoke {
            request_id: String::new(),
            source: "launcher",
            plugin,
            feature,
            selection: Some(selection),
            launcher_text: None,
            quick_result: false,
            end_session_after: None,
        }
    }
    pub fn invoke_hotkey(plugin: String, feature: String, selection: Option<webtools_ipc::projection::Selection>) -> Self {
        Self::Invoke { request_id: String::new(), source: "hotkey", plugin, feature, selection,
            launcher_text: None, quick_result: false, end_session_after: None }
    }
    pub fn translation(text: String, source: &'static str) -> Self {
        Self::Translation {
            request_id: String::new(),
            text,
            source,
            end_session_after: None,
        }
    }
    pub fn with_request_ownership(mut self, end_session_after: Option<String>) -> Self {
        match &mut self {
            Self::OpenPage {
                request_id,
                end_session_after: release,
                ..
            }
            | Self::Invoke {
                request_id,
                end_session_after: release,
                ..
            }
            | Self::Translation {
                request_id,
                end_session_after: release,
                ..
            } => {
                if request_id.is_empty() {
                    *request_id = webtools_ipc::new_request_id();
                }
                *release = end_session_after;
            }
            Self::SyncOwnership
            | Self::McpWake
            | Self::ScheduledTask { .. }
            | Self::Shutdown
            | Self::CancelResult { .. }
            | Self::AIConsentDecision { .. }
            | Self::PreviewTranslation { .. }
            | Self::ToggleCurrentTemporaryWindow { .. } => {}
        }
        self
    }
}

const MAX_ATTEMPTS: u32 = 5;
const PIPE_POLL_INTERVAL: Duration = Duration::from_millis(20);
const PIPE_MESSAGES_PER_TURN: usize = 8;

pub(crate) fn panel_handler(
    events: Sender<HostEvent>,
    stop: Arc<AtomicBool>,
) -> webtools_ipc::super_panel::PanelHandler {
    Box::new(move |operation| {
        if stop.load(Ordering::SeqCst) {
            return Err(webtools_ipc::settings::SettingsError::unavailable());
        }
        let (reply, received) = mpsc::sync_channel(1);
        events
            .send(HostEvent::PanelSettings { operation, reply })
            .map_err(|_| webtools_ipc::settings::SettingsError::unavailable())?;
        crate::app::pump::wake();
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err(webtools_ipc::settings::SettingsError::unavailable());
            }
            match received.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(webtools_ipc::settings::SettingsError::unavailable())
                }
            }
        }
    })
}

pub(crate) fn settings_handler(
    settings_events: Sender<HostEvent>,
    stop: Arc<AtomicBool>,
) -> webtools_ipc::settings::SettingsHandler {
    Box::new(move |phase, change| {
        if stop.load(Ordering::SeqCst) {
            return Err(webtools_ipc::settings::SettingsError::unavailable());
        }
        let (reply, received) = mpsc::sync_channel(1);
        settings_events
            .send(HostEvent::Settings {
                phase,
                change: change.clone(),
                reply,
            })
            .map_err(|_| webtools_ipc::settings::SettingsError::unavailable())?;
        crate::app::pump::wake();
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err(webtools_ipc::settings::SettingsError::unavailable());
            }
            match received.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(webtools_ipc::settings::SettingsError::unavailable())
                }
            }
        }
    })
}

fn projection_changed(
    seen: &mut Option<(String, i64)>,
    projection: &webtools_ipc::projection::Projection,
) -> bool {
    let key = (projection.host_session_id.clone(), projection.revision);
    if seen.as_ref() == Some(&key) {
        return false;
    }
    *seen = Some(key);
    true
}

#[cfg(test)]
#[path = "host_runtime_readiness_tests.rs"]
mod readiness_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "queries MyMemory with generic text through an isolated real Electron Manager"]
    fn machine_preview_uses_real_manager_and_returns_result() {
        let exe = std::env::var("WT_LIFECYCLE_MANAGER").expect("WT_LIFECYCLE_MANAGER");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.tmp/machine-preview")
            .join(webtools_ipc::new_request_id());
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var("WT_PROFILE_ROOT", &root);
        let ownership = webtools_ipc::HostOwnership::default();
        ownership.begin_session("visible-panel");
        let (events, receiver) = mpsc::channel();
        let runtime = HostRuntime::start(
            exe,
            vec!["--phase4g-manager-test".into(), "--manager-only".into()],
            Duration::from_secs(30),
            events,
            ownership.clone(),
            Arc::new(Mutex::new(
                webtools_ipc::state::LauncherStateStore::load(&root).unwrap(),
            )),
            webtools_ipc::projection_cache::ProjectionCache::memory(),
        );
        let request_id = webtools_ipc::new_request_id();
        let deadline = Instant::now() + Duration::from_secs(25);
        let mut sent = false;
        let mut output = None;
        while Instant::now() < deadline {
            match receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(HostEvent::PanelSettings { reply, .. }) => {
                    let settings = webtools_ipc::super_panel::PanelSettings {
                        auto_translation_preview: true,
                        ..Default::default()
                    };
                    let _ = reply.send(Ok(webtools_ipc::super_panel::PanelStatus::new(
                        settings, true, None,
                    )));
                }
                Ok(HostEvent::Features(rows))
                    if !sent
                        && rows
                            .iter()
                            .any(|row| row.plugin_id == "webtools.translation") =>
                {
                    runtime
                        .handle()
                        .send(HostCommand::preview_translation(
                            "Hello world".into(),
                            request_id.clone(),
                        ))
                        .unwrap();
                    sent = true;
                }
                Ok(HostEvent::Result {
                    request_id: id,
                    text,
                    ..
                }) if id == request_id => {
                    output = Some(text);
                    break;
                }
                Ok(HostEvent::PreviewFinished { status, reason, .. }) if status != "completed" => {
                    panic!("real preview rejected: {status}/{reason}");
                }
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        ownership.end_session("visible-panel");
        runtime.shutdown();
        let output = output.expect("real Manager must publish the machine translation result");
        std::fs::write(root.join("result.txt"), &output).unwrap();
        assert!(
            output.contains("MyMemory") && output.contains("你好"),
            "unexpected machine result: {output}"
        );
        assert!(
            !ownership.has_owners(),
            "preview must not leave request ownership after transport closes"
        );
        eprintln!(
            "PASS real Electron -> MyMemory -> Rust panel result: {output}; evidence={}",
            root.display()
        );
    }

    #[test]
    #[ignore = "spawns an owned fake Manager to verify cancellation during a pending preview"]
    fn slow_preview_does_not_block_cancel_commands() {
        if std::env::var_os("WT_ASYNC_PREVIEW_CHILD").is_some() {
            let root = std::path::PathBuf::from(std::env::var_os("WT_ASYNC_PREVIEW_ROOT").unwrap());
            let pipe = std::env::var("WEBTOOLS_NATIVE_PIPE").unwrap();
            let mut client =
                webtools_ipc::Connection::connect(&pipe, Duration::from_secs(5)).unwrap();
            client.request(&webtools_ipc::Envelope::new("hello", serde_json::json!({
                "processId":std::process::id(), "capabilities":["electron-host-lifecycle-v1"]
            })), Duration::from_secs(3)).unwrap();
            let ownership = client
                .request(
                    &webtools_ipc::Envelope::new(
                        "electron-host-ownership-get",
                        serde_json::json!({}),
                    ),
                    Duration::from_secs(3),
                )
                .unwrap();
            client
                .request(
                    &webtools_ipc::Envelope::new(
                        "electron-host-ready",
                        serde_json::json!({
                            "ownershipRevision":ownership.result.unwrap()["revision"]
                        }),
                    ),
                    Duration::from_secs(3),
                )
                .unwrap();
            let mut preview = None;
            loop {
                let message = match client.poll(Duration::from_millis(50)) {
                    Ok(Some(message)) => message,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                if message.kind == "host-ownership-sync" {
                    if client
                        .reply(&message, true, Some(serde_json::json!({"exiting":false})))
                        .is_err()
                    {
                        break;
                    }
                } else if message.kind == "feature-invoke" {
                    preview = Some(message);
                    std::fs::write(root.join("preview-received"), "pending").unwrap();
                } else if message.kind == "feature-result-cancel-v1" {
                    client.reply(&message, true, None).unwrap();
                    if let Some(original) = preview.take() {
                        assert_eq!(message.payload["requestId"], original.payload["requestId"]);
                        client.reply(&original, true, Some(serde_json::json!({"requestId":original.payload["requestId"],"status":"cancelled","reasonCode":"cancelled"}))).unwrap();
                    }
                    std::fs::write(
                        root.join("cancel-received"),
                        "cancelled before provider completed",
                    )
                    .unwrap();
                }
            }
            return;
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.tmp/preview-cancel")
            .join(webtools_ipc::new_request_id());
        std::fs::create_dir_all(&root).unwrap();
        std::env::set_var("WT_ASYNC_PREVIEW_CHILD", "1");
        std::env::set_var("WT_ASYNC_PREVIEW_ROOT", &root);
        let ownership = webtools_ipc::HostOwnership::default();
        ownership.begin_session("visible-panel");
        let (events, _receiver) = mpsc::channel();
        let runtime = HostRuntime::start(
            std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            vec![
                "--ignored".into(),
                "--exact".into(),
                "host_runtime::tests::slow_preview_does_not_block_cancel_commands".into(),
                "--nocapture".into(),
            ],
            Duration::from_secs(30),
            events,
            ownership.clone(),
            Arc::new(Mutex::new(webtools_ipc::state::LauncherStateStore::memory())),
            webtools_ipc::projection_cache::ProjectionCache::memory(),
        );
        let request_id = webtools_ipc::new_request_id();
        runtime
            .handle()
            .send(HostCommand::preview_translation(
                "Hello world".into(),
                request_id.clone(),
            ))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join("preview-received").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::env::remove_var("WT_ASYNC_PREVIEW_CHILD");
        std::env::remove_var("WT_ASYNC_PREVIEW_ROOT");
        let received = root.join("preview-received").exists();
        ownership.begin_session("cancel-control");
        runtime
            .handle()
            .send(HostCommand::CancelResult {
                request_id,
                plugin: "webtools.translation".into(),
                feature: "translate-text".into(),
                session_id: "cancel-control".into(),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !root.join("cancel-received").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let cancelled = root.join("cancel-received").exists();
        runtime.shutdown();
        ownership.end_session("visible-panel");
        assert!(
            received,
            "fake Manager must receive the actual preview request"
        );
        assert!(
            cancelled,
            "cancel command was queued behind the pending provider response"
        );
        assert!(
            !ownership.has_owners(),
            "cancelled preview/control ownership must be released"
        );
        eprintln!(
            "PASS pending preview cancelled before provider completion; evidence={}",
            root.display()
        );
    }
    #[test]
    fn same_row_count_with_new_revision_or_session_is_forwarded() {
        let mut seen = None;
        let mut projection = webtools_ipc::projection::Projection {
            host_session_id: "a".into(),
            revision: 1,
            features: vec![],
        };
        assert!(projection_changed(&mut seen, &projection));
        assert!(!projection_changed(&mut seen, &projection));
        projection.revision = 2;
        assert!(projection_changed(&mut seen, &projection));
        projection.host_session_id = "b".into();
        assert!(projection_changed(&mut seen, &projection));
    }

    #[test]
    fn oversized_file_selection_is_rejected_without_sending_or_leaking_ownership() {
        use webtools_ipc::projection::{ContextKind, Selection};
        let ownership = webtools_ipc::HostOwnership::default();
        let id = webtools_ipc::new_request_id();
        ownership.begin_session(&id);
        let command = HostCommand::invoke_launcher_with_selection("test.plugin".into(), "open".into(), Selection {
            kind: ContextKind::Files,
            source: "explorer-selection".into(),
            text: None,
            items: (0..65).map(|i| (ContextKind::Files, format!(r"C:\test\{i}.txt"))).collect(),
        }).with_request_ownership(Some(id.clone()));
        let pipe = format!("WebTools.reject.{}", webtools_ipc::new_request_id());
        let server = webtools_ipc::PipeServer::bind(&pipe).unwrap();
        let manager = std::thread::spawn(move || {
            let mut client = webtools_ipc::Connection::connect(&pipe, Duration::from_secs(2)).unwrap();
            let message = client.next_event(Duration::from_secs(2)).unwrap().unwrap();
            assert_eq!(message.kind, "host-ownership-sync");
            client.reply(&message, true, Some(serde_json::json!({"exiting":false}))).unwrap();
            assert_eq!(message.payload["requests"], serde_json::json!([]));
            assert_eq!(message.payload["sessionIds"], serde_json::json!([]));
        });
        let mut session = webtools_ipc::HostSession::with_ownership(server.accept().unwrap(),
            webtools_ipc::state::LauncherStateStore::memory(), ownership.clone());
        let (events, receiver) = mpsc::channel();
        run(command, &mut session, &ownership, &events).unwrap();
        manager.join().unwrap();
        assert!(!ownership.has_owners());
        assert!(matches!(receiver.try_recv(), Ok(HostEvent::SessionEnded(value)) if value == id));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn disconnect_after_delivery_of_64_items_releases_request_ownership() {
        use webtools_ipc::projection::{ContextKind, Selection};
        let pipe = format!("WebTools.drop.{}", webtools_ipc::new_request_id());
        let server = webtools_ipc::PipeServer::bind(&pipe).unwrap();
        let manager = std::thread::spawn(move || {
            let mut client = webtools_ipc::Connection::connect(&pipe, Duration::from_secs(2)).unwrap();
            for _ in 0..2 {
                let sync = client.next_event(Duration::from_secs(2)).unwrap().unwrap();
                assert_eq!(sync.kind, "host-ownership-sync");
                client.reply(&sync, true, Some(serde_json::json!({"exiting":false}))).unwrap();
            }
            let message = client.next_event(Duration::from_secs(2)).unwrap().unwrap();
            assert_eq!(message.kind, "feature-invoke");
            assert_eq!(message.payload["context"]["items"].as_array().unwrap().len(), 64);
            // Drop the pipe without acknowledging the delivered command.
        });
        let ownership = webtools_ipc::HostOwnership::default();
        let mut session = webtools_ipc::HostSession::with_ownership(server.accept().unwrap(),
            webtools_ipc::state::LauncherStateStore::memory(), ownership.clone());
        let selection = Selection::items((0..64)
            .map(|i| (ContextKind::Files, format!(r"C:\test\{i}.txt"))).collect());
        let command = HostCommand::invoke_launcher_with_selection("test.plugin".into(), "open".into(), selection)
            .with_request_ownership(None);
        let (events, _) = mpsc::channel();
        assert!(run(command, &mut session, &ownership, &events).is_err());
        manager.join().unwrap();
        assert!(!ownership.has_owners());
    }

    #[test]
    fn invoke_ack_releases_only_the_transferred_session_on_success_or_failure() {
        for accepted in [true, false] {
            let ownership = webtools_ipc::HostOwnership::default();
            let previous = webtools_ipc::new_request_id();
            let reopened = webtools_ipc::new_request_id();
            ownership.begin_session(&previous);
            ownership.begin_session(&reopened);
            let command = HostCommand::invoke_launcher("test.plugin".into(), "open".into(), None)
                .with_request_ownership(Some(previous.clone()));
            let pipe = format!("WebTools.lifecycle.{}", webtools_ipc::new_request_id());
            let server = webtools_ipc::PipeServer::bind(&pipe).unwrap();
            let expected = reopened.clone();
            let manager = std::thread::spawn(move || {
                let mut client =
                    webtools_ipc::Connection::connect(&pipe, Duration::from_secs(2)).unwrap();
                let mut snapshots = vec![];
                for _ in 0..5 {
                    let message = client.next_event(Duration::from_secs(2)).unwrap().unwrap();
                    if message.kind == "host-ownership-sync" {
                        snapshots.push(message.payload.clone());
                        client
                            .reply(&message, true, Some(serde_json::json!({"exiting":false})))
                            .unwrap();
                    } else {
                        assert_eq!(message.kind, "feature-invoke");
                        client.reply(&message, accepted, Some(serde_json::json!({
                            "requestId": message.payload["requestId"],
                            "status": if accepted { "accepted" } else { "failed" },
                            "reasonCode": if accepted { "accepted" } else { "dispatch-failed" },
                        }))).unwrap();
                    }
                }
                let final_snapshot = snapshots.last().unwrap();
                assert_eq!(final_snapshot["sessionIds"], serde_json::json!([expected]));
                assert_eq!(final_snapshot["requests"], serde_json::json!([]));
            });
            let connection = server.accept().unwrap();
            let mut session = webtools_ipc::HostSession::with_ownership(
                connection,
                webtools_ipc::state::LauncherStateStore::memory(),
                ownership.clone(),
            );
            let (events, receiver) = mpsc::channel();
            run(command, &mut session, &ownership, &events).unwrap();
            if accepted {
                assert!(matches!(
                    receiver.recv().unwrap(),
                    HostEvent::FeatureLaunched { plugin, feature }
                        if plugin == "test.plugin" && feature == "open"
                ));
            }
            assert!(
                matches!(receiver.recv().unwrap(), HostEvent::SessionEnded(id) if id == previous)
            );
            assert!(receiver.try_recv().is_err());
            assert!(
                ownership.has_owners(),
                "reopened native surface must still own Manager"
            );
            ownership.end_session(&reopened);
            assert!(
                !ownership.has_owners(),
                "transferred session/request must be released after any ack"
            );
            manager.join().unwrap();
        }
    }
}

pub struct HostRuntime {
    mcp_dispatch: Arc<Mutex<McpDispatch>>,
    mcp_handler: McpHandlerSlot,
    tx: Sender<HostCommand>,
    thread: Option<std::thread::JoinHandle<()>>,
    cancelled: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    connection_generation: Arc<AtomicU64>,
    electron_pid: Arc<AtomicU32>,
}

impl HostRuntime {
    /// Binds the pipe and spawns the manager; the manager connects on its own.
    pub fn start(
        exe: String,
        args: Vec<String>,
        idle_trim: Duration,
        events: Sender<HostEvent>,
        ownership: webtools_ipc::HostOwnership,
        launcher_state: Arc<Mutex<webtools_ipc::state::LauncherStateStore>>,
        projection_cache: webtools_ipc::projection_cache::ProjectionCache,
    ) -> Self {
        Self::start_with_grace(
            exe,
            args,
            idle_trim,
            Duration::ZERO,
            events,
            ownership,
            launcher_state,
            projection_cache,
        )
    }

    /// 启动 Manager 监管线程，并透传 Electron 空闲宽限期。
    pub fn start_with_grace(
        exe: String,
        args: Vec<String>,
        idle_trim: Duration,
        idle_grace: Duration,
        events: Sender<HostEvent>,
        ownership: webtools_ipc::HostOwnership,
        launcher_state: Arc<Mutex<webtools_ipc::state::LauncherStateStore>>,
        projection_cache: webtools_ipc::projection_cache::ProjectionCache,
    ) -> Self {
        Self::start_with_options(
            exe,
            args,
            idle_trim,
            idle_grace,
            None,
            Arc::new(AtomicBool::new(false)),
            events,
            ownership,
            launcher_state,
            projection_cache,
        )
    }

    /// 启动 Manager 监管线程，支持透传空闲宽限期、冷启动首屏提示与后台预读取消句柄。
    pub fn start_with_options(
        exe: String,
        args: Vec<String>,
        idle_trim: Duration,
        idle_grace: Duration,
        initial_surface_hint: Option<&'static str>,
        prefetch_cancelled: Arc<AtomicBool>,
        events: Sender<HostEvent>,
        ownership: webtools_ipc::HostOwnership,
        launcher_state: Arc<Mutex<webtools_ipc::state::LauncherStateStore>>,
        projection_cache: webtools_ipc::projection_cache::ProjectionCache,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(false));
        let connection_generation = Arc::new(AtomicU64::new(0));
        let electron_pid = Arc::new(AtomicU32::new(0));
        let test_cooldown=std::env::var("WT_MCP_ACCEPTANCE_COOLDOWN_MS").ok();
        let cooldown=crate::mcp_dispatch::acceptance_cooldown(std::env::var_os("WT_PROFILE_ROOT").is_some(),std::env::var("WT_MCP_GATEWAY_ACCEPTANCE").as_deref()==Ok("1"),test_cooldown.as_deref());
        let mcp_dispatch=Arc::new(Mutex::new(McpDispatch::new(ownership.clone(),cooldown)));
        let mcp_handler:McpHandlerSlot=Arc::new(Mutex::new(None));
        let dispatch_thread=mcp_dispatch.clone(); let handler_thread=mcp_handler.clone();
        let stop = cancelled.clone();
        let connected_thread = connected.clone();
        let connection_generation_thread = connection_generation.clone();
        let electron_pid_thread = electron_pid.clone();
        let schedule_path = crate::config::profile_root().join("plugin-scheduled-tasks.json");
        let schedules = match webtools_ipc::scheduled_tasks::ScheduledTasks::load(&schedule_path, webtools_ipc::scheduled_tasks::now_ms()) {
            Ok(store) => Some(Arc::new(Mutex::new(store))),
            Err(error) => { eprintln!("host: scheduled tasks unavailable: {error}"); None }
        };
        if let Some(store) = schedules.clone() {
            let schedule_tx = tx.clone(); let schedule_stop = stop.clone(); let schedule_ownership = ownership.clone();
            std::thread::spawn(move || {
                while !schedule_stop.load(Ordering::SeqCst) {
                    let due = store.lock().unwrap().take_due(webtools_ipc::scheduled_tasks::now_ms());
                    match due {
                        Ok(tasks) => for task in tasks {
                            let owner = format!("scheduled-task-{}", webtools_ipc::new_request_id());
                            schedule_ownership.begin_session(&owner);
                            if schedule_tx.send(HostCommand::ScheduledTask { task, store: store.clone(), owner: owner.clone() }).is_err() {
                                schedule_ownership.end_session(&owner); return;
                            }
                        },
                        Err(error) => eprintln!("host: schedule tick failed: {error}"),
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
        }
        let thread = std::thread::spawn(move || {
            supervise(
                exe,
                args,
                idle_trim,
                idle_grace,
                initial_surface_hint,
                prefetch_cancelled,
                rx,
                events,
                stop,
                connected_thread.clone(),
                connection_generation_thread,
                electron_pid_thread.clone(),
                ownership,
                launcher_state,
                projection_cache,
                schedules,
                dispatch_thread,
                handler_thread,
            );
            electron_pid_thread.store(0, Ordering::SeqCst);
            connected_thread.store(false, Ordering::SeqCst);
        });
        Self {
            mcp_dispatch,
            mcp_handler,
            tx,
            thread: Some(thread),
            cancelled,
            connected,
            connection_generation,
            electron_pid,
        }
    }

    pub fn handle(&self) -> Sender<HostCommand> {
        self.tx.clone()
    }
    pub fn electron_pid(&self) -> Option<u32> {
        let pid = self.electron_pid.load(Ordering::SeqCst);
        (pid != 0).then_some(pid)
    }
    pub fn mcp_dispatch(&self)->Arc<Mutex<McpDispatch>> { self.mcp_dispatch.clone() }
    pub fn set_mcp_handler(&self,handler:webtools_ipc::session::McpHandler) { *self.mcp_handler.lock().unwrap()=Some(handler); }

    pub fn is_finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_some_and(|thread| thread.is_finished())
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst) && !self.is_finished()
    }

    /// Queue a one-shot toggle only for the currently live Manager link.
    /// Like focus requests, this must never be replayed after a reconnect.
    pub fn toggle_current_temporary_window(&self) -> bool {
        if !self.is_connected() {
            return false;
        }
        let generation = self.connection_generation.load(Ordering::SeqCst);
        if !self.is_connected() {
            return false;
        }
        self.tx
            .send(HostCommand::ToggleCurrentTemporaryWindow {
                connection_generation: generation,
            })
            .is_ok()
    }

    /// Graceful stop: tells the thread to shut down the manager cleanly and waits for it.
    pub fn shutdown(mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
    fn stop(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.connected.store(false, Ordering::SeqCst);
        let _ = self.tx.send(HostCommand::Shutdown);
    }
}

impl Drop for HostRuntime {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One live link: manager process + pipe session.
struct Link {
    host: webtools_ipc::HostProcess,
    session: webtools_ipc::HostSession,
}

/// 优先通过管道通知 Electron Manager 协作退出，超时后再强制清理进程树。
fn graceful_shutdown_link(link: &mut Link) {
    if link.session.shutdown_manager(Duration::from_millis(800)).is_ok() {
        let _ = link.host.wait_for_exit_timeout(Duration::from_millis(1500));
    }
    link.host.kill();
}

/// 当所有权已归零或重试彻底耗尽时，清理作废的待执行命令并释放其绑定的会话所有权，
/// 避免监管循环空转、误重放旧命令或泄漏 UI 层的 pending_handoff。
fn discard_pending_command(
    command: HostCommand,
    ownership: &webtools_ipc::HostOwnership,
    events: &Sender<HostEvent>,
    reason: &str,
) {
    match command {
        HostCommand::Shutdown | HostCommand::SyncOwnership | HostCommand::McpWake => {}
        HostCommand::ToggleCurrentTemporaryWindow { .. } => {
            notify_toggle(events, false);
        }
        HostCommand::OpenPage {
            end_session_after, ..
        }
        | HostCommand::Invoke {
            end_session_after, ..
        }
        | HostCommand::Translation {
            end_session_after, ..
        } => {
            if let Some(id) = end_session_after {
                ownership.end_session(&id);
                let _ = events.send(HostEvent::SessionEnded(id));
            }
        }
        HostCommand::CancelResult { session_id, .. } => {
            ownership.end_session(&session_id);
            let _ = events.send(HostEvent::SessionEnded(session_id));
        }
        HostCommand::ScheduledTask { task, store, owner } => {
            let _ = store.lock().unwrap().record_result(
                &task.plugin_id,
                &task.code,
                Some(reason.to_string()),
            );
            ownership.end_session(&owner);
        }
        HostCommand::PreviewTranslation { request_id, .. } => {
            let _ = events.send(HostEvent::PreviewFinished {
                request_id,
                status: "failed".into(),
                reason: reason.into(),
            });
        }
        HostCommand::AIConsentDecision { .. } => {}
    }
}

/// 在冷启动 spawn Electron 前，把队列头部多余的 `SyncOwnership` 折叠掉，
/// 尽量取到紧随其后的首条真实业务命令，以便推导 `WEBTOOLS_INITIAL_SURFACE`。
/// 若遇到 `Shutdown` 返回 `true` 通知外层退出。
fn coalesce_pending_before_spawn(
    pending: &mut Option<HostCommand>,
    rx: &Receiver<HostCommand>,
    events: &Sender<HostEvent>,
) -> bool {
    while pending.is_none() || matches!(pending.as_ref(), Some(HostCommand::SyncOwnership)) {
        match rx.try_recv() {
            Ok(HostCommand::Shutdown) => return true,
            Ok(HostCommand::SyncOwnership) => {
                *pending = Some(HostCommand::SyncOwnership);
            }
            Ok(HostCommand::ToggleCurrentTemporaryWindow { .. }) => {
                notify_toggle(events, false);
            }
            Ok(command) => {
                *pending = Some(command);
                break;
            }
            Err(_) => break,
        }
    }
    false
}

/// 判定冷启动命令是否适合提示 Electron 边建连边预建隐藏 Manager 窗口。
pub(crate) fn initial_surface_hint_for_command(command: &HostCommand) -> Option<&'static str> {
    if matches!(
        command,
        HostCommand::OpenPage { section, .. } if *section != "translate"
    ) {
        Some("manager")
    } else {
        None
    }
}

fn supervise(
    exe: String,
    args: Vec<String>,
    idle_trim: Duration,
    idle_grace: Duration,
    mut initial_surface_hint: Option<&'static str>,
    prefetch_cancelled: Arc<AtomicBool>,
    rx: Receiver<HostCommand>,
    events: Sender<HostEvent>,
    cancelled: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    connection_generation: Arc<AtomicU64>,
    electron_pid: Arc<AtomicU32>,
    ownership: webtools_ipc::HostOwnership,
    launcher_state: Arc<Mutex<webtools_ipc::state::LauncherStateStore>>,
    projection_cache: webtools_ipc::projection_cache::ProjectionCache,
    schedules: Option<Arc<Mutex<webtools_ipc::scheduled_tasks::ScheduledTasks>>>,
    mcp_dispatch: Arc<Mutex<McpDispatch>>,
    mcp_handler: McpHandlerSlot,
) {
    let mut attempt: u32 = 0;
    let mut pending: Option<HostCommand> = None;
    loop {
        mcp_dispatch.lock().unwrap().tick(Instant::now());
        if cancelled.load(Ordering::SeqCst) {
            return;
        }
        if pending.is_none() && ownership.has_owners() {
            if let Ok(command) = rx.try_recv() { pending = Some(command); }
        }
        if matches!(pending.as_ref(), Some(HostCommand::Shutdown)) { return; }
        if !ownership.has_owners() {
            if let Some(stale) = pending.take() {
                if matches!(stale, HostCommand::Shutdown) {
                    return;
                }
                discard_pending_command(stale, &ownership, &events, "session-cancelled");
            }
            match wait_for_command(&rx, &ownership, &cancelled, &events) {
                Some(HostCommand::Shutdown) | None => return,
                Some(HostCommand::SyncOwnership) if !ownership.has_owners() => continue,
                Some(HostCommand::ToggleCurrentTemporaryWindow { .. }) => {
                    notify_toggle(&events, false);
                    continue;
                }
                Some(command) => {
                    if ownership.has_owners() {
                        pending = Some(command);
                    } else {
                        discard_pending_command(command, &ownership, &events, "session-cancelled");
                        continue;
                    }
                }
            }
        }
        if attempt > 0 {
            let retry = attempt - 1;
            let _ = events.send(HostEvent::Reconnecting { attempt: retry });
            eprintln!("host: reconnecting attempt {retry}");
            let retry_deadline=Instant::now()+Duration::from_millis(400 * attempt as u64);
            while Instant::now()<retry_deadline && !cancelled.load(Ordering::SeqCst) {
                mcp_dispatch.lock().unwrap().tick(Instant::now());
                if !ownership.has_owners() { break; }
                std::thread::sleep(Duration::from_millis(5));
            }
            if !ownership.has_owners() {
                if let Some(stale) = pending.take() {
                    if matches!(stale, HostCommand::Shutdown) {
                        return;
                    }
                    discard_pending_command(stale, &ownership, &events, "session-cancelled");
                }
                attempt = 0;
                continue;
            }
        }
        if coalesce_pending_before_spawn(&mut pending, &rx, &events) {
            return;
        }
        let surface_hint = pending
            .as_ref()
            .and_then(initial_surface_hint_for_command)
            .or_else(|| initial_surface_hint.take());
        // 只要真正开始拉起 Electron，就立即中止后台缓存预读线程，避免抢盘。
        prefetch_cancelled.store(true, Ordering::Relaxed);
        let Some(mut link) = open_link(
            &exe,
            &args,
            idle_grace,
            surface_hint,
            attempt,
            &cancelled,
            &events,
            ownership.clone(),
            launcher_state.clone(),
            schedules.clone(),
            mcp_dispatch.clone(),
            mcp_handler.clone(),
        ) else {
            connected.store(false, Ordering::SeqCst);
            crate::clipboard_history::set_subscription_enabled(false);
            if !ownership.has_owners() {
                if let Some(stale) = pending.take() {
                    if matches!(stale, HostCommand::Shutdown) {
                        return;
                    }
                    discard_pending_command(stale, &ownership, &events, "session-cancelled");
                }
                attempt = 0;
                continue;
            }
            attempt += 1;
            if attempt >= MAX_ATTEMPTS {
                if mcp_dispatch.lock().unwrap().has_work() {
                    mcp_dispatch.lock().unwrap().disconnect();
                    if matches!(pending.as_ref(), Some(HostCommand::McpWake)) {
                        pending = None;
                    }
                    attempt = 0;
                    continue;
                }
                eprintln!("host: manager never started after {MAX_ATTEMPTS} attempts");
                if let Some(failed) = pending.take() {
                    if matches!(failed, HostCommand::Shutdown) {
                        return;
                    }
                    discard_pending_command(
                        failed,
                        &ownership,
                        &events,
                        "Electron Host did not start after bounded retries",
                    );
                }
                let _ = events.send(HostEvent::Disconnected("manager did not start".into()));
                // A new session can arrive as soon as the failure event is delivered.
                // Require a fresh command before retrying, even if owners remain.
                attempt = 0;
                pending = wait_for_command(&rx, &ownership, &cancelled, &events);
                if pending.is_none() { return; }
            }
            continue;
        };
        let link_generation = connection_generation
            .fetch_add(1, Ordering::SeqCst)
            .wrapping_add(1);
        electron_pid.store(link.host.pid(), Ordering::SeqCst);
        connected.store(true, Ordering::SeqCst);
        let _ = events.send(HostEvent::Connected);
        let connected_at = Instant::now();
        let mut last_activity = Instant::now();
        let mut trimmed = false;
        let mut projection_seen = None;
        let mut websites_seen = None;
        let mut lost = String::new();
        if let Some(command) = pending.take() {
            match command {
                HostCommand::Shutdown => {
                    graceful_shutdown_link(&mut link);
                    return;
                }
                HostCommand::ToggleCurrentTemporaryWindow { .. } => {
                    notify_toggle(&events, false);
                }
                command => {
                    if let Err(error) = run(command.clone(), &mut link.session, &ownership, &events)
                    {
                        lost = error.to_string();
                        // Delivery is uncertain. A new connection synchronizes ownership
                        // itself, but must never execute the same user action twice.
                        discard_pending_command(command, &ownership, &events, &lost);
                    } else {
                        attempt = 0;
                    }
                }
            }
        }
        let mut publish_state = true;
        'connected: while lost.is_empty() {
            if cancelled.load(Ordering::SeqCst) {
                graceful_shutdown_link(&mut link);
                return;
            }
            // A busy command queue must not starve the pipe, and a burst from
            // the Manager must still leave room for the next local command.
            let mut pipe_active = false;
            for _ in 0..PIPE_MESSAGES_PER_TURN {
                match link.session.pump(Duration::ZERO) {
                    Ok(false) => break,
                    Ok(true) => pipe_active = true,
                    Err(error) => {
                        lost = error.to_string();
                        break 'connected;
                    }
                }
                if link.session.closing {
                    break;
                }
            }
            if publish_state || pipe_active {
                forward_features(
                    &mut link.session,
                    &events,
                    &mut projection_seen,
                    &projection_cache,
                );
                forward_websites(&link.session, &events, &mut websites_seen);
                forward_results(&mut link.session, &events);
                publish_state = false;
            }
            if let Err(error) = forward_completed_previews(&mut link.session, &events) {
                lost = error.to_string();
                break;
            }
            forward_confirmations(&mut link.session, &events);
            // 非阻塞排空常驻剪贴板变更推送（仅在存在 Electron 订阅者时有数据）
            for entry in crate::clipboard_history::drain_pending_events() {
                if let Err(error) = link.session.send_clipboard_changed(entry) {
                    lost = error.to_string();
                    break 'connected;
                }
            }
            if link.session.closing {
                break;
            }
            let wait = if pipe_active {
                Duration::ZERO
            } else {
                PIPE_POLL_INTERVAL
            };
            match rx.recv_timeout(wait) {
                Ok(HostCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                    graceful_shutdown_link(&mut link);
                    eprintln!("host: stopped");
                    return;
                }
                Ok(command) => {
                    if let HostCommand::ToggleCurrentTemporaryWindow {
                        connection_generation: requested_generation,
                    } = &command
                    {
                        if *requested_generation != link_generation {
                            notify_toggle(&events, false);
                            continue;
                        }
                    }
                    if let Err(error) = run(command.clone(), &mut link.session, &ownership, &events)
                    {
                        lost = error.to_string();
                        if !matches!(
                            &command,
                            HostCommand::ToggleCurrentTemporaryWindow { .. }
                        ) {
                            discard_pending_command(command, &ownership, &events, &lost);
                        }
                        break;
                    }
                    attempt = 0;
                    last_activity = Instant::now();
                    trimmed = false;
                    // A local request can dispatch incoming messages while
                    // waiting for its own acknowledgement.
                    publish_state = !matches!(&command, HostCommand::McpWake);
                    if link.session.closing {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if !trimmed && last_activity.elapsed() > idle_trim {
                        link.host.trim_working_set();
                        trimmed = true;
                        eprintln!("host: idle {:?}, working set trimmed", idle_trim);
                    }
                }
            }
        }
        connected.store(false, Ordering::SeqCst);
        crate::clipboard_history::set_subscription_enabled(false);
        let manager_requested_exit = link.session.closing;
        if manager_requested_exit {
            // An ownership-sync acknowledgement may announce exiting before
            // Electron's before-quit handler asks us to acknowledge closing.
            // Keep servicing that handshake while it completes its normal exit,
            // with a strict upper bound so a hung Electron process cannot stall supervision.
            let exit_deadline = Instant::now() + Duration::from_secs(3);
            while link.host.is_running() && Instant::now() < exit_deadline {
                if link.session.pump(Duration::from_millis(20)).is_err() {
                    break;
                }
            }
            if let Err(error) = link.host.wait_for_exit_timeout(Duration::from_secs(2)) {
                eprintln!("host: Manager exit wait timed out or failed: {error}");
            }
        }
        link.host.kill();
        if manager_requested_exit {
            mcp_dispatch.lock().unwrap().idle_exit(&link.session.take_undelivered_mcp_calls());
        } else { mcp_dispatch.lock().unwrap().disconnect(); }
        if manager_requested_exit || !ownership.has_owners() {
            attempt = 0;
            if !ownership.has_owners() {
                if let Some(stale) = pending.take() {
                    if matches!(stale, HostCommand::Shutdown) {
                        return;
                    }
                    discard_pending_command(stale, &ownership, &events, "session-cancelled");
                }
            } else if matches!(pending.as_ref(), Some(HostCommand::SyncOwnership)) {
                pending = None;
            }
            continue;
        }
        eprintln!("host: pipe lost ({lost})");
        let _ = events.send(HostEvent::Disconnected(lost));
        if connected_at.elapsed() >= Duration::from_secs(30) {
            attempt = 0;
        }
        attempt += 1;
        if attempt >= MAX_ATTEMPTS {
            eprintln!("host: reconnect attempts exhausted");
            if let Some(failed) = pending.take() {
                if matches!(failed, HostCommand::Shutdown) {
                    return;
                }
                discard_pending_command(
                    failed,
                    &ownership,
                    &events,
                    "reconnect attempts exhausted",
                );
            }
            let _ = events.send(HostEvent::Disconnected(
                "reconnect attempts exhausted".into(),
            ));
            attempt = 0;
            pending = wait_for_command(&rx, &ownership, &cancelled, &events);
            if pending.is_none() { return; }
        }
    }
}

fn wait_for_command(
    rx: &Receiver<HostCommand>,
    ownership: &webtools_ipc::HostOwnership,
    cancelled: &AtomicBool,
    events: &Sender<HostEvent>,
) -> Option<HostCommand> {
    loop {
        if cancelled.load(Ordering::SeqCst) {
            return None;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(HostCommand::Shutdown) => return Some(HostCommand::Shutdown),
            Ok(HostCommand::ToggleCurrentTemporaryWindow { .. }) => {
                notify_toggle(events, false);
            }
            Ok(HostCommand::SyncOwnership) if !ownership.has_owners() => {}
            Ok(command) if ownership.has_owners() => return Some(command),
            Ok(command) => {
                discard_pending_command(command, ownership, events, "session-cancelled");
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// Binds a fresh pipe, spawns the manager and completes the hello handshake.
fn open_link(
    exe: &str,
    args: &[String],
    idle_grace: Duration,
    initial_surface_hint: Option<&'static str>,
    attempt: u32,
    cancelled: &Arc<AtomicBool>,
    events: &Sender<HostEvent>,
    ownership: webtools_ipc::HostOwnership,
    launcher_state: Arc<Mutex<webtools_ipc::state::LauncherStateStore>>,
    schedules: Option<Arc<Mutex<webtools_ipc::scheduled_tasks::ScheduledTasks>>>,
    mcp_dispatch: Arc<Mutex<McpDispatch>>,
    mcp_handler: McpHandlerSlot,
) -> Option<Link> {
    let started = Instant::now();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let digits = format!("{nanos:x}");
    let run_id = format!(
        "{}{attempt}",
        digits[digits.len().saturating_sub(10)..].to_string()
    );
    let temp_root = crate::config::profile_root().join("runtime");
    if let Err(error) = std::fs::create_dir_all(&temp_root) {
        eprintln!("host: failed to create runtime dir {}: {error}", temp_root.display());
        return None;
    }
    let pipe = format!("WebTools.NativeHost.Manager.v1.Phase4E.{run_id}");
    let profile = temp_root.join("wt-manager-profile");
    if let Err(error) = std::fs::create_dir_all(&profile) {
        eprintln!("host: failed to create manager profile dir {}: {error}", profile.display());
        return None;
    }

    let server = match webtools_ipc::PipeServer::bind(&pipe) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("host: failed to bind pipe {pipe}: {error}");
            return None;
        }
    };
    let options = webtools_ipc::HostOptions {
        exe: exe.into(),
        args: args.to_vec(),
        pipe: pipe.clone(),
        token: None,
        profile,
        trace_dir: None,
        temp_dir: Some(temp_root),
        idle_grace_ms: Some(idle_grace.as_millis() as u64),
        initial_surface_hint,
    };
    crate::startup::trace_window("electron-spawn-start", None, None);
    let mut host = match webtools_ipc::HostProcess::launch(&options) {
        Ok(host) => host,
        Err(error) => {
            eprintln!("host: failed to launch Manager {}: {error}", options.exe.display());
            return None;
        }
    };
    let spawned = started.elapsed();
    crate::startup::trace_window("electron-spawned", None, Some(host.pid()));
    let connection = match server.accept_until_with_tick(cancelled, Duration::from_secs(20), || {
        mcp_dispatch.lock().unwrap().tick(Instant::now());
        ownership.has_owners()
    }) {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!(
                "host: pipe accept failed after {:?} (pipe={pipe}, has_owners={}, cancelled={}): {error}",
                started.elapsed(),
                ownership.has_owners(),
                cancelled.load(Ordering::SeqCst)
            );
            host.kill();
            return None;
        }
    };
    if connection.client_process_id().ok() != Some(host.pid()) {
        eprintln!("host: rejecting unexpected Manager pipe client");
        host.kill();
        return None;
    }
    let mut session =
        webtools_ipc::HostSession::with_shared_state(connection, launcher_state, ownership);
    session.set_mcp_handler(Box::new(move|kind,payload| {
        match mcp_handler.lock().unwrap().as_mut() { Some(handler)=>handler(kind,payload),None=>Err("MCP gateway unavailable".into()) }
    }));
    session.set_mcp_pump(Box::new(move|session|drive_mcp(session,&mcp_dispatch)));
    if let Some(schedules) = schedules { session.set_scheduled_tasks(schedules); }
    session.set_settings_handler(settings_handler(events.clone(), cancelled.clone()));
    session.set_panel_handler(panel_handler(events.clone(), cancelled.clone()));
    session.set_clipboard_files_handler(Box::new(|write_paths| match write_paths {
        None => Ok(crate::clipboard::read_files().unwrap_or_default()),
        Some(paths) => {
            if crate::clipboard::set_files(&paths) {
                Ok(Vec::new())
            } else {
                Err("Failed to write clipboard file paths.".into())
            }
        }
    }));
    session.set_clipboard_history_handler(Box::new(|request| match request {
        webtools_ipc::session::ClipboardHistoryRequest::SetSubscribed(enabled) => {
            crate::clipboard_history::set_subscription_enabled(enabled);
            Ok(serde_json::json!({ "subscribed": enabled }))
        }
        webtools_ipc::session::ClipboardHistoryRequest::Query {
            since_seq,
            limit,
            types,
        } => {
            // 若用户刚刚 Ctrl+C 尚未度过防抖或正在落盘，查询前按需唤醒并有界等待最多 120ms
            crate::clipboard::flush_pending_capture(Duration::from_millis(120));
            let page = crate::clipboard_history::query_global_history(
                since_seq,
                limit,
                types.as_deref(),
            );
            Ok(serde_json::json!({
                "entries": page.entries,
                "hasMore": page.has_more,
                "latestSeq": page.latest_seq,
            }))
        }
        webtools_ipc::session::ClipboardHistoryRequest::ResolveImageFile { seq } => {
            let resolved = crate::clipboard_history::resolve_global_image_file_with_thumb(seq);
            let file_name = resolved.as_ref().map(|r| r.file_name.clone());
            let thumb_file_name = resolved.as_ref().and_then(|r| r.thumb_file_name.clone());
            let images_dir = file_name
                .as_ref()
                .map(|_| crate::clipboard_history::images_dir_path().to_string_lossy().into_owned());
            Ok(serde_json::json!({
                "fileName": file_name,
                "thumbFileName": thumb_file_name,
                "imagesDir": images_dir,
            }))
        }
    }));
    session.set_input_sim_handler(Box::new(|request| match request {
        webtools_ipc::session::InputSimRequest::KeyboardTap { key, modifiers } => {
            crate::input_sim::keyboard_tap(&key, &modifiers)
                .map(|()| serde_json::json!({ "ok": true }))
                .map_err(|(code, msg)| (code.to_string(), msg))
        }
        webtools_ipc::session::InputSimRequest::TypeText { text } => {
            crate::input_sim::type_text(&text)
                .map(|()| serde_json::json!({ "ok": true }))
                .map_err(|(code, msg)| (code.to_string(), msg))
        }
        webtools_ipc::session::InputSimRequest::MouseMove { x, y } => {
            crate::input_sim::mouse_move(x, y)
                .map(|()| serde_json::json!({ "ok": true }))
                .map_err(|(code, msg)| (code.to_string(), msg))
        }
        webtools_ipc::session::InputSimRequest::MouseClick { button, double } => {
            crate::input_sim::mouse_click(&button, double)
                .map(|()| serde_json::json!({ "ok": true }))
                .map_err(|(code, msg)| (code.to_string(), msg))
        }
        webtools_ipc::session::InputSimRequest::GetCursorPoint => {
            crate::input_sim::get_cursor_point()
                .map(|(x, y)| serde_json::json!({ "x": x, "y": y }))
                .map_err(|msg| ("INPUT_ERROR".to_string(), msg))
        }
    }));
    session.set_screen_pixel_handler(Box::new(|x, y| {
        crate::input_sim::get_pixel_color(x, y)
            .map(|(r, g, b, hex)| serde_json::json!({ "hex": hex, "r": r, "g": g, "b": b, "x": x, "y": y }))
    }));
    session.set_surface_request_handler(surface_handler(events.clone(), cancelled.clone(), crate::app::pump::wake));
    let deadline = Instant::now() + Duration::from_secs(20);
    while session.hello.is_none() && !cancelled.load(Ordering::SeqCst) && Instant::now() < deadline
    {
        if session.pump(Duration::from_millis(20)).is_err() {
            break;
        }
    }
    match session.hello.as_ref() {
        Some(hello) if !cancelled.load(Ordering::SeqCst) && hello.process_id == host.pid() => eprintln!(
            "host: spawned={spawned:?} hello={:?} caps={:?}",
            started.elapsed(),
            hello.capabilities
        ),
        _ => {
            eprintln!("host: hello failed or host stopping");
            host.kill();
            return None;
        }
    }
    let uses_host_lifecycle = session.hello.as_ref().is_some_and(|hello| {
        hello
            .capabilities
            .iter()
            .any(|capability| capability == "electron-host-lifecycle-v1")
    });
    while uses_host_lifecycle
        && !session.host_ready
        && !cancelled.load(Ordering::SeqCst)
        && Instant::now() < deadline
    {
        if session.pump(Duration::from_millis(20)).is_err() {
            break;
        }
    }
    if cancelled.load(Ordering::SeqCst) || uses_host_lifecycle && !session.host_ready {
        eprintln!("host: Electron services did not become ready before dispatch");
        host.kill();
        return None;
    }
    eprintln!("host: services-ready={:?}", started.elapsed());
    Some(Link { host, session })
}

/// Reports the projected feature list once per change.
fn forward_features(
    session: &mut webtools_ipc::HostSession,
    events: &Sender<HostEvent>,
    seen: &mut Option<(String, i64)>,
    projection_cache: &webtools_ipc::projection_cache::ProjectionCache,
) {
    let Some(projection) = session.projection() else {
        return;
    };
    if !projection_changed(seen, projection) {
        return;
    }
    if std::env::var("WT_PANEL_DEBUG").is_ok() {
        for row in &projection.features {
            let contexts: Vec<String> = row
                .accepted_contexts
                .iter()
                .map(|rule| format!("{:?}:{}", rule.kind, rule.sources.join("|")))
                .collect();
            eprintln!(
                "feature {}/{} [{}] contexts=[{}]",
                row.plugin_id,
                row.feature_id,
                row.title,
                contexts.join(", ")
            );
        }
    }
    let _ = events.send(HostEvent::Features(projection.features.clone()));
    if let Err(error) = projection_cache.save(projection) {
        eprintln!("host: feature projection cache save failed: {error}");
    }
}

/// Pushes any quick results the manager published onto the UI channel.
fn forward_results(session: &mut webtools_ipc::HostSession, events: &Sender<HostEvent>) {
    for result in session.take_results() {
        let _ = events.send(HostEvent::Result {
            request_id: result.request_id,
            plugin: result.plugin_id,
            feature: result.feature_id,
            text: result.text,
        });
    }
}

fn forward_confirmations(session: &mut webtools_ipc::HostSession, events: &Sender<HostEvent>) {
    for confirmation in session.take_confirmations() {
        let _ = events.send(HostEvent::AIConfirmation(confirmation));
    }
}

fn forward_completed_previews(
    session: &mut webtools_ipc::HostSession,
    events: &Sender<HostEvent>,
) -> webtools_ipc::Result<()> {
    let completed = session.take_completed_quick_invokes();
    if completed.is_empty() {
        return Ok(());
    }
    for (request_id, ack) in completed {
        let outcome = ack
            .result
            .as_ref()
            .and_then(|value| webtools_ipc::contract::parse_invoke_result(value, &request_id));
        let (status, reason) = outcome
            .map(|outcome| (outcome.status.to_string(), outcome.reason_code.to_string()))
            .unwrap_or_else(|| ("failed".into(), "dispatch-failed".into()));
        let _ = events.send(HostEvent::PreviewFinished {
            request_id,
            status,
            reason,
        });
    }
    session.sync_ownership()?;
    Ok(())
}

fn forward_websites(
    session: &webtools_ipc::HostSession,
    events: &Sender<HostEvent>,
    seen: &mut Option<serde_json::Value>,
) {
    let state = session.launcher_state_snapshot();
    let websites = state
        .get("websites")
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));
    if seen.as_ref() == Some(&websites) {
        return;
    }
    *seen = Some(websites.clone());
    let _ = events.send(HostEvent::Websites(websites));
}

fn drive_mcp(session:&mut webtools_ipc::HostSession,shared:&Arc<Mutex<McpDispatch>>)->webtools_ipc::Result<()> {
    let mut dispatch=shared.lock().unwrap(); let now=Instant::now();
    for reply in session.take_completed_mcp_calls() { dispatch.complete(reply,now); }
    let cancellations=dispatch.tick(now);
    for id in cancellations { session.begin_mcp_cancel(&id)?; }
    if !session.host_ready || session.closing { return Ok(()); }
    for request in dispatch.pending() {
        dispatch.mark_submitted(&request.call_id);
        if let Err(error)=session.begin_mcp_call(&request) {
            dispatch.complete(webtools_ipc::mcp::McpCallReply::failed(&request.call_id,"failed",&error.to_string()),now);
        }
    }
    if dispatch.needs_sync() { session.request_mcp_sync()?; }
    if dispatch.take_ownership_changed() { session.sync_ownership_async()?; }
    Ok(())
}

fn run(
    command: HostCommand,
    session: &mut webtools_ipc::HostSession,
    ownership: &webtools_ipc::HostOwnership,
    events: &Sender<HostEvent>,
) -> webtools_ipc::Result<()> {
    match command {
        HostCommand::McpWake => {},
        HostCommand::ScheduledTask { task, store, owner } => {
            // Publish the temporary owner before dispatch so Electron cannot
            // cooperatively exit between callback completion and its reply.
            let _ = session.sync_ownership();
            // No replay after an uncertain transport outcome: exactly one attempt per due tick.
            let still_exists = store.lock().unwrap().list().iter().any(|t| t.plugin_id == task.plugin_id && t.code == task.code);
            let error = if !still_exists { Some("Task cancelled before execution".into()) } else {
                match session.request(&webtools_ipc::Envelope::new("plugin-task-trigger", serde_json::json!({
                    "pluginId":task.plugin_id,"featureId":task.feature_id,"code":task.code,
                    "scheduledAtMs":task.last_run_ms,"executionId":owner,
                })), Duration::from_secs(90)) {
                    Ok(ack) if ack.ok && ack.result.as_ref().is_some_and(|r| r["success"] == true) => None,
                    Ok(ack) => {
                        if ack.result.as_ref().is_some_and(|r| r["suspended"] == true) {
                            let _ = store.lock().unwrap().suspend_plugin(&task.plugin_id, "Plugin unavailable; recreate schedules after enabling and authorizing it");
                        }
                        Some(ack.result.as_ref().and_then(|r| r["error"].as_str()).map(str::to_owned)
                            .or_else(|| ack.error.map(|e| e.message)).unwrap_or_else(|| "Scheduled callback failed".into()))
                    },
                    Err(error) => Some(error.to_string()),
                }
            };
            if let Err(error) = store.lock().unwrap().record_result(&task.plugin_id, &task.code, error) { eprintln!("host: cannot save scheduled result: {error}"); }
            ownership.end_session(&owner);
            let _ = session.sync_ownership();
        }
        HostCommand::Shutdown => {}
        HostCommand::ToggleCurrentTemporaryWindow { .. } => {
            if let Some(process_id) = session.hello.as_ref().map(|hello| hello.process_id) {
                crate::visual::allow_foreground_process(process_id);
            }
            match session.toggle_current_temporary_window() {
                Ok(handled) => {
                    notify_toggle(events, handled);
                }
                Err(error) => {
                    notify_toggle(events, false);
                    return Err(error);
                }
            }
        }
        HostCommand::SyncOwnership => {
            let ack = session.sync_ownership()?;
            if !ack.ok {
                return Err(webtools_ipc::ProtocolError::Malformed(
                    "host ownership sync rejected",
                ));
            }
        }
        HostCommand::OpenPage {
            section,
            request_id,
            end_session_after,
        } => {
            let started = Instant::now();
            let ack = session.open_page(&request_id, section)?;
            eprintln!(
                "host: open-page({section}) ok={} in {:?}",
                ack.ok,
                started.elapsed()
            );
            if let Some(id) = end_session_after {
                ownership.end_session(&id);
                let _ = session.sync_ownership()?;
                let _ = events.send(HostEvent::SessionEnded(id));
            }
        }
        HostCommand::Invoke {
            request_id,
            source,
            plugin,
            feature,
            selection,
            launcher_text,
            quick_result,
            end_session_after,
        } => {
            let started = Instant::now();
            if source == "hotkey" {
                if let Some(process_id) = session.hello.as_ref().map(|hello| hello.process_id) {
                    crate::visual::allow_foreground_process(process_id);
                }
            }
            session.set_next_active_window(crate::visual::last_active_window_json());
            let result = match selection.as_ref() {
                Some(selection)
                    if selection.kind == webtools_ipc::projection::ContextKind::Text =>
                {
                    session.feature_invoke_with_text_context(
                        &request_id,
                        &plugin,
                        &feature,
                        selection.text.as_deref().unwrap_or(""),
                        quick_result,
                        source,
                        &selection.source,
                    )
                }
                Some(selection) => {
                    session.feature_invoke_with_selection(&request_id, &plugin, &feature, selection, source)
                }
                None if launcher_text.is_some() => session.feature_invoke_with_launcher_text(
                    &request_id,
                    &plugin,
                    &feature,
                    launcher_text.as_deref().unwrap_or_default(),
                ),
                None => session.feature_invoke(&request_id, &plugin, &feature, source),
            };
            let ack = result?;
            {
                let outcome = ack.result.as_ref().and_then(|value| {
                    webtools_ipc::contract::parse_invoke_result(value, &request_id)
                });
                if ack.ok && outcome.as_ref().is_some_and(|o| o.accepted() || o.completed()) {
                    let _ = events.send(HostEvent::FeatureLaunched {
                        plugin: plugin.clone(),
                        feature: feature.clone(),
                    });
                }
                match outcome {
                    Some(outcome) => eprintln!(
                        "host: invoke({plugin}:{feature}) status={} reason={} dismiss={} in {:?}",
                        outcome.status,
                        outcome.reason_code,
                        outcome.dismiss_panel,
                        started.elapsed()
                    ),
                    None => eprintln!(
                        "host: invoke({plugin}:{feature}) ok={} in {:?} result={:?}",
                        ack.ok,
                        started.elapsed(),
                        ack.result
                    ),
                }
            }
            if let Some(id) = end_session_after {
                ownership.end_session(&id);
                let _ = session.sync_ownership()?;
                let _ = events.send(HostEvent::SessionEnded(id));
            }
        }
        HostCommand::Translation {
            request_id,
            text,
            source,
            end_session_after,
        } => {
            let started = Instant::now();
            let ack = session.translation_prefill(&request_id, &text, source)?;
            if ack.ok {
                let _ = events.send(HostEvent::FeatureLaunched {
                    plugin: "webtools.translation".into(),
                    feature: "translate-text".into(),
                });
            }
            eprintln!(
                "host: translation-prefill ok={} in {:?}",
                ack.ok,
                started.elapsed()
            );
            if let Some(id) = end_session_after {
                ownership.end_session(&id);
                let _ = session.sync_ownership()?;
                let _ = events.send(HostEvent::SessionEnded(id));
            }
        }
        HostCommand::CancelResult {
            request_id,
            plugin,
            feature,
            session_id,
        } => {
            let ack = session.cancel_quick_result(&request_id, &plugin, &feature)?;
            eprintln!("host: feature-result-cancel ok={}", ack.ok);
            ownership.end_session(&session_id);
            let _ = session.sync_ownership()?;
            let _ = events.send(HostEvent::SessionEnded(session_id));
        }
        HostCommand::AIConsentDecision {
            confirmation,
            approved,
        } => {
            let ack = session.decide_ai_confirmation(&confirmation, approved)?;
            eprintln!(
                "host: feature-ai-decision approved={approved} ok={}",
                ack.ok
            );
        }
        HostCommand::PreviewTranslation { request_id, text } => {
            if !session.begin_feature_quick_result(
                &request_id,
                "webtools.translation",
                "translate-text",
                &text,
            )? {
                let _ = events.send(HostEvent::PreviewFinished {
                    request_id,
                    status: "rejected".into(),
                    reason: "dispatch-failed".into(),
                });
            }
        }
    }
    Ok(())
}

fn notify_toggle(events: &Sender<HostEvent>, handled: bool) {
    if events.send(HostEvent::TemporaryWindowToggleHandled(handled)).is_ok() {
        crate::app::pump::wake();
    }
}

fn surface_handler(
    events: Sender<HostEvent>,
    stop: Arc<AtomicBool>,
    wake: impl Fn() + Send + 'static,
) -> webtools_ipc::session::SurfaceRequestHandler {
    Box::new(move |request| {
        if stop.load(Ordering::Acquire) { return false; }
        let (reply, received) = mpsc::sync_channel(1);
        if events.send(HostEvent::SurfaceRequest { request, reply }).is_err() {
            return false;
        }
        wake();
        // A reply wakes recv_timeout immediately. Only shutdown needs the periodic check:
        // the UI may be joining the host thread while it still owns the receiver.
        while !stop.load(Ordering::Acquire) {
            match received.recv_timeout(PIPE_POLL_INTERVAL) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Disconnected) => return false,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        false
    })
}

#[cfg(test)]
mod surface_hint_tests {
    use super::*;

    #[test]
    fn window_presented_wakes_after_enqueue_and_returns_ui_reply() {
        use webtools_ipc::session::SurfaceRequest;
        let (events, rx) = mpsc::channel();
        let (wake, wakes) = mpsc::channel();
        let mut handle = surface_handler(events, Arc::new(AtomicBool::new(false)), move || {
            wake.send(()).unwrap();
        });
        let worker = std::thread::spawn(move || handle(SurfaceRequest::WindowPresented {
            request_id: "handoff".into(), window_handle: 42, process_id: 7,
        }));
        wakes.recv_timeout(Duration::from_secs(1)).expect("UI wake before waiting for ACK");
        let HostEvent::SurfaceRequest {
            request: SurfaceRequest::WindowPresented { window_handle: 42, .. }, reply
        } = rx.try_recv().unwrap() else { panic!("missing presentation") };
        reply.send(true).unwrap();
        assert!(worker.join().unwrap());
        assert!(wakes.try_recv().is_err());
    }

    #[test]
    fn surface_request_shutdown_interrupts_wait_with_receiver_still_alive() {
        use webtools_ipc::session::SurfaceRequest;
        let (events, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let mut handle = surface_handler(events, stop, move || stopping.store(true, Ordering::Release));
        let (result, done) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            result.send(handle(SurfaceRequest::FocusLauncher)).unwrap();
            assert!(!handle(SurfaceRequest::ShowEmptyLauncher));
        });
        assert!(!done.recv_timeout(Duration::from_secs(1)).unwrap());
        worker.join().unwrap();
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn only_non_translate_open_page_requests_parallel_manager_window() {
        assert_eq!(
            initial_surface_hint_for_command(&HostCommand::open_page("favorites")),
            Some("manager")
        );
        assert_eq!(
            initial_surface_hint_for_command(&HostCommand::open_page("settings")),
            Some("manager")
        );
        assert_eq!(
            initial_surface_hint_for_command(&HostCommand::open_page("translate")),
            None
        );
        assert_eq!(
            initial_surface_hint_for_command(&HostCommand::translation("hello".into(), "launcher")),
            None
        );
        assert_eq!(
            initial_surface_hint_for_command(&HostCommand::invoke_launcher(
                "dev.webtools.clipboard".into(),
                "clipboard".into(),
                None
            )),
            None
        );
        assert_eq!(
            initial_surface_hint_for_command(&HostCommand::SyncOwnership),
            None
        );
    }

    #[test]
    fn coalesce_pending_skips_sync_ownership_and_surfaces_manager_hint() {
        let (tx, rx) = mpsc::channel();
        let (events, event_rx) = mpsc::channel();
        tx.send(HostCommand::SyncOwnership).unwrap();
        tx.send(HostCommand::ToggleCurrentTemporaryWindow {
            connection_generation: 1,
        })
        .unwrap();
        tx.send(HostCommand::open_page("favorites")).unwrap();

        let mut pending = Some(HostCommand::SyncOwnership);
        assert!(!coalesce_pending_before_spawn(&mut pending, &rx, &events));
        assert_eq!(
            pending.as_ref().and_then(initial_surface_hint_for_command),
            Some("manager")
        );
        assert!(matches!(
            event_rx.try_recv(),
            Ok(HostEvent::TemporaryWindowToggleHandled(false))
        ));

        let mut pending_shutdown = None;
        tx.send(HostCommand::Shutdown).unwrap();
        assert!(coalesce_pending_before_spawn(
            &mut pending_shutdown,
            &rx,
            &events
        ));
    }

    #[test]
    fn discard_pending_command_releases_session_and_notifies_events() {
        let ownership = webtools_ipc::HostOwnership::default();
        let (events, rx) = mpsc::channel();

        ownership.begin_session("s-open");
        let cmd = HostCommand::open_page("settings").with_request_ownership(Some("s-open".into()));
        discard_pending_command(cmd, &ownership, &events, "session-cancelled");
        assert!(!ownership.has_owners());
        assert!(matches!(
            rx.try_recv(),
            Ok(HostEvent::SessionEnded(id)) if id == "s-open"
        ));

        let preview = HostCommand::preview_translation("hello".into(), "req-preview".into());
        discard_pending_command(preview, &ownership, &events, "manager-unavailable");
        assert!(matches!(
            rx.try_recv(),
            Ok(HostEvent::PreviewFinished { request_id, status, reason })
                if request_id == "req-preview" && status == "failed" && reason == "manager-unavailable"
        ));
    }

    #[test]
    fn failed_launch_retries_release_session_and_keep_supervisor_recoverable() {
        let ownership = webtools_ipc::HostOwnership::default();
        let (events, rx) = mpsc::channel();
        let runtime = HostRuntime::start(
            r"Z:\nonexistent-webtools-manager-for-test.exe".into(),
            vec![],
            Duration::from_secs(30),
            events,
            ownership.clone(),
            Arc::new(Mutex::new(webtools_ipc::state::LauncherStateStore::memory())),
            webtools_ipc::projection_cache::ProjectionCache::memory(),
        );

        // 第一轮：触发启动失败并耗尽 MAX_ATTEMPTS，验证所有权自动释放且监管线程不退出。
        ownership.begin_session("s1");
        runtime
            .handle()
            .send(HostCommand::open_page("favorites").with_request_ownership(Some("s1".into())))
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(12);
        let mut s1_ended = false;
        let mut s1_disconnected = false;
        while Instant::now() < deadline && !(s1_ended && s1_disconnected) {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(HostEvent::SessionEnded(id)) if id == "s1" => s1_ended = true,
                Ok(HostEvent::Disconnected(reason)) if reason == "manager did not start" => {
                    s1_disconnected = true;
                }
                _ => {}
            }
        }
        assert!(s1_ended, "exhausted launch must emit SessionEnded(s1)");
        assert!(
            s1_disconnected,
            "exhausted launch must emit Disconnected(manager did not start)"
        );
        assert!(
            !ownership.has_owners(),
            "exhausted launch must release pending session ownership"
        );
        assert!(
            !runtime.is_finished(),
            "supervisor must stay alive and return to idle after releasing failed session"
        );

        // 第二轮：再发新请求 s2，验证监管线程完全可恢复且绝不重放 s1。
        ownership.begin_session("s2");
        runtime
            .handle()
            .send(HostCommand::open_page("settings").with_request_ownership(Some("s2".into())))
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(12);
        let mut s2_ended = false;
        let mut replayed_s1 = false;
        while Instant::now() < deadline && !s2_ended {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(HostEvent::SessionEnded(id)) if id == "s2" => s2_ended = true,
                Ok(HostEvent::SessionEnded(id)) if id == "s1" => replayed_s1 = true,
                _ => {}
            }
        }
        runtime.shutdown();
        assert!(!replayed_s1, "stale session s1 must never be replayed");
        assert!(s2_ended, "second request s2 must be processed cleanly");
        assert!(!ownership.has_owners());
    }
}
