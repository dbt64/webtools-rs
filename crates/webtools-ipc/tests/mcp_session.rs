use serde_json::json;
use std::{sync::mpsc, time::Duration};
use webtools_ipc::{mcp::McpCallRequest, Connection, Envelope, HostSession, PipeServer};
#[test]
fn closing_ownership_ack_keeps_the_tool_demonstrably_undelivered() {
    let name = format!("WebTools.mcp.exiting.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_mcp_handler(Box::new(|_, _| Ok(json!({}))));
        session.pump(Duration::from_secs(2)).unwrap();
        session.begin_mcp_call(&McpCallRequest { call_id:"survive-exit".into(),tool_name:"org.test.note".into(),arguments:json!({}),deadline_unix_ms:9999999999999 }).unwrap();
        session.pump(Duration::from_secs(2)).unwrap();
        assert!(session.closing);
        assert!(session.take_completed_mcp_calls().is_empty());
        assert_eq!(session.take_undelivered_mcp_calls(),vec!["survive-exit"]);
    });
    let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();
    client.request(&Envelope::new("mcp-gateway-negotiate-v1", json!({"capability":"plugin-mcp-gateway-v1"})),Duration::from_secs(2)).unwrap();
    let owner = client.poll(Duration::from_secs(2)).unwrap().unwrap();
    assert_eq!(owner.kind,"host-ownership-sync");
    client.reply(&owner,true,Some(json!({"exiting":true}))).unwrap();
    host.join().unwrap();
}
#[test]
fn mcp_ack_during_legacy_request_is_not_lost_and_dispatch_waits_for_ownership() {
    let name = format!("WebTools.mcp.session.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let (tx, rx) = mpsc::channel();
    let (finished_tx, finished_rx) = mpsc::channel();
    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_mcp_handler(Box::new(|_, _| Ok(json!({}))));
        session.set_mcp_pump(Box::new(move |session| {
            for completed in session.take_completed_mcp_calls() {
                finished_tx.send(completed).unwrap();
            }
            Ok(())
        }));
        session.pump(Duration::from_secs(3)).unwrap();
        session
            .begin_mcp_call(&McpCallRequest {
                call_id: "mcp-one".into(),
                tool_name: "org.test.note".into(),
                arguments: json!({}),
                deadline_unix_ms: 9999999999999,
            })
            .unwrap();
        tx.send(()).unwrap();
        // A legacy synchronous operation must route, rather than discard, asynchronous acks.
        let ack = session
            .request(
                &Envelope::new("legacy-test", json!({})),
                Duration::from_secs(3),
            )
            .unwrap();
        assert!(ack.ok);
    });
    let mut client = Connection::connect(&name, Duration::from_secs(3)).unwrap();
    let negotiated = client
        .request(
            &Envelope::new(
                "mcp-gateway-negotiate-v1",
                json!({"capability":"plugin-mcp-gateway-v1"}),
            ),
            Duration::from_secs(3),
        )
        .unwrap();
    assert!(negotiated.ok);
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let mut legacy = None;
    let mut owner_acks = 0;
    loop {
        let message = client.poll(Duration::from_secs(3)).unwrap().unwrap();
        match message.kind.as_str() {
            "host-ownership-sync" => {
                owner_acks += 1;
                client
                    .reply(&message, true, Some(json!({"exiting":false})))
                    .unwrap();
            }
            "legacy-test" => legacy = Some(message),
            "mcp-call-v1" => {
                assert_eq!(
                    owner_acks, 2,
                    "MCP cannot run before queued and delivered ownership acknowledgements"
                );
                client.reply(&message,true,Some(json!({"callId":"mcp-one","status":"completed","result":{"content":[{"type":"text","text":"ok"}],"structuredContent":{"text":"ok"}}}))).unwrap();
                let completed = finished_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("MCP completion must be delivered before legacy operation ends");
                assert_eq!(completed.call_id, "mcp-one");
                assert_eq!(
                    completed.result.as_ref().unwrap()["structuredContent"]["text"],
                    "ok"
                );
                client
                    .reply(&legacy.take().unwrap(), true, Some(json!({})))
                    .unwrap();
                break;
            }
            _ => panic!("unexpected message {}", message.kind),
        }
    }
    host.join().unwrap();
}
#[test]
fn cancel_before_ownership_ack_never_dispatches_tool() {
    let name = format!("WebTools.mcp.cancel.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let (tx, rx) = mpsc::channel();
    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_mcp_handler(Box::new(|_, _| Ok(json!({}))));
        session.pump(Duration::from_secs(3)).unwrap();
        session
            .begin_mcp_call(&McpCallRequest {
                call_id: "cancel-me".into(),
                tool_name: "org.test.note".into(),
                arguments: json!({}),
                deadline_unix_ms: 9999999999999,
            })
            .unwrap();
        session.begin_mcp_cancel("cancel-me").unwrap();
        let result = session.take_completed_mcp_calls();
        assert_eq!(result[0].status, "cancelled");
        tx.send(()).unwrap();
        session.pump(Duration::from_secs(3)).unwrap();
    });
    let mut client = Connection::connect(&name, Duration::from_secs(3)).unwrap();
    client
        .request(
            &Envelope::new(
                "mcp-gateway-negotiate-v1",
                json!({"capability":"plugin-mcp-gateway-v1"}),
            ),
            Duration::from_secs(3),
        )
        .unwrap();
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let sync = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(sync.kind, "host-ownership-sync");
    client.reply(&sync, true, Some(json!({}))).unwrap();
    host.join().unwrap();
}

