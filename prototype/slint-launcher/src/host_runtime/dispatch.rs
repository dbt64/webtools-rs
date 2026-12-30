//! HostCommand 调度分发、启动前命令合并、所有权清理与单条请求执行。

use super::*;
use std::collections::HashMap;

pub(super) struct PendingLauncherInvoke {
    pub plugin: String,
    pub feature: String,
    pub started: Instant,
    pub end_session_after: Option<String>,
}

pub(super) fn settle_completed_invokes(
    session: &mut webtools_ipc::HostSession,
    pending_invokes: &mut HashMap<String, PendingLauncherInvoke>,
    ownership: &webtools_ipc::HostOwnership,
    events: &Sender<HostEvent>,
) -> webtools_ipc::Result<()> {
    for completed in session.take_completed_feature_invokes() {
        let Some(meta) = pending_invokes.remove(&completed.business_request_id) else {
            continue;
        };
        match completed.outcome {
            Ok(ack) => {
                let outcome = ack.result.as_ref().and_then(|value| {
                    webtools_ipc::contract::parse_invoke_result(value, &completed.business_request_id)
                });
                if ack.ok && outcome.as_ref().is_some_and(|o| o.accepted() || o.completed()) {
                    let _ = events.send(HostEvent::FeatureLaunched {
                        plugin: meta.plugin.clone(),
                        feature: meta.feature.clone(),
                    });
                }
                match outcome {
                    Some(outcome) => eprintln!(
                        "host: invoke({}:{}) status={} reason={} dismiss={} in {:?}",
                        meta.plugin,
                        meta.feature,
                        outcome.status,
                        outcome.reason_code,
                        outcome.dismiss_panel,
                        meta.started.elapsed()
                    ),
                    None => eprintln!(
                        "host: invoke({}:{}) ok={} in {:?} result={:?}",
                        meta.plugin,
                        meta.feature,
                        ack.ok,
                        meta.started.elapsed(),
                        ack.result
                    ),
                }
            }
            Err(reason) => {
                eprintln!(
                    "host: invoke({}:{}) failed ({reason}) in {:?}",
                    meta.plugin,
                    meta.feature,
                    meta.started.elapsed()
                );
            }
        }
        if let Some(id) = meta.end_session_after {
            ownership.end_session(&id);
            let _ = session.sync_ownership_async();
            let _ = events.send(HostEvent::SessionEnded(id));
        }
    }
    Ok(())
}

pub(super) fn discard_pending_invokes(
    pending_invokes: &mut HashMap<String, PendingLauncherInvoke>,
    ownership: &webtools_ipc::HostOwnership,
    events: &Sender<HostEvent>,
) {
    for (request_id, meta) in pending_invokes.drain() {
        ownership.end_session(&request_id);
        if let Some(id) = meta.end_session_after {
            ownership.end_session(&id);
            let _ = events.send(HostEvent::SessionEnded(id));
        }
    }
}

/// 当所有权已归零或重试彻底耗尽时，清理作废的待执行命令并释放其绑定的会话所有权，
/// 避免监管循环空转、误重放旧命令或泄漏 UI 层的 pending_handoff。
pub(super) fn discard_pending_command(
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
pub(super) fn coalesce_pending_before_spawn(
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


pub(super) fn run(
    command: HostCommand,
    session: &mut webtools_ipc::HostSession,
    pending_invokes: &mut HashMap<String, PendingLauncherInvoke>,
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
            let error = if !still_exists { Some("Task cancelled before execution".into()) } else if session.closing { Some("Manager session is closing".into()) } else {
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
            if matches!(source, "hotkey" | "super-panel" | "launcher") {
                if let Some(process_id) = session.hello.as_ref().map(|hello| hello.process_id) {
                    crate::visual::allow_foreground_process(process_id);
                }
            }
            session.set_next_active_window(crate::visual::last_active_window_json());
            // 采用非阻塞挂起发起 feature-invoke：等待期间不阻塞主事件循环对排队命令、取消、入站请求与关闭的响应。
            let begin_result = match selection.as_ref() {
                Some(selection)
                    if selection.kind == webtools_ipc::projection::ContextKind::Text =>
                {
                    session.begin_feature_invoke_with_text_context(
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
                    session.begin_feature_invoke_with_selection(&request_id, &plugin, &feature, selection, source)
                }
                None if launcher_text.is_some() => session.begin_feature_invoke_with_launcher_text(
                    &request_id,
                    &plugin,
                    &feature,
                    launcher_text.as_deref().unwrap_or_default(),
                ),
                None => session.begin_feature_invoke(&request_id, &plugin, &feature, source),
            }?;
            match begin_result {
                webtools_ipc::BeginFeatureInvokeOutcome::Pending { business_request_id, .. } => {
                    pending_invokes.insert(
                        business_request_id,
                        PendingLauncherInvoke {
                            plugin,
                            feature,
                            started,
                            end_session_after,
                        },
                    );
                }
                webtools_ipc::BeginFeatureInvokeOutcome::Immediate(ack) => {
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
                    if let Some(id) = end_session_after {
                        ownership.end_session(&id);
                        let _ = session.sync_ownership()?;
                        let _ = events.send(HostEvent::SessionEnded(id));
                    }
                }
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
