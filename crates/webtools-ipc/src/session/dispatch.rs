//! HostSession 常规消息泵、入站协议分发与载荷/按键白名单校验。

use super::*;

impl HostSession {
    /// Reads one message and answers it if it is a request.
    /// Returns false when nothing arrived inside the timeout.
    pub fn pump(&mut self, timeout: Duration) -> Result<bool> {
        self.service_mcp()?;
        self.sweep_expired_feature_invokes();
        let Some(message) = self.connection.poll(timeout)? else {
            self.sweep_expired_feature_invokes();
            return Ok(false);
        };
        self.dispatch(message)?;
        self.service_mcp()?;
        self.sweep_expired_feature_invokes();
        Ok(true)
    }

    pub(super) fn dispatch(&mut self, message: Envelope) -> Result<()> {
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
                let mut result = serde_json::json!({
                    "state": self.state.lock().unwrap().snapshot(),
                    "hostProcessId": std::process::id(),
                    "supportedFeatures": negotiated,
                });
                if self.prepare_manager_window {
                    result["initialSurface"] = "manager".into();
                }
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
                // 每次重协商均按本次协商结果覆盖，避免降级时残留旧的开启态
                self.active_window_negotiated = negotiated.contains(&"active-window-context-v1");
                self.interactive_invoke_defer_negotiated = negotiated.contains(&"feature-invoke-interactive-defer-v1");
                self.interactive_invoke_defer_v2_negotiated = negotiated.contains(&"feature-invoke-interactive-defer-v2");
                self.connection.reply(&message, true, Some(serde_json::json!({ "capabilities": negotiated })))
            }
            "feature-invoke-defer-v1" => {
                if !self.interactive_invoke_defer_negotiated {
                    return self.reply_error(
                        &message,
                        "CAPABILITY_REQUIRED",
                        "Interactive feature invoke defer capability was not negotiated.",
                    );
                }
                if !has_exact_fields(&message.payload, &["requestId", "extendMs"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid feature invoke defer payload.");
                }
                let Some(request_id) = message.payload["requestId"].as_str().filter(|id| !id.is_empty() && id.len() <= 128) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid requestId.");
                };
                let Some(extend_ms) = message.payload["extendMs"].as_u64().filter(|ms| (1..=180_000).contains(ms)) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid extendMs (must be 1..=180000).");
                };
                let now = Instant::now();
                let Some(active) = self
                    .pending_feature_invokes
                    .values_mut()
                    .find(|pending| pending.business_request_id == request_id)
                else {
                    return self.reply_error(&message, "STALE_REQUEST", "No matching active feature invoke.");
                };
                let hard_cap = active.started_at + FEATURE_INVOKE_HARD_WALL_TIMEOUT;
                if now >= active.deadline || now >= hard_cap {
                    return self.reply_error(&message, "STALE_REQUEST", "Feature invoke deadline has already expired.");
                }
                if active.deferred {
                    return self.reply_error(&message, "LIMIT_EXCEEDED", "Interactive defer may only be granted once per invocation.");
                }
                let requested_deadline = now + Duration::from_millis(extend_ms);
                active.deadline = requested_deadline.min(hard_cap);
                active.deferred = true;
                self.connection.reply(&message, true, Some(serde_json::json!({ "deferred": true })))
            }
            "feature-invoke-defer-v2" => {
                if !self.interactive_invoke_defer_v2_negotiated {
                    return self.reply_error(
                        &message,
                        "CAPABILITY_REQUIRED",
                        "Interactive feature invoke defer v2 capability was not negotiated.",
                    );
                }
                if !has_exact_fields(&message.payload, &["requestId", "remainingBudgetMs"]) {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid feature invoke defer v2 payload.");
                }
                let Some(request_id) = message.payload["requestId"].as_str().filter(|id| !id.is_empty() && id.len() <= 128) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid requestId.");
                };
                let Some(remaining_budget_ms) = message.payload["remainingBudgetMs"].as_u64().filter(|ms| (1..=210_000).contains(ms)) else {
                    return self.reply_error(&message, "INVALID_REQUEST", "Invalid remainingBudgetMs (must be 1..=210000).");
                };
                let now = Instant::now();
                let Some(active) = self
                    .pending_feature_invokes
                    .values_mut()
                    .find(|pending| pending.business_request_id == request_id)
                else {
                    return self.reply_error(&message, "STALE_REQUEST", "No matching active feature invoke.");
                };
                let hard_cap = active.started_at + FEATURE_INVOKE_HARD_WALL_TIMEOUT;
                if now >= active.deadline || now >= hard_cap {
                    return self.reply_error(&message, "STALE_REQUEST", "Feature invoke deadline has already expired.");
                }
                if active.deferred {
                    return self.reply_error(&message, "LIMIT_EXCEEDED", "Interactive defer may only be granted once per invocation.");
                }
                // 绝对硬截止锚定 Rust 最初发送 feature-invoke 的 started_at + 210s，
                // 自动扣除启动/授权/协商/消息传输各跳耗时，并回传 grantedRemainingMs 供对端向下钳制。
                let requested_deadline = now + Duration::from_millis(remaining_budget_ms);
                let granted_deadline = requested_deadline.min(hard_cap);
                let granted_remaining_ms = granted_deadline.saturating_duration_since(now).as_millis() as u64;
                if granted_remaining_ms == 0 {
                    return self.reply_error(&message, "STALE_REQUEST", "Feature invoke hard wall deadline exhausted.");
                }
                active.deadline = granted_deadline;
                active.deferred = true;
                self.connection.reply(
                    &message,
                    true,
                    Some(serde_json::json!({
                        "deferred": true,
                        "grantedRemainingMs": granted_remaining_ms,
                    })),
                )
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
}

pub(super) fn has_exact_fields(value: &serde_json::Value, fields: &[&str]) -> bool {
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