#[test]
fn active_shutdown_waiting_for_ack_blocks_new_mcp_advancement_and_accepts_sent_completion() {
    let name = format!("WebTools.mcp.active_shutdown.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (shutdown_tx, shutdown_rx) = mpsc::channel();

    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_mcp_handler(Box::new(|_, _| Ok(json!({}))));
        session.set_mcp_pump(Box::new(|_| Ok(())));
        // 1. 协商 MCP 能力
        session.pump(Duration::from_secs(3)).unwrap();

        // 2. 启动 3 个处于不同阶段的调用：
        //    - mcp-sent -> 推进到 phase 2（已发 mcp-call-v1）
        //    - mcp-phase1 -> 推进到 phase 1（已发第二次 host-ownership-sync，尚未发 mcp-call-v1）
        //    - mcp-phase0 -> 停在 phase 0（已发第一次 host-ownership-sync，尚未发 mcp-call-v1）
        for id in ["mcp-sent", "mcp-phase1", "mcp-phase0"] {
            session
                .begin_mcp_call(&McpCallRequest {
                    call_id: id.into(),
                    tool_name: "org.test.note".into(),
                    arguments: json!({ "id": id }),
                    deadline_unix_ms: 9999999999999,
                })
                .unwrap();
        }
        ready_tx.send(()).unwrap();
        // 消费前 3 个 ownership ACK，让 mcp-sent 走到 phase 2、mcp-phase1 走到 phase 1
        for _ in 0..3 {
            assert_eq!(session.pump(Duration::from_secs(3)).unwrap(), true);
        }
        assert!(
            !session.closing,
            "closing must still be false right before entering active shutdown"
        );
        shutdown_tx.send(()).unwrap();

        // 3. 发起主动退出：在收到 shutdown-manager ACK 前，对端会先送来
        //    mcp-phase0 / mcp-phase1 的 ownership ACK 与 mcp-sent 的完成 ACK
        session.shutdown_manager(Duration::from_secs(3)).unwrap();

        let completed = session.take_completed_mcp_calls();
        assert_eq!(completed.len(), 1, "only the already-sent call should complete");
        assert_eq!(completed[0].call_id, "mcp-sent");
        assert_eq!(completed[0].status, "completed");
        assert_eq!(
            completed[0].result.as_ref().unwrap()["structuredContent"]["answer"],
            "done-during-shutdown"
        );

        let mut undelivered = session.take_undelivered_mcp_calls();
        undelivered.sort();
        assert_eq!(
            undelivered,
            vec!["mcp-phase0".to_string(), "mcp-phase1".to_string()],
            "unsent calls must stay undelivered; sent call must never appear as undelivered"
        );
    });

    let mut client = Connection::connect(&name, Duration::from_secs(3)).unwrap();
    client
        .request(
            &Envelope::new(
                "mcp-gateway-negotiate-v1",
                json!({"capability":"plugin-mcp-gateway-v1"}),
            ),
            Duration::from_secs(3),
        )
        .unwrap();
    ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();

    // 依次收到 3 个 phase-0 ownership sync：mcp-sent, mcp-phase1, mcp-phase0
    let sync_sent_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    let sync_p1_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    let sync_p0_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(sync_sent_p0.kind, "host-ownership-sync");
    assert_eq!(sync_p1_p0.kind, "host-ownership-sync");
    assert_eq!(sync_p0_p0.kind, "host-ownership-sync");

    // 推进 mcp-sent: phase 0 -> phase 1 -> phase 2 (发出 mcp-call-v1)
    client
        .reply(&sync_sent_p0, true, Some(json!({"exiting": false})))
        .unwrap();
    let sync_sent_p1 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(sync_sent_p1.kind, "host-ownership-sync");
    client
        .reply(&sync_sent_p1, true, Some(json!({"exiting": false})))
        .unwrap();
    let sent_tool = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(sent_tool.kind, "mcp-call-v1");
    assert_eq!(sent_tool.payload["callId"], "mcp-sent");

    // 推进 mcp-phase1: phase 0 -> phase 1（扣住 phase 1 的 ACK 等 shutdown 期间发）
    client
        .reply(&sync_p1_p0, true, Some(json!({"exiting": false})))
        .unwrap();
    let sync_p1_p1 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(sync_p1_p1.kind, "host-ownership-sync");

    shutdown_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    let shutdown_req = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(shutdown_req.kind, "shutdown-manager");

    // 在回复 shutdown-manager ACK 之前，故意先发未发送调用的 ownership ACK（exiting=false）
    client
        .reply(&sync_p0_p0, true, Some(json!({"exiting": false})))
        .unwrap();
    client
        .reply(&sync_p1_p1, true, Some(json!({"exiting": false})))
        .unwrap();
    // 再发已发送调用 mcp-sent 的有效完成结果
    client
        .reply(
            &sent_tool,
            true,
            Some(json!({
                "callId": "mcp-sent",
                "status": "completed",
                "result": {
                    "content": [{"type": "text", "text": "ok"}],
                    "structuredContent": {"answer": "done-during-shutdown"}
                }
            })),
        )
        .unwrap();

    // 等待 80ms 验证宿主绝不会因上面的 ownership ACK 推进发出新的 host-ownership-sync 或 mcp-call-v1
    assert!(
        client.poll(Duration::from_millis(80)).unwrap().is_none(),
        "host must NOT send any new host-ownership-sync or mcp-call-v1 while waiting for shutdown-manager ACK"
    );

    // 最后回复 shutdown-manager ACK
    client.reply(&shutdown_req, true, Some(json!({}))).unwrap();
    host.join().unwrap();
}

