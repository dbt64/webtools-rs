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


mod dispatch;
mod handlers;
mod supervisor;

pub(crate) use dispatch::initial_surface_hint_for_command;
use dispatch::{coalesce_pending_before_spawn, discard_pending_command, run};
pub(crate) use handlers::{panel_handler, settings_handler};
use handlers::{
    drive_mcp, forward_completed_previews, forward_confirmations, forward_features,
    forward_results, forward_websites, notify_toggle, surface_handler,
};
#[cfg(test)]
use handlers::projection_changed;
use supervisor::supervise;
#[cfg(test)]
use supervisor::deliver_completed_mcp_calls;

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
        let mut pending_invokes = std::collections::HashMap::new();
        run(command, &mut session, &mut pending_invokes, &ownership, &events).unwrap();
        assert!(pending_invokes.is_empty());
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
        let mut pending_invokes = std::collections::HashMap::new();
        run(command, &mut session, &mut pending_invokes, &ownership, &events).unwrap();
        // 对端收到 feature-invoke 后直接断连：后续 pump 检测到断连，退出时清理挂起与 ownership
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_err = false;
        while Instant::now() < deadline {
            if session.pump(Duration::from_millis(20)).is_err() {
                saw_err = true;
                break;
            }
        }
        assert!(saw_err);
        dispatch::discard_pending_invokes(&mut pending_invokes, &ownership, &events);
        drop(session);
        manager.join().unwrap();
        assert!(!ownership.has_owners());
    }

    #[test]
    #[ignore = "waits for the production 30-second feature-invoke acknowledgement deadline"]
    fn delivered_invoke_ack_timeout_releases_request_and_ends_session_once() {
        let pipe = format!("WebTools.ack-timeout.{}", webtools_ipc::new_request_id());
        let server = webtools_ipc::PipeServer::bind(&pipe).unwrap();
        let (done, wait_for_timeout) = mpsc::channel();
        let manager = std::thread::spawn(move || {
            let mut client =
                webtools_ipc::Connection::connect(&pipe, Duration::from_secs(5)).unwrap();
            for _ in 0..2 {
                let sync = client.next_event(Duration::from_secs(5)).unwrap().unwrap();
                assert_eq!(sync.kind, "host-ownership-sync");
                client.reply(&sync, true, Some(serde_json::json!({"exiting":false}))).unwrap();
            }
            let message = client.next_event(Duration::from_secs(5)).unwrap().unwrap();
            assert_eq!(message.kind, "feature-invoke");
            // Keep the pipe open without acknowledging delivery. A disconnect would
            // exercise a different failure path and could mask a missing deadline.
            wait_for_timeout.recv_timeout(Duration::from_secs(40)).unwrap();
            assert!(client.poll(Duration::from_millis(50)).unwrap().is_none());
        });
        let ownership = webtools_ipc::HostOwnership::default();
        let id = webtools_ipc::new_request_id();
        ownership.begin_session(&id);
        let command = HostCommand::invoke_launcher("test.plugin".into(), "open".into(), None)
            .with_request_ownership(Some(id.clone()));
        let mut session = webtools_ipc::HostSession::with_ownership(
            server.accept().unwrap(),
            webtools_ipc::state::LauncherStateStore::memory(),
            ownership.clone(),
        );
        let (events, receiver) = mpsc::channel();
        let mut pending_invokes = std::collections::HashMap::new();
        let started = Instant::now();
        run(command.clone(), &mut session, &mut pending_invokes, &ownership, &events).unwrap();
        while !pending_invokes.is_empty() {
            let _ = session.pump(Duration::from_millis(25));
            dispatch::settle_completed_invokes(&mut session, &mut pending_invokes, &ownership, &events).unwrap();
        }
        assert!(started.elapsed() >= Duration::from_secs(30));
        assert!(!ownership.has_owners());
        assert!(matches!(receiver.try_recv(), Ok(HostEvent::SessionEnded(value)) if value == id));
        assert!(receiver.try_recv().is_err());
        done.send(()).unwrap();
        manager.join().unwrap();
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
            let mut pending_invokes = std::collections::HashMap::new();
            run(command, &mut session, &mut pending_invokes, &ownership, &events).unwrap();
            let wait_deadline = Instant::now() + Duration::from_secs(3);
            while !pending_invokes.is_empty() && Instant::now() < wait_deadline {
                session.pump(Duration::from_millis(20)).unwrap();
                dispatch::settle_completed_invokes(&mut session, &mut pending_invokes, &ownership, &events).unwrap();
            }
            assert!(pending_invokes.is_empty());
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

    #[test]
    fn runtime_shutdown_helper_noop_without_env() {
        let (Ok(out_path), Ok(pipe)) = (
            std::env::var("WT_HR_SHUTDOWN_HELPER_OUT"),
            std::env::var("WEBTOOLS_NATIVE_PIPE"),
        ) else {
            return;
        };
        let mut conn = webtools_ipc::Connection::connect(&pipe, Duration::from_secs(5))
            .expect("connect to supervisor pipe");
        let hello = webtools_ipc::Envelope::new(
            "hello",
            serde_json::json!({
                "processId": std::process::id(),
                "managerVersion": "0.1.0-test",
                "capabilities": ["electron-host-lifecycle-v1", "launcher-feature-surfaces-v1", "super-panel-settings-v1"]
            }),
        );
        conn.send(&hello).unwrap();
        let _ = conn.poll(Duration::from_secs(5)).unwrap();
        let get_own = webtools_ipc::Envelope::new("electron-host-ownership-get", serde_json::json!({}));
        conn.send(&get_own).unwrap();
        let own_ack = conn.poll(Duration::from_secs(5)).unwrap().unwrap();
        let rev = own_ack.payload["result"]["revision"].as_u64().unwrap_or(0);
        let ready = webtools_ipc::Envelope::new(
            "electron-host-ready",
            serde_json::json!({ "ownershipRevision": rev }),
        );
        conn.send(&ready).unwrap();
        let _ = conn.poll(Duration::from_secs(5)).unwrap();

        // 等待 HostRuntime::shutdown() 触发的 shutdown-manager（此时 cancelled 已经为 true 且主线程阻塞在 join()）
        let deadline = Instant::now() + Duration::from_secs(10);
        let req = loop {
            assert!(Instant::now() < deadline, "timed out waiting for shutdown-manager");
            if let Some(msg) = conn.poll(Duration::from_millis(50)).unwrap() {
                if msg.kind == "shutdown-manager" {
                    break msg;
                }
            }
        };
        conn.reply(&req, true, Some(serde_json::json!({}))).unwrap();

        // 故意发一个需要 UI 线程回复的 super-panel-settings-get，验证 cancelled+join 期间被立即拒绝不死锁
        let ui_req = webtools_ipc::Envelope::new("super-panel-settings-get", serde_json::json!({}));
        let ui_id = ui_req.request_id.clone();
        conn.send(&ui_req).unwrap();
        let ui_ack = loop {
            if let Some(m) = conn.poll(Duration::from_secs(5)).unwrap() {
                if m.kind == "ack" && m.payload["replyToId"] == ui_id {
                    break m;
                }
            }
        };
        assert_eq!(ui_ack.payload["ok"], false);
        assert_eq!(ui_ack.payload["error"]["code"], "HOST_CLOSING");

        // 发 electron-host-closing 并等待 ACK 后正常退出
        let closing = webtools_ipc::Envelope::new("electron-host-closing", serde_json::json!({}));
        let closing_id = closing.request_id.clone();
        conn.send(&closing).unwrap();
        let closing_ack = loop {
            if let Some(m) = conn.poll(Duration::from_secs(5)).unwrap() {
                if m.kind == "ack" && m.payload["replyToId"] == closing_id {
                    break m;
                }
            }
        };
        assert_eq!(closing_ack.payload["ok"], true);
        std::fs::write(out_path, "closing-handshake-ok").unwrap();
        drop(conn);
        std::process::exit(0);
    }

    #[test]
    fn host_runtime_shutdown_when_cancelled_completes_closing_handshake_without_deadlock() {
        let exe = std::env::current_exe().unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let marker = std::env::temp_dir().join(format!(
            "wt-hr-shutdown-{}-{nanos}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&marker);
        std::env::set_var("WT_HR_SHUTDOWN_HELPER_OUT", &marker);

        let ownership = webtools_ipc::HostOwnership::default();
        let (events, rx) = mpsc::channel();
        let runtime = HostRuntime::start(
            exe.to_string_lossy().into_owned(),
            vec![
                "--exact".into(),
                "host_runtime::surface_hint_tests::runtime_shutdown_helper_noop_without_env".into(),
            ],
            Duration::from_secs(30),
            events,
            ownership.clone(),
            Arc::new(Mutex::new(webtools_ipc::state::LauncherStateStore::memory())),
            webtools_ipc::projection_cache::ProjectionCache::memory(),
        );

        ownership.begin_session("s-cancel-coop");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut connected = false;
        while Instant::now() < deadline && !connected {
            if let Ok(HostEvent::Connected) = rx.recv_timeout(Duration::from_millis(50)) {
                connected = true;
            }
        }
        std::env::remove_var("WT_HR_SHUTDOWN_HELPER_OUT");
        assert!(connected, "mock manager failed to connect");

        // 调用真实生产 HostRuntime::shutdown()（内部立即设 cancelled=true 并阻塞在 thread.join()）
        let started = Instant::now();
        runtime.shutdown();
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(3),
            "shutdown should finish via cooperative handshake, not timeout (elapsed={elapsed:?})"
        );
        let content = std::fs::read_to_string(&marker)
            .expect("peer must have received electron-host-closing ACK before exiting");
        assert_eq!(content, "closing-handshake-ok");
        let _ = std::fs::remove_file(&marker);
    }

    #[test]
    fn passive_exit_delivers_completed_mcp_before_idle_exit_preserves_undelivered_and_never_replays_sent() {
        use webtools_ipc::{mcp::McpCallRequest, Connection, Envelope, HostSession, PipeServer};

        let pipe_name = format!(
            "WebTools.HostRuntime.McpPassiveExit.{}",
            webtools_ipc::new_request_id()
        );
        let server = PipeServer::bind(&pipe_name).unwrap();

        let ownership = webtools_ipc::HostOwnership::default();
        let mcp_dispatch = Arc::new(Mutex::new(McpDispatch::new(
            ownership.clone(),
            Duration::from_secs(15),
        )));
        let now = Instant::now();
        let mk_req = |id: &str| McpCallRequest {
            call_id: id.into(),
            tool_name: "org.test.note".into(),
            arguments: serde_json::json!({ "id": id }),
            deadline_unix_ms: 9_999_999_999_999,
        };
        let mut rx_completed = mcp_dispatch
            .lock()
            .unwrap()
            .admit(mk_req("call-completed"), now, Duration::from_secs(60))
            .unwrap();
        let mut rx_uncertain = mcp_dispatch
            .lock()
            .unwrap()
            .admit(mk_req("call-uncertain"), now, Duration::from_secs(60))
            .unwrap();
        let mut rx_undelivered = mcp_dispatch
            .lock()
            .unwrap()
            .admit(mk_req("call-undelivered"), now, Duration::from_secs(60))
            .unwrap();

        let (phase_tx, phase_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let peer = std::thread::spawn(move || {
            let mut client = Connection::connect(&pipe_name, Duration::from_secs(3)).unwrap();
            let neg = client
                .request(
                    &Envelope::new(
                        "mcp-gateway-negotiate-v1",
                        serde_json::json!({"capability": "plugin-mcp-gateway-v1"}),
                    ),
                    Duration::from_secs(3),
                )
                .unwrap();
            assert!(neg.ok);
            phase_rx.recv_timeout(Duration::from_secs(3)).unwrap();

            let s_comp_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            let s_unc_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            let s_undel_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();

            // 推进 call-completed 与 call-uncertain 到 phase 2（实际发送 mcp-call-v1）
            client.reply(&s_comp_p0, true, Some(serde_json::json!({"exiting": false}))).unwrap();
            let s_comp_p1 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            client.reply(&s_comp_p1, true, Some(serde_json::json!({"exiting": false}))).unwrap();
            let tool_completed = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            assert_eq!(tool_completed.kind, "mcp-call-v1");
            assert_eq!(tool_completed.payload["callId"], "call-completed");

            client.reply(&s_unc_p0, true, Some(serde_json::json!({"exiting": false}))).unwrap();
            let s_unc_p1 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            client.reply(&s_unc_p1, true, Some(serde_json::json!({"exiting": false}))).unwrap();
            let tool_uncertain = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            assert_eq!(tool_uncertain.kind, "mcp-call-v1");
            assert_eq!(tool_uncertain.payload["callId"], "call-uncertain");

            // 触发被动退出握手
            let closing_ack = client
                .request(
                    &Envelope::new("electron-host-closing", serde_json::json!({})),
                    Duration::from_secs(3),
                )
                .unwrap();
            assert!(closing_ack.ok);

            // 被动退出期间：先发未发送调用的 ownership ACK，再发已发送调用 call-completed 的有效结果
            client
                .reply(&s_undel_p0, true, Some(serde_json::json!({"exiting": false})))
                .unwrap();
            client
                .reply(
                    &tool_completed,
                    true,
                    Some(serde_json::json!({
                        "callId": "call-completed",
                        "status": "completed",
                        "result": {
                            "content": [{"type": "text", "text": "delivered-before-idle-exit"}]
                        }
                    })),
                )
                .unwrap();
            // 绝不应收到任何新推进的 MCP 帧
            assert!(client.poll(Duration::from_millis(80)).unwrap().is_none());
            done_tx.send(()).unwrap();
        });

        let mut session = HostSession::with_shared_state(
            server.accept().unwrap(),
            Arc::new(Mutex::new(webtools_ipc::state::LauncherStateStore::memory())),
            ownership.clone(),
        );
        session.set_mcp_handler(Box::new(|_, _| Ok(serde_json::json!({}))));
        session.pump(Duration::from_secs(3)).unwrap();

        for id in ["call-completed", "call-uncertain", "call-undelivered"] {
            mcp_dispatch.lock().unwrap().mark_submitted(id);
            session.begin_mcp_call(&mk_req(id)).unwrap();
        }
        phase_tx.send(()).unwrap();
        for _ in 0..5 {
            assert_eq!(session.pump(Duration::from_secs(3)).unwrap(), true);
        }
        assert!(session.closing);

        // 退出期安装会 panic 的 mcp_pump，证明绝未通过恢复完整 service_mcp() 来交付结果
        session.set_mcp_pump(Box::new(|_| {
            panic!("service_mcp must NOT be invoked during passive exit shutdown!");
        }));
        assert_eq!(session.pump_for_shutdown(Duration::from_secs(3)).unwrap(), true);
        assert_eq!(session.pump_for_shutdown(Duration::from_secs(3)).unwrap(), true);

        // 与 supervise() 生产收尾完全一致的顺序：先交付已收到的有效完成结果，再 idle_exit
        deliver_completed_mcp_calls(&mut session, &mcp_dispatch);
        mcp_dispatch
            .lock()
            .unwrap()
            .idle_exit(&session.take_undelivered_mcp_calls());

        // 1. 被动退出期间收到的有效完成结果已正确交付，绝未被覆盖为 outcome-unknown
        let completed_reply = rx_completed.try_recv().expect("completed reply must be delivered");
        assert_eq!(completed_reply.status, "completed");
        assert_eq!(
            completed_reply.result.as_ref().unwrap()["content"][0]["text"],
            "delivered-before-idle-exit"
        );

        // 2. 已发送但无结果的 call-uncertain 返回 outcome-unknown 且绝不重放
        let uncertain_reply = rx_uncertain.try_recv().expect("uncertain call must finish");
        assert_eq!(uncertain_reply.status, "outcome-unknown");

        // 3. 未发送的 call-undelivered 保持待重试（既未结束也已重新标记为 pending）
        assert!(rx_undelivered.try_recv().is_err());
        let pending_ids: Vec<String> = mcp_dispatch
            .lock()
            .unwrap()
            .pending()
            .into_iter()
            .map(|r| r.call_id)
            .collect();
        assert_eq!(pending_ids, vec!["call-undelivered".to_string()]);
        assert_eq!(mcp_dispatch.lock().unwrap().active_calls(), 1);
        // 清理 undelivered 并释放旧会话（模拟 supervise 退出销毁 link）后，应无任何残留所有者或 mcp-cooldown
        done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(session);
        mcp_dispatch.lock().unwrap().disconnect();
        assert!(!ownership.has_owners());

        peer.join().unwrap();
    }

    #[test]
    fn closing_state_blocks_clipboard_push_and_mcp_cancel_writes_while_delivering_completed_mcp() {
        use webtools_ipc::{mcp::McpCallRequest, Connection, Envelope, HostSession, PipeServer};

        let pipe_name = format!(
            "WebTools.HostRuntime.ClosingGuards.{}",
            webtools_ipc::new_request_id()
        );
        let server = PipeServer::bind(&pipe_name).unwrap();

        let ownership = webtools_ipc::HostOwnership::default();
        let mcp_dispatch = Arc::new(Mutex::new(McpDispatch::new(
            ownership.clone(),
            Duration::from_secs(15),
        )));
        let now = Instant::now();
        let mk_req = |id: &str| McpCallRequest {
            call_id: id.into(),
            tool_name: "org.test.note".into(),
            arguments: serde_json::json!({ "id": id }),
            deadline_unix_ms: 9_999_999_999_999,
        };
        // 1. 已发送且会在退出期间完成的结果
        let mut rx_done = mcp_dispatch
            .lock()
            .unwrap()
            .admit(mk_req("call-done"), now, Duration::from_secs(60))
            .unwrap();
        // 2. 已提交调用：在进入 closing 状态后才并发触发取消，验证 drive_mcp 绝不发 mcp-call-cancel-v1
        let mut rx_cancelled = mcp_dispatch
            .lock()
            .unwrap()
            .admit(mk_req("call-cancelled"), now, Duration::from_secs(60))
            .unwrap();

        let (ready_tx, ready_rx) = mpsc::channel();
        let (closing_done_tx, closing_done_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let peer = std::thread::spawn(move || {
            let mut client = Connection::connect(&pipe_name, Duration::from_secs(3)).unwrap();
            let neg = client
                .request(
                    &Envelope::new(
                        "mcp-gateway-negotiate-v1",
                        serde_json::json!({"capability": "plugin-mcp-gateway-v1"}),
                    ),
                    Duration::from_secs(3),
                )
                .unwrap();
            assert!(neg.ok);
            ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();

            let s_done_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            let s_cancel_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();

            client
                .reply(&s_done_p0, true, Some(serde_json::json!({"exiting": false})))
                .unwrap();
            let s_done_p1 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            client
                .reply(&s_done_p1, true, Some(serde_json::json!({"exiting": false})))
                .unwrap();
            let done_tool = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            assert_eq!(done_tool.kind, "mcp-call-v1");

            client
                .reply(&s_cancel_p0, true, Some(serde_json::json!({"exiting": false})))
                .unwrap();
            let s_cancel_p1 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            client
                .reply(&s_cancel_p1, true, Some(serde_json::json!({"exiting": false})))
                .unwrap();
            let cancel_tool = client.poll(Duration::from_secs(3)).unwrap().unwrap();
            assert_eq!(cancel_tool.kind, "mcp-call-v1");

            // 触发被动退出 electron-host-closing
            let closing_ack = client
                .request(
                    &Envelope::new("electron-host-closing", serde_json::json!({})),
                    Duration::from_secs(3),
                )
                .unwrap();
            assert!(closing_ack.ok);

            // 等宿主在 closing 态下并发登记取消与新调用后，再送出 call-done 的完成结果
            closing_done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            client
                .reply(
                    &done_tool,
                    true,
                    Some(serde_json::json!({
                        "callId": "call-done",
                        "status": "completed",
                        "result": { "content": [{"type": "text", "text": "ok-in-closing"}] }
                    })),
                )
                .unwrap();

            // 在退出态下，宿主执行完 pump 入口/尾部 service_mcp()、drive_mcp() 与 send_clipboard_changed() 后，
            // 对端 100ms 内不得收到 mcp-call-cancel-v1 / mcp-call-v1 / host-ownership-sync / native-clipboard-changed-v1
            assert!(
                client.poll(Duration::from_millis(100)).unwrap().is_none(),
                "closing session must NOT emit clipboard push, mcp cancel, or new mcp writes"
            );
            done_tx.send(()).unwrap();
        });

        let mut session = HostSession::with_shared_state(
            server.accept().unwrap(),
            Arc::new(Mutex::new(webtools_ipc::state::LauncherStateStore::memory())),
            ownership.clone(),
        );
        session.host_ready = true;
        session.set_mcp_handler(Box::new(|_, _| Ok(serde_json::json!({}))));
        session.pump(Duration::from_secs(3)).unwrap();

        for id in ["call-done", "call-cancelled"] {
            mcp_dispatch.lock().unwrap().mark_submitted(id);
            session.begin_mcp_call(&mk_req(id)).unwrap();
        }
        ready_tx.send(()).unwrap();
        for _ in 0..4 {
            assert_eq!(session.pump(Duration::from_secs(3)).unwrap(), true);
        }

        // 安装真实生产 drive_mcp 作为 mcp_pump（清空前置准备阶段的 ownership_changed 标记）
        let _ = mcp_dispatch.lock().unwrap().take_ownership_changed();
        let shared = mcp_dispatch.clone();
        session.set_mcp_pump(Box::new(move |sess| drive_mcp(sess, &shared)));

        // 1. 普通 pump 收到 electron-host-closing -> session.closing=true
        assert_eq!(session.pump(Duration::from_secs(3)).unwrap(), true);
        assert!(session.closing);
        assert!(session.closing_acknowledged);

        // 2. 在 closing=true 状态下同时触发：已提交调用取消 + 新待提交调用 + 同步需求
        {
            let mut dispatch = mcp_dispatch.lock().unwrap();
            dispatch.cancel("call-cancelled");
            let _rx_new = dispatch
                .admit(mk_req("call-new"), Instant::now(), Duration::from_secs(60))
                .unwrap();
        }
        closing_done_tx.send(()).unwrap();

        // 3. 普通 pump 在 closing=true 下处理 call-done 完成结果，期间前后两次 service_mcp() 都会调 drive_mcp()
        assert_eq!(session.pump(Duration::from_secs(3)).unwrap(), true);
        let done_reply = rx_done
            .try_recv()
            .expect("completed MCP reply must still be delivered in closing state");
        assert_eq!(done_reply.status, "completed");
        assert_eq!(
            done_reply.result.as_ref().unwrap()["content"][0]["text"],
            "ok-in-closing"
        );
        // call-cancelled 未触发 tick/begin_mcp_cancel 出站写入（留给后续 idle_exit 统一收口）
        assert!(rx_cancelled.try_recv().is_err());

        // 4. closing=true 状态下调用 send_clipboard_changed 绝不写入管道
        session
            .send_clipboard_changed(serde_json::json!({ "seq": 1, "kind": "text" }))
            .unwrap();

        // 5. closing=true 状态下调用 forward_completed_previews 绝不发 sync_ownership
        let (ev_tx, _ev_rx) = mpsc::channel();
        forward_completed_previews(&mut session, &ev_tx).unwrap();

        done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        drop(session);
        mcp_dispatch.lock().unwrap().disconnect();
        peer.join().unwrap();
    }
}
