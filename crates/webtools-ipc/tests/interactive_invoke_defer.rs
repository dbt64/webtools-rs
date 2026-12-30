use serde_json::json;
use std::time::{Duration, Instant};
use webtools_ipc::{Connection, Envelope, HostSession, PipeServer};

#[test]
fn interactive_invoke_defer_negotiates_validates_and_keeps_pipe_healthy() {
    let name = format!("WebTools.defer.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();

    let client_thread = std::thread::spawn(move || {
        let mut conn = Connection::connect(&name, Duration::from_secs(2)).unwrap();

        // 1. 协商 feature-invoke-interactive-defer-v1 之前必须返回 CAPABILITY_REQUIRED
        let unnegotiated = conn
            .request(
                &Envelope::new(
                    "feature-invoke-defer-v1",
                    json!({ "requestId": "req-0", "extendMs": 5000 }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(!unnegotiated.ok);
        assert_eq!(unnegotiated.error.unwrap().code, "CAPABILITY_REQUIRED");

        // 2. 协商 feature-invoke-interactive-defer-v1 成功
        let neg = conn
            .request(
                &Envelope::new(
                    "plugin-host-capabilities-negotiate-v1",
                    json!({ "capabilities": ["feature-invoke-interactive-defer-v1"] }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(neg.ok);
        assert_eq!(
            neg.result.unwrap()["capabilities"],
            json!(["feature-invoke-interactive-defer-v1"])
        );

        // 3. 无活跃 feature-invoke 时必须拒绝（STALE_REQUEST）
        let no_active = conn
            .request(
                &Envelope::new(
                    "feature-invoke-defer-v1",
                    json!({ "requestId": "req-missing", "extendMs": 5000 }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(!no_active.ok);
        assert_eq!(no_active.error.unwrap().code, "STALE_REQUEST");

        // 4. 配合宿主完成 host-ownership-sync 并接收 feature-invoke
        let mut invoke_envelope: Option<Envelope> = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && invoke_envelope.is_none() {
            if let Some(msg) = conn.poll(Duration::from_millis(100)).unwrap() {
                if msg.kind == "host-ownership-sync" {
                    conn.reply(&msg, true, Some(json!({ "exiting": false }))).unwrap();
                } else if msg.kind == "feature-invoke" {
                    invoke_envelope = Some(msg);
                }
            }
        }
        let invoke_msg = invoke_envelope.expect("must receive feature-invoke");
        let business_req_id = invoke_msg.payload["requestId"].as_str().unwrap().to_string();

        // 5. 错配的 requestId 必须拒绝（STALE_REQUEST）
        let wrong_id = conn
            .request(
                &Envelope::new(
                    "feature-invoke-defer-v1",
                    json!({ "requestId": "req-wrong", "extendMs": 5000 }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(!wrong_id.ok);
        assert_eq!(wrong_id.error.unwrap().code, "STALE_REQUEST");

        // 6. 非法 extendMs（超过 180_000）必须拒绝
        let bad_extend = conn
            .request(
                &Envelope::new(
                    "feature-invoke-defer-v1",
                    json!({ "requestId": business_req_id, "extendMs": 180_001 }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(!bad_extend.ok);
        assert_eq!(bad_extend.error.unwrap().code, "INVALID_REQUEST");

        // 7. 首次合法延期成功，返回 deferred=true
        let defer_ok = conn
            .request(
                &Envelope::new(
                    "feature-invoke-defer-v1",
                    json!({ "requestId": business_req_id, "extendMs": 120_000 }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(defer_ok.ok);
        let res = defer_ok.result.unwrap();
        assert_eq!(res["deferred"], json!(true));

        // 8. 同一调用第二次重复延期必须被拒（LIMIT_EXCEEDED）
        let defer_dup = conn
            .request(
                &Envelope::new(
                    "feature-invoke-defer-v1",
                    json!({ "requestId": business_req_id, "extendMs": 10_000 }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(!defer_dup.ok);
        assert_eq!(defer_dup.error.unwrap().code, "LIMIT_EXCEEDED");

        // 9. 交互等待期间穿插一次合法无关请求，管道保持健康不断开
        let status_req = conn
            .request(
                &Envelope::new(
                    "plugin-host-capabilities-negotiate-v1",
                    json!({ "capabilities": ["feature-invoke-interactive-defer-v1"] }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(status_req.ok);

        // 10. 回执 feature-invoke 完成，并应答随后的 host-ownership-sync
        conn.reply(
            &invoke_msg,
            true,
            Some(json!({
                "requestId": business_req_id,
                "status": "completed",
                "reasonCode": "completed"
            })),
        )
        .unwrap();

        if let Some(msg) = conn.poll(Duration::from_secs(2)).unwrap() {
            if msg.kind == "host-ownership-sync" {
                conn.reply(&msg, true, Some(json!({ "exiting": false }))).unwrap();
            }
        }
    });

    let mut session = HostSession::new(server.accept().unwrap());
    // 泵送完成前 3 个客户端前置验证请求
    let prep_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < prep_deadline {
        let _ = session.pump(Duration::from_millis(40));
    }

    let req_id = webtools_ipc::new_request_id();
    let ack = session
        .feature_invoke(
            &req_id,
            "dev.webtools.ocr",
            "ocr-screenshot-copy",
            "hotkey",
        )
        .unwrap();
    assert!(ack.ok, "unexpected ack: {ack:?}");
    let result = ack.result.unwrap();
    assert_eq!(result["status"], json!("completed"));
    assert_eq!(result["reasonCode"], json!("completed"));

    client_thread.join().unwrap();
}

#[test]
fn r1_01_v2_defer_supports_over_180s_within_210s_hard_cap_and_nonblocking_concurrent_commands() {
    let name = format!("WebTools.defer.v2.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();

    let client_thread = std::thread::spawn(move || {
        let mut conn = Connection::connect(&name, Duration::from_secs(2)).unwrap();

        // 1. 协商 feature-invoke-interactive-defer-v2 必须成功
        let neg = conn
            .request(
                &Envelope::new(
                    "plugin-host-capabilities-negotiate-v1",
                    json!({ "capabilities": ["feature-invoke-interactive-defer-v1", "feature-invoke-interactive-defer-v2"] }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(neg.ok);
        let caps = neg.result.unwrap()["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect::<Vec<_>>();
        assert!(
            caps.iter().any(|c| c == "feature-invoke-interactive-defer-v2"),
            "must negotiate feature-invoke-interactive-defer-v2, got {caps:?}"
        );

        // 2. 接收第一笔长交互 feature-invoke
        let mut invoke_envelope: Option<Envelope> = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && invoke_envelope.is_none() {
            if let Some(msg) = conn.poll(Duration::from_millis(50)).unwrap() {
                if msg.kind == "host-ownership-sync" {
                    conn.reply(&msg, true, Some(json!({ "exiting": false }))).unwrap();
                } else if msg.kind == "feature-invoke" {
                    invoke_envelope = Some(msg);
                }
            }
        }
        let invoke_msg = invoke_envelope.expect("must receive feature-invoke");
        let business_req_id = invoke_msg.payload["requestId"].as_str().unwrap().to_string();

        // 3. v2 申请 196_000ms（165s 交互 + 25s 后置 + 6s 清理 > 原 180s 限制，<= 210s 硬上限）必须获准并返回 grantedRemainingMs > 180_000
        let defer_v2 = conn
            .request(
                &Envelope::new(
                    "feature-invoke-defer-v2",
                    json!({ "requestId": business_req_id, "remainingBudgetMs": 196_000 }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(defer_v2.ok, "v2 defer >180s failed: {defer_v2:?}");
        let defer_res = defer_v2.result.unwrap();
        assert_eq!(defer_res["deferred"], json!(true));
        let granted = defer_res["grantedRemainingMs"].as_u64().unwrap();
        assert!(granted > 180_000 && granted <= 196_000, "unexpected grantedRemainingMs={granted}");

        // 4. 在第一笔 invoke 尚未回执期间，Launcher 侧发出并完成一条排队的 open-page 出站请求
        let mut saw_open_page = false;
        let wait_open = Instant::now() + Duration::from_secs(3);
        while Instant::now() < wait_open && !saw_open_page {
            if let Some(msg) = conn.poll(Duration::from_millis(40)).unwrap() {
                if msg.kind == "host-ownership-sync" {
                    conn.reply(&msg, true, Some(json!({ "exiting": false }))).unwrap();
                } else if msg.kind == "open-page" {
                    saw_open_page = true;
                    conn.reply(&msg, true, Some(json!({ "opened": true }))).unwrap();
                }
            }
        }
        assert!(saw_open_page, "queued Launcher open-page must be handled while invoke is pending");

        // 5. 再回执第一笔 invoke 的最终 ACK
        conn.reply(
            &invoke_msg,
            true,
            Some(json!({
                "requestId": business_req_id,
                "status": "completed",
                "reasonCode": "completed"
            })),
        )
        .unwrap();

        // 应答后续 ownership sync
        let sync_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < sync_deadline {
            if let Some(msg) = conn.poll(Duration::from_millis(50)).unwrap() {
                if msg.kind == "host-ownership-sync" {
                    conn.reply(&msg, true, Some(json!({ "exiting": false }))).unwrap();
                }
            }
        }
    });

    let mut session = HostSession::new(server.accept().unwrap());
    let prep_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < prep_deadline {
        let _ = session.pump(Duration::from_millis(20));
    }

    let req_id = webtools_ipc::new_request_id();
    let started = session
        .begin_feature_invoke(
            &req_id,
            "dev.webtools.ocr",
            "ocr-screenshot-copy",
            "hotkey",
        )
        .unwrap();
    assert!(matches!(
        started,
        webtools_ipc::BeginFeatureInvokeOutcome::Pending { .. }
    ));

    // 等待客户端发起 v2 延期（196s > 180s）并获准
    let defer_wait = Instant::now() + Duration::from_secs(3);
    while Instant::now() < defer_wait {
        let _ = session.pump(Duration::from_millis(20));
        if session.has_pending_feature_invokes() {
            // 只要客户端已收到 invoke 并完成延期，立刻发出一条排队中的 Launcher open-page 命令验证非阻塞调度
            let open_req = webtools_ipc::new_request_id();
            let open_ack = session.open_page(&open_req, "settings").unwrap();
            assert!(open_ack.ok, "queued open_page failed: {open_ack:?}");
            break;
        }
    }

    // 泵送直至原非阻塞 invoke 收到最终 ACK 并仅结算一次
    let mut completed = Vec::new();
    let finish_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < finish_deadline && completed.is_empty() {
        let _ = session.pump(Duration::from_millis(20));
        completed.extend(session.take_completed_feature_invokes());
    }
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].business_request_id, req_id);
    let ack = completed[0].outcome.as_ref().unwrap();
    assert!(ack.ok);
    assert!(!session.has_pending_feature_invokes());

    client_thread.join().unwrap();
}

#[test]
fn r1_01_cancel_and_late_ack_settle_once_without_hitting_next_request() {
    let name = format!("WebTools.defer.cancel.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();

    let client_thread = std::thread::spawn(move || {
        let mut conn = Connection::connect(&name, Duration::from_secs(2)).unwrap();
        let mut first_invoke: Option<Envelope> = None;
        let mut saw_cancel = false;
        let mut second_invoke: Option<Envelope> = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && second_invoke.is_none() {
            if let Some(msg) = conn.poll(Duration::from_millis(40)).unwrap() {
                match msg.kind.as_str() {
                    "host-ownership-sync" => {
                        conn.reply(&msg, true, Some(json!({ "exiting": false }))).unwrap();
                    }
                    "feature-invoke" => {
                        if first_invoke.is_none() {
                            first_invoke = Some(msg);
                        } else {
                            second_invoke = Some(msg);
                        }
                    }
                    "feature-result-cancel-v1" => {
                        saw_cancel = true;
                        // 模拟取消后迟到的第一笔 ACK
                        if let Some(first) = first_invoke.as_ref() {
                            let req_id = first.payload["requestId"].as_str().unwrap();
                            conn.reply(
                                first,
                                true,
                                Some(json!({ "requestId": req_id, "status": "completed", "reasonCode": "completed" })),
                            )
                            .unwrap();
                        }
                    }
                    _ => {}
                }
            }
        }
        assert!(saw_cancel);
        let second = second_invoke.expect("must receive second feature-invoke");
        let second_req_id = second.payload["requestId"].as_str().unwrap().to_string();
        conn.reply(
            &second,
            true,
            Some(json!({ "requestId": second_req_id, "status": "completed", "reasonCode": "completed" })),
        )
        .unwrap();
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            if let Some(msg) = conn.poll(Duration::from_millis(30)).unwrap() {
                if msg.kind == "host-ownership-sync" {
                    conn.reply(&msg, true, Some(json!({ "exiting": false }))).unwrap();
                }
            }
        }
    });

    let mut session = HostSession::new(server.accept().unwrap());
    let req1 = webtools_ipc::new_request_id();
    let out1 = session
        .begin_feature_invoke(&req1, "dev.webtools.ocr", "ocr-screenshot-copy", "hotkey")
        .unwrap();
    assert!(matches!(out1, webtools_ipc::BeginFeatureInvokeOutcome::Pending { .. }));

    // 取消第一笔调用 -> 立即结算一次为 cancelled
    assert!(session
        .cancel_pending_feature_invoke(&req1, "dev.webtools.ocr", "ocr-screenshot-copy")
        .unwrap());
    let settled1 = session.take_completed_feature_invokes();
    assert_eq!(settled1.len(), 1);
    assert_eq!(settled1[0].business_request_id, req1);
    assert_eq!(settled1[0].outcome.as_ref().unwrap().result.as_ref().unwrap()["status"], json!("cancelled"));

    // 给第一笔迟到 ACK 留出到达时间，随后发起第二笔调用
    let pump_until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < pump_until {
        let _ = session.pump(Duration::from_millis(20));
    }
    assert!(session.take_completed_feature_invokes().is_empty(), "迟到 ACK 不得重复结算第一笔调用");

    let req2 = webtools_ipc::new_request_id();
    let out2 = session
        .begin_feature_invoke(&req2, "dev.webtools.ocr", "ocr-screenshot-copy", "hotkey")
        .unwrap();
    assert!(matches!(out2, webtools_ipc::BeginFeatureInvokeOutcome::Pending { .. }));

    let mut settled2 = Vec::new();
    let wait2 = Instant::now() + Duration::from_secs(3);
    while Instant::now() < wait2 && settled2.is_empty() {
        let _ = session.pump(Duration::from_millis(20));
        settled2.extend(session.take_completed_feature_invokes());
    }
    assert_eq!(settled2.len(), 1);
    assert_eq!(settled2[0].business_request_id, req2);
    assert_eq!(settled2[0].outcome.as_ref().unwrap().result.as_ref().unwrap()["status"], json!("completed"));

    client_thread.join().unwrap();
}
