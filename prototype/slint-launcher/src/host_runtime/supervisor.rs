//! Electron Manager 进程监管循环、建连重连、有界等待与协作退出。

use super::*;
use super::dispatch::{discard_pending_invokes, settle_completed_invokes};

/// One live link: manager process + pipe session.
pub(super) struct Link {
    pub(super) host: webtools_ipc::HostProcess,
    pub(super) session: webtools_ipc::HostSession,
}

/// 仅将退出握手期间已经收到的有效 MCP 完成结果交付给调用方，
/// 不调用 `service_mcp()`，也不发起新的 MCP 调用或取消请求，绝不触发 UI 回调死锁。
pub(super) fn deliver_completed_mcp_calls(
    session: &mut webtools_ipc::HostSession,
    shared: &Arc<Mutex<McpDispatch>>,
) {
    let completed = session.take_completed_mcp_calls();
    if completed.is_empty() {
        return;
    }
    let mut dispatch = shared.lock().unwrap();
    let now = Instant::now();
    for reply in completed {
        dispatch.complete(reply, now);
    }
}

/// 优先通过共用协作退出链路通知 Electron Manager 优雅退出，期间持续处理
/// `electron-host-closing` 等退出握手回执，超时后再强制清理受控 Job。
pub(super) fn graceful_shutdown_link(link: &mut Link, mcp_dispatch: &Arc<Mutex<McpDispatch>>) {
    let outcome = webtools_ipc::cooperative_shutdown(
        &mut link.host,
        &mut link.session,
        webtools_ipc::CooperativeShutdownOptions::active_shutdown(),
    );
    deliver_completed_mcp_calls(&mut link.session, mcp_dispatch);
    mcp_dispatch.lock().unwrap().disconnect();
    if outcome.forced_kill_live_manager {
        eprintln!(
            "host: active shutdown forced cleanup (disposition={:?}, ack={:?}, closing={}, elapsed={:?})",
            outcome.disposition,
            outcome.shutdown_ack_ok,
            outcome.closing_handshake_handled,
            outcome.elapsed
        );
    }
}