#[test]
fn passive_shutdown_pump_accepts_sent_mcp_completion_and_never_advances_unsent() {
    let name = format!("WebTools.mcp.passive_shutdown.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();

    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_mcp_handler(Box::new(|_, _| Ok(json!({}))));
        session.pump(Duration::from_secs(3)).unwrap();

        for id in ["mcp-done", "mcp-lost", "mcp-unsent"] {
            session
                .begin_mcp_call(&McpCallRequest {
                    call_id: id.into(),
                    tool_name: "org.test.note".into(),
                    arguments: json!({ "id": id }),
                    deadline_unix_ms: 9999999999999,
                })
                .unwrap();
        }
        ready_tx.send(()).unwrap();

        // 4 个 ownership ACK 让 mcp-done 与 mcp-lost 进入 phase 2；再收 1 条 electron-host-closing
        for _ in 0..5 {
            assert_eq!(session.pump(Duration::from_secs(3)).unwrap(), true);
        }
        assert!(session.closing);
        assert!(session.closing_acknowledged);

        // 退出期专用 pump（不调用 service_mcp）：接收 mcp-unsent 的 ownership ACK 和 mcp-done 的完成结果
        assert_eq!(session.pump_for_shutdown(Duration::from_secs(3)).unwrap(), true);
        assert_eq!(session.pump_for_shutdown(Duration::from_secs(3)).unwrap(), true);

        let completed = session.take_completed_mcp_calls();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].call_id, "mcp-done");
        assert_eq!(completed[0].status, "completed");

        // mcp-unsent 未发送可重试；mcp-lost 已发送无回复绝不能进入 undelivered 重放
        assert_eq!(session.take_undelivered_mcp_calls(), vec!["mcp-unsent"]);
        done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    });

    let mut client = Connection::connect(&name, Duration::from_secs(3)).unwrap();
    client
        .request(
            &Envelope::new(
                "mcp-gateway-negotiate-v1",
                json!({"capability":"plugin-mcp-gateway-v1"}),
            ),
            Duration::from_secs(3),
        )
        .unwrap();
    ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();

    let sync_done_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    let sync_lost_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    let sync_unsent_p0 = client.poll(Duration::from_secs(3)).unwrap().unwrap();

    // 推进 mcp-done 到 phase 2
    client.reply(&sync_done_p0, true, Some(json!({"exiting": false}))).unwrap();
    let sync_done_p1 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    client.reply(&sync_done_p1, true, Some(json!({"exiting": false}))).unwrap();
    let done_tool = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(done_tool.kind, "mcp-call-v1");

    // 推进 mcp-lost 到 phase 2（后续故意不回结果）
    client.reply(&sync_lost_p0, true, Some(json!({"exiting": false}))).unwrap();
    let sync_lost_p1 = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    client.reply(&sync_lost_p1, true, Some(json!({"exiting": false}))).unwrap();
    let lost_tool = client.poll(Duration::from_secs(3)).unwrap().unwrap();
    assert_eq!(lost_tool.kind, "mcp-call-v1");
    assert_eq!(lost_tool.payload["callId"], "mcp-lost");

    // 触发被动退出
    let closing_ack = client
        .request(&Envelope::new("electron-host-closing", json!({})), Duration::from_secs(3))
        .unwrap();
    assert!(closing_ack.ok);

    // 被动退出期间：先发 mcp-unsent 的 ownership ACK，再发 mcp-done 的完成结果
    client
        .reply(&sync_unsent_p0, true, Some(json!({"exiting": false})))
        .unwrap();
    client
        .reply(
            &done_tool,
            true,
            Some(json!({
                "callId": "mcp-done",
                "status": "completed",
                "result": { "content": [{"type": "text", "text": "passive-ok"}] }
            })),
        )
        .unwrap();
    assert!(
        client.poll(Duration::from_millis(80)).unwrap().is_none(),
        "passive shutdown must not emit any new MCP frames"
    );
    done_tx.send(()).unwrap();
    host.join().unwrap();
}
