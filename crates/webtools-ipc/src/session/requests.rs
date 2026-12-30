//! HostSession 出站请求、插件/翻译/页面调用、所有权同步、MCP 异步请求与响应等待。

use super::*;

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

    pub(super) fn accept_quick_invoke_ack(&mut self, ack: Ack) {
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

    /// 非阻塞查询当前是否仍有挂起中的 `feature-invoke`。
    pub fn has_pending_feature_invokes(&self) -> bool {
        !self.pending_feature_invokes.is_empty()
    }

    /// 取走已完成或已超时的非阻塞 `feature-invoke` 结算结果（每笔调用严格只结算一次）。
    pub fn take_completed_feature_invokes(&mut self) -> Vec<CompletedFeatureInvoke> {
        std::mem::take(&mut self.completed_feature_invokes)
    }

    /// 扫描并结算所有已到达绝对截止时间的挂起 `feature-invoke`（清理待处理记录与 ownership，迟到 ACK 不再生效）。
    pub fn sweep_expired_feature_invokes(&mut self) -> usize {
        let now = Instant::now();
        let expired_wire_ids: Vec<String> = self
            .pending_feature_invokes
            .iter()
            .filter(|(_, pending)| now >= pending.deadline)
            .map(|(wire_id, _)| wire_id.clone())
            .collect();
        let count = expired_wire_ids.len();
        for wire_id in expired_wire_ids {
            if let Some(pending) = self.pending_feature_invokes.remove(&wire_id) {
                self.ownership.complete(&pending.business_request_id);
                let _ = self.sync_ownership_async();
                self.completed_feature_invokes.push(CompletedFeatureInvoke {
                    wire_request_id: pending.wire_request_id,
                    business_request_id: pending.business_request_id,
                    outcome: Err("ack timeout".into()),
                });
            }
        }
        count
    }

    /// 主动取消一笔挂起中的 `feature-invoke`（立即移除待处理表、清理 ownership 并向 Manager 发送取消信号；后续迟到 ACK 自动丢弃）。
    pub fn cancel_pending_feature_invoke(
        &mut self,
        business_request_id: &str,
        plugin_id: &str,
        feature_id: &str,
    ) -> Result<bool> {
        let Some(wire_id) = self
            .pending_feature_invokes
            .iter()
            .find(|(_, pending)| pending.business_request_id == business_request_id)
            .map(|(wire_id, _)| wire_id.clone())
        else {
            return Ok(false);
        };
        let Some(pending) = self.pending_feature_invokes.remove(&wire_id) else {
            return Ok(false);
        };
        self.ownership.complete(&pending.business_request_id);
        let _ = self.sync_ownership_async();
        if !self.closing {
            let payload = serde_json::json!({
                "requestId": business_request_id,
                "ref": { "pluginId": plugin_id, "featureId": feature_id },
            });
            let _ = self
                .connection
                .send(&Envelope::new("feature-result-cancel-v1", payload));
        }
        self.completed_feature_invokes.push(CompletedFeatureInvoke {
            wire_request_id: pending.wire_request_id,
            business_request_id: pending.business_request_id,
            outcome: Ok(Ack {
                reply_to_id: wire_id,
                reply_to_type: "feature-invoke".into(),
                ok: true,
                result: Some(serde_json::json!({
                    "requestId": business_request_id,
                    "status": "cancelled",
                    "reasonCode": "cancelled",
                })),
                error: None,
            }),
        });
        Ok(true)
    }

    /// 非阻塞发起带文本上下文的 `feature-invoke`，不阻塞等待 ACK。
    pub fn begin_feature_invoke_with_text_context(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        text: &str,
        quick_result: bool,
        source: &str,
        context_source: &str,
    ) -> Result<BeginFeatureInvokeOutcome> {
        let captured = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_millis() as u64)
            .unwrap_or(0);
        let mut payload = serde_json::json!({
            "requestId": request_id,
            "ref": { "pluginId": plugin_id, "featureId": feature_id },
            "source": source,
            "context": { "type": "text", "source": context_source, "text": text, "capturedAtUnixMs": captured },
        });
        if quick_result {
            payload["quickResult"] = serde_json::json!({ "version": 1 });
        }
        self.begin_send_invoke(request_id, payload)
    }

    /// 非阻塞发起带文件/目录选区上下文的 `feature-invoke`。
    pub fn begin_feature_invoke_with_selection(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        selection: &crate::projection::Selection,
        source: &str,
    ) -> Result<BeginFeatureInvokeOutcome> {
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
        self.begin_send_invoke(request_id, payload)
    }

    /// 非阻塞发起无上下文的 `feature-invoke`。
    pub fn begin_feature_invoke(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        source: &str,
    ) -> Result<BeginFeatureInvokeOutcome> {
        let payload = serde_json::json!({
            "requestId": request_id,
            "ref": { "pluginId": plugin_id, "featureId": feature_id },
            "source": source,
        });
        self.begin_send_invoke(request_id, payload)
    }

    /// 非阻塞发起带 Launcher 文本的 `feature-invoke`。
    pub fn begin_feature_invoke_with_launcher_text(
        &mut self,
        request_id: &str,
        plugin_id: &str,
        feature_id: &str,
        text: &str,
    ) -> Result<BeginFeatureInvokeOutcome> {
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
        self.begin_send_invoke(request_id, payload)
    }

    /// 发送非阻塞 `feature-invoke` 并登记至 `pending_feature_invokes`（以本地单调时钟记录起点和 30s 初始期限）。
    fn begin_send_invoke(
        &mut self,
        request_id: &str,
        mut payload: serde_json::Value,
    ) -> Result<BeginFeatureInvokeOutcome> {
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
            return Ok(BeginFeatureInvokeOutcome::Immediate(Ack {
                reply_to_id: request_id.into(),
                reply_to_type: "feature-invoke".into(),
                ok: false,
                result: None,
                error: Some(crate::AckError {
                    code: "INVALID_INVOCATION".into(),
                    message: "插件调用参数无效或超出限制。".into(),
                }),
            }));
        }
        let ownership = self.acquire(request_id)?;
        if !ownership.ok {
            return Ok(BeginFeatureInvokeOutcome::Immediate(ownership));
        }
        if self.closing {
            self.ownership.complete(request_id);
            return Ok(BeginFeatureInvokeOutcome::Immediate(closing_rejected_ack(
                "feature-invoke",
            )));
        }
        let envelope = Envelope::new("feature-invoke", payload);
        let wire_request_id = envelope.request_id.clone();
        let started_at = Instant::now();
        if let Err(error) = self.connection.send(&envelope) {
            self.ownership.complete(request_id);
            return Err(error);
        }
        self.pending_feature_invokes.insert(
            wire_request_id.clone(),
            PendingFeatureInvoke {
                wire_request_id: wire_request_id.clone(),
                business_request_id: request_id.to_string(),
                started_at,
                deadline: started_at + FEATURE_INVOKE_DEFAULT_TIMEOUT,
                deferred: false,
            },
        );
        Ok(BeginFeatureInvokeOutcome::Pending {
            wire_request_id,
            business_request_id: request_id.to_string(),
        })
    }

    /// Rejects payloads the manager would refuse anyway, before they hit the wire.
    fn send_invoke(&mut self, request_id: &str, payload: serde_json::Value) -> Result<Ack> {
        let wire_request_id = match self.begin_send_invoke(request_id, payload)? {
            BeginFeatureInvokeOutcome::Immediate(ack) => return Ok(ack),
            BeginFeatureInvokeOutcome::Pending {
                wire_request_id, ..
            } => wire_request_id,
        };
        let response = self.wait_for_pending_invoke(&wire_request_id);
        self.pending_feature_invokes.remove(&wire_request_id);
        if response.is_ok() {
            self.finish_request(request_id);
        } else {
            self.ownership.complete(request_id);
        }
        response
    }

    fn wait_for_pending_invoke(&mut self, wire_request_id: &str) -> Result<Ack> {
        loop {
            self.service_mcp()?;
            let Some(effective_deadline) = self
                .pending_feature_invokes
                .get(wire_request_id)
                .map(|pending| pending.deadline)
            else {
                return Err(crate::ProtocolError::Malformed("ack timeout"));
            };
            let remaining = effective_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(crate::ProtocolError::Malformed("ack timeout"));
            }
            let Some(message) = self
                .connection
                .poll(remaining.min(Duration::from_millis(25)))?
            else {
                self.sweep_other_expired_invokes(wire_request_id);
                continue;
            };
            if message.kind == "ack" {
                let Ok(ack) = serde_json::from_value::<Ack>(message.payload.clone()) else {
                    continue;
                };
                if ack.reply_to_id == wire_request_id && ack.reply_to_type == "feature-invoke" {
                    return Ok(ack);
                }
                self.accept_async_ack(ack)?;
                continue;
            }
            if self.closing {
                let write_deadline = effective_deadline.min(Instant::now() + self.closing_reply_timeout);
                self.dispatch_during_shutdown(message, write_deadline)?;
            } else {
                self.dispatch(message)?;
            }
            self.sweep_other_expired_invokes(wire_request_id);
        }
    }

    fn sweep_other_expired_invokes(&mut self, exclude_wire_id: &str) {
        let now = Instant::now();
        let expired: Vec<String> = self
            .pending_feature_invokes
            .iter()
            .filter(|(wire_id, pending)| wire_id.as_str() != exclude_wire_id && now >= pending.deadline)
            .map(|(wire_id, _)| wire_id.clone())
            .collect();
        for wire_id in expired {
            if let Some(pending) = self.pending_feature_invokes.remove(&wire_id) {
                self.ownership.complete(&pending.business_request_id);
                let _ = self.sync_ownership_async();
                self.completed_feature_invokes.push(CompletedFeatureInvoke {
                    wire_request_id: pending.wire_request_id,
                    business_request_id: pending.business_request_id,
                    outcome: Err("ack timeout".into()),
                });
            }
        }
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

    pub(super) fn service_mcp(&mut self) -> Result<()> {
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
    pub(super) fn accept_async_ack(&mut self, ack: Ack) -> Result<()> {
        if ack.reply_to_type == "feature-invoke" {
            if let Some(pending) = self.pending_feature_invokes.remove(&ack.reply_to_id) {
                let now = Instant::now();
                self.ownership.complete(&pending.business_request_id);
                let _ = self.sync_ownership_async();
                let outcome = if now >= pending.deadline {
                    Err("ack timeout".into())
                } else {
                    Ok(ack)
                };
                self.completed_feature_invokes.push(CompletedFeatureInvoke {
                    wire_request_id: pending.wire_request_id,
                    business_request_id: pending.business_request_id,
                    outcome,
                });
                return Ok(());
            }
        }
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

    pub(super) fn update_settings(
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
            self.sweep_expired_feature_invokes();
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