pub(super) fn supervise(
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
    // One cold start, including retries. Never restart the whole connection
    // and service-readiness timeout for each failed child.
    let mut startup_deadline = None;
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
            startup_deadline = None;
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
            let backoff = Instant::now() + Duration::from_millis(400 * attempt as u64);
            let retry_deadline = startup_deadline.map_or(backoff, |end: Instant| end.min(backoff));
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
                startup_deadline = None;
                continue;
            }
        }
        if coalesce_pending_before_spawn(&mut pending, &rx, &events) {
            return;
        }
        let surface_hint = pending
            .as_ref()
            .and_then(initial_surface_hint_for_command)
            .or(initial_surface_hint.take());
        // 只要真正开始拉起 Electron，就立即中止后台缓存预读线程，避免抢盘。
        prefetch_cancelled.store(true, Ordering::Relaxed);
        let deadline = *startup_deadline.get_or_insert_with(|| Instant::now() + Duration::from_secs(30));
        let Some(mut link) = open_link(
            &exe,
            &args,
            idle_grace,
            surface_hint,
            attempt,
            deadline,
            &mut pending,
            &rx,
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
                startup_deadline = None;
                continue;
            }
            attempt += 1;
            if attempt >= MAX_ATTEMPTS || Instant::now() >= deadline {
                startup_deadline = None;
                if mcp_dispatch.lock().unwrap().has_work() {
                    mcp_dispatch.lock().unwrap().disconnect();
                    if matches!(pending.as_ref(), Some(HostCommand::McpWake)) {
                        pending = None;
                    }
                    attempt = 0;
                    continue;
                }
                eprintln!("host: manager never started after {attempt} attempts");
                // An actual click may have arrived during hover prewarm. End
                // that request too instead of starting another retry cycle.
                if coalesce_pending_before_spawn(&mut pending, &rx, &events) {
                    return;
                }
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
        startup_deadline = None;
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
        let mut pending_invokes = std::collections::HashMap::new();
        if let Some(command) = pending.take() {
            match command {
                HostCommand::Shutdown => {
                    graceful_shutdown_link(&mut link, &mcp_dispatch);
                    return;
                }
                HostCommand::ToggleCurrentTemporaryWindow { .. } => {
                    notify_toggle(&events, false);
                }
                command => {
                    if let Err(error) = run(
                        command.clone(),
                        &mut link.session,
                        &mut pending_invokes,
                        &ownership,
                        &events,
                    )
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
                graceful_shutdown_link(&mut link, &mcp_dispatch);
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
            if let Err(error) =
                settle_completed_invokes(&mut link.session, &mut pending_invokes, &ownership, &events)
            {
                lost = error.to_string();
                break;
            }
            forward_confirmations(&mut link.session, &events);
            if link.session.closing {
                break;
            }
            // 非阻塞排空常驻剪贴板变更推送（仅在存在 Electron 订阅者且未进入退出态时发送）
            for entry in crate::clipboard_history::drain_pending_events() {
                if let Err(error) = link.session.send_clipboard_changed(entry) {
                    lost = error.to_string();
                    break 'connected;
                }
            }
            let wait = if pipe_active {
                Duration::ZERO
            } else {
                PIPE_POLL_INTERVAL
            };
            match rx.recv_timeout(wait) {
                Ok(HostCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                    discard_pending_invokes(&mut pending_invokes, &ownership, &events);
                    graceful_shutdown_link(&mut link, &mcp_dispatch);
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
                    if let Err(error) = run(
                        command.clone(),
                        &mut link.session,
                        &mut pending_invokes,
                        &ownership,
                        &events,
                    )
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
                    if !trimmed && pending_invokes.is_empty() && last_activity.elapsed() > idle_trim {
                        link.host.trim_working_set();
                        trimmed = true;
                        eprintln!("host: idle {:?}, working set trimmed", idle_trim);
                    }
                }
            }
        }
        discard_pending_invokes(&mut pending_invokes, &ownership, &events);
        connected.store(false, Ordering::SeqCst);
        crate::clipboard_history::set_subscription_enabled(false);
        let manager_requested_exit = link.session.closing;
        if manager_requested_exit {
            let outcome = webtools_ipc::cooperative_shutdown(
                &mut link.host,
                &mut link.session,
                webtools_ipc::CooperativeShutdownOptions::passive_exit(),
            );
            if outcome.forced_kill_live_manager {
                eprintln!(
                    "host: passive exit forced cleanup (disposition={:?}, closing={}, elapsed={:?})",
                    outcome.disposition, outcome.closing_handshake_handled, outcome.elapsed
                );
            }
        } else if matches!(link.host.try_wait_exit_code(), Ok(Some(_))) {
            let _ = link.host.close_job_after_exit();
        } else {
            let _ = link.host.kill();
        }
        deliver_completed_mcp_calls(&mut link.session, &mcp_dispatch);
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
    deadline: Instant,
    pending: &mut Option<HostCommand>,
    rx: &Receiver<HostCommand>,
    cancelled: &Arc<AtomicBool>,
    events: &Sender<HostEvent>,
    ownership: webtools_ipc::HostOwnership,
    launcher_state: Arc<Mutex<webtools_ipc::state::LauncherStateStore>>,
    schedules: Option<Arc<Mutex<webtools_ipc::scheduled_tasks::ScheduledTasks>>>,
    mcp_dispatch: Arc<Mutex<McpDispatch>>,
    mcp_handler: McpHandlerSlot,
) -> Option<Link> {
    let started = Instant::now();
    if started >= deadline || cancelled.load(Ordering::SeqCst) { return None; }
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
    let remaining = deadline.saturating_duration_since(Instant::now());
    let connection = match server.accept_until_with_tick(cancelled, remaining, || {
        mcp_dispatch.lock().unwrap().tick(Instant::now());
        // A child that exited before connecting cannot complete a handshake.
        ownership.has_owners() && !matches!(host.try_wait_exit_code(), Ok(Some(_)))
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
    // Mouse-down may have started a pure prewarm. By the time Electron
    // connects, mouse-up can already have queued the real page request.
    // Keep it pending until host_ready, including on a failed handshake.
    if coalesce_pending_before_spawn(pending, rx, events) {
        *pending = Some(HostCommand::Shutdown);
        host.kill();
        return None;
    }
    let mut session =
        webtools_ipc::HostSession::with_shared_state(connection, launcher_state, ownership);
    session.prepare_manager_window = initial_surface_hint.is_none()
        && pending.as_ref().and_then(initial_surface_hint_for_command) == Some("manager");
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
