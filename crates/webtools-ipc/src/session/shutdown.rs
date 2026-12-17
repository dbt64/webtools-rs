//! HostSession 协作退出握手、退出期间有界发送与退出专用消息分发。

use super::*;

impl HostSession {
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
    pub(super) fn dispatch_during_shutdown(&mut self, message: Envelope, deadline: Instant) -> Result<()> {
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
}
