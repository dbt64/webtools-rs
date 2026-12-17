//! 宿主与 UI 线程之间的回调处理器、投影/结果事件转发器与 MCP 泵驱动。

use super::*;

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

pub(super) fn projection_changed(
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


/// Reports the projected feature list once per change.
pub(super) fn forward_features(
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
pub(super) fn forward_results(session: &mut webtools_ipc::HostSession, events: &Sender<HostEvent>) {
    for result in session.take_results() {
        let _ = events.send(HostEvent::Result {
            request_id: result.request_id,
            plugin: result.plugin_id,
            feature: result.feature_id,
            text: result.text,
        });
    }
}

pub(super) fn forward_confirmations(session: &mut webtools_ipc::HostSession, events: &Sender<HostEvent>) {
    for confirmation in session.take_confirmations() {
        let _ = events.send(HostEvent::AIConfirmation(confirmation));
    }
}

pub(super) fn forward_completed_previews(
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
    if !session.closing {
        session.sync_ownership()?;
    }
    Ok(())
}

pub(super) fn forward_websites(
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

pub(super) fn drive_mcp(session:&mut webtools_ipc::HostSession,shared:&Arc<Mutex<McpDispatch>>)->webtools_ipc::Result<()> {
    let mut dispatch=shared.lock().unwrap(); let now=Instant::now();
    for reply in session.take_completed_mcp_calls() { dispatch.complete(reply,now); }
    // 退出状态下只交付已收到的完成结果，绝不再触发 tick/begin_mcp_cancel 等无界出站业务写入。
    if session.closing { return Ok(()); }
    let cancellations=dispatch.tick(now);
    for id in cancellations { session.begin_mcp_cancel(&id)?; }
    if !session.host_ready { return Ok(()); }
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

pub(super) fn notify_toggle(events: &Sender<HostEvent>, handled: bool) {
    if events.send(HostEvent::TemporaryWindowToggleHandled(handled)).is_ok() {
        crate::app::pump::wake();
    }
}

pub(super) fn surface_handler(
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
