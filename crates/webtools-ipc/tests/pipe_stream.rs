use std::fs::OpenOptions;
use std::io::{self, Write};
use std::sync::mpsc;
use std::time::Duration;
use webtools_ipc::{
    encode, new_request_id, Connection, Envelope, PipeServer, ProtocolError, MAX_MESSAGE_BYTES,
};

fn pair() -> (Connection, Connection) {
    let name = format!("WebTools.Stream.{}", new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    // Exercise the client-won-the-race path in ConnectNamedPipe.
    let client = Connection::connect(&name, Duration::from_secs(1)).unwrap();
    (server.accept().unwrap(), client)
}

#[test]
fn repeated_timeouts_preserve_inflight_read_after_moving_connection() {
    let (mut receiver, mut sender) = pair();
    for _ in 0..4 {
        assert!(receiver.poll(Duration::from_millis(3)).unwrap().is_none());
    }
    let rx = std::thread::spawn(move || {
        let mut ids = Vec::new();
        for _ in 0..3 {
            ids.push(
                receiver
                    .poll(Duration::from_secs(2))
                    .unwrap()
                    .unwrap()
                    .request_id,
            );
        }
        ids
    });
    let mut ids = Vec::new();
    for index in 0..3 {
        let msg = Envelope::new("burst", serde_json::json!({"index":index}));
        sender.send(&msg).unwrap();
        ids.push(msg.request_id);
    }
    assert_eq!(rx.join().unwrap(), ids);
}

#[test]
fn duplex_request_and_large_reply_while_both_reads_are_pending() {
    let (mut host, mut client) = pair();
    assert!(host.poll(Duration::ZERO).unwrap().is_none());
    assert!(client.poll(Duration::ZERO).unwrap().is_none());
    let peer = std::thread::spawn(move || {
        let request = client.poll(Duration::from_secs(2)).unwrap().unwrap();
        client
            .reply(
                &request,
                true,
                Some(serde_json::json!({"data":"z".repeat(200_000)})),
            )
            .unwrap();
    });
    let ack = host
        .request(
            &Envelope::new("roundtrip", serde_json::json!({})),
            Duration::from_secs(3),
        )
        .unwrap();
    assert!(ack.ok);
    assert_eq!(ack.result.unwrap()["data"].as_str().unwrap().len(), 200_000);
    peer.join().unwrap();
}

#[test]
fn dropping_with_read_in_flight_disconnects_peer_instead_of_timing_out() {
    for _ in 0..16 {
        let (mut host, mut client) = pair();
        assert!(host.poll(Duration::ZERO).unwrap().is_none());
        assert!(client.poll(Duration::ZERO).unwrap().is_none());
        drop(client);
        assert!(matches!(host.poll(Duration::from_secs(1)),
            Err(ProtocolError::Io(err)) if err.kind() == io::ErrorKind::BrokenPipe));
    }
}

#[test]
fn cancellable_accept_stops_after_submission_and_releases_pipe_name() {
    use std::sync::atomic::{AtomicBool, Ordering};
    for cancel_via_tick in [false, true] {
        let name = format!("WebTools.Cancel.{}", new_request_id());
        let server = PipeServer::bind(&name).unwrap();
        let cancel = AtomicBool::new(false);
        let mut ticks = 0;
        let result = server.accept_until_with_tick(&cancel, Duration::from_secs(1), || {
            ticks += 1;
            if ticks == 2 {
                if cancel_via_tick {
                    return false;
                }
                cancel.store(true, Ordering::SeqCst);
            }
            true
        });
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::Interrupted);
        assert!(ticks >= 2);
        drop(PipeServer::bind(&name).unwrap());
    }
}

#[test]
fn incomplete_header_and_body_survive_short_polls() {
    let name = format!("WebTools.Test.{}", new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let mut writer = OpenOptions::new()
        .write(true)
        .open(format!(r"\\.\pipe\{name}"))
        .unwrap();
    let mut connection = server.accept().unwrap();
    let first = Envelope::new("first", serde_json::json!({"message":"测试"}));
    let second = Envelope::new("second", serde_json::json!({}));
    let wire = encode(&first).unwrap();
    let (advance, next) = mpsc::channel();
    let (written, received) = mpsc::channel();
    writer.write_all(&wire[..2]).unwrap();
    let peer = std::thread::spawn(move || {
        for chunk in [&wire[2..8], &wire[8..], &encode(&second).unwrap()] {
            if next.recv_timeout(Duration::from_millis(500)).is_err() {
                return;
            }
            writer.write_all(chunk).unwrap();
            if written.send(()).is_err() {
                return;
            }
        }
        let _ = next.recv_timeout(Duration::from_secs(2));
    });

    assert!(matches!(
        connection.poll(Duration::from_millis(30)),
        Ok(None)
    ));
    advance.send(()).unwrap();
    received.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(
        connection.poll(Duration::from_millis(30)),
        Ok(None)
    ));
    advance.send(()).unwrap();
    let accepted = connection.poll(Duration::from_secs(2)).unwrap().unwrap();
    assert_eq!(accepted.request_id, first.request_id);
    assert_eq!(accepted.payload, first.payload);
    advance.send(()).unwrap();
    assert_eq!(
        connection
            .poll(Duration::from_secs(2))
            .unwrap()
            .unwrap()
            .kind,
        "second"
    );
    advance.send(()).unwrap();
    peer.join().unwrap();
}

#[test]
fn abandoned_frame_times_out_with_the_pipe_still_open() {
    let name = format!("WebTools.Test.{}", new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let mut writer = OpenOptions::new()
        .write(true)
        .open(format!(r"\\.\pipe\{name}"))
        .unwrap();
    let mut connection = server.accept().unwrap();
    writer.write_all(&100u32.to_le_bytes()).unwrap();
    let (finish, finished) = mpsc::channel();
    let peer = std::thread::spawn(move || {
        let _ = finished.recv_timeout(Duration::from_secs(8));
        drop(writer);
    });

    let result = connection.poll(Duration::from_secs(7));
    let _ = finish.send(());
    peer.join().unwrap();
    assert!(matches!(result, Err(ProtocolError::Io(e)) if e.kind() == io::ErrorKind::TimedOut));
}

#[test]
fn maximum_frame_followed_by_another_frame_keeps_the_stream_aligned() {
    let name = format!("WebTools.Test.{}", new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let mut writer = OpenOptions::new()
        .write(true)
        .open(format!(r"\\.\pipe\{name}"))
        .unwrap();
    let mut connection = server.accept().unwrap();
    let empty = Envelope::new("maximum", serde_json::json!({"data":""}));
    let overhead = encode(&empty).unwrap().len() - 4;
    let payload_length = MAX_MESSAGE_BYTES - overhead;
    let first = Envelope {
        payload: serde_json::json!({"data":"x".repeat(payload_length)}),
        ..empty
    };
    let mut both = encode(&first).unwrap();
    both.extend(encode(&Envelope::new("next", serde_json::json!({}))).unwrap());
    let (finish, finished) = mpsc::channel();
    let peer = std::thread::spawn(move || {
        writer.write_all(&both).unwrap();
        let _ = finished.recv_timeout(Duration::from_secs(7));
    });

    let received = connection.poll(Duration::from_secs(5)).unwrap().unwrap();
    assert_eq!(
        received.payload["data"].as_str().unwrap().len(),
        payload_length
    );
    assert_eq!(
        connection
            .poll(Duration::from_secs(2))
            .unwrap()
            .unwrap()
            .kind,
        "next"
    );
    finish.send(()).unwrap();
    peer.join().unwrap();
}

/// 精确填充 64KB Named Pipe 出缓冲区而不触发阻塞/毒化，使紧随其后的小帧写入必然挂起。
fn fill_pipe_buffer_without_blocking(conn: &mut Connection) {
    // 构造精确 65536 字节（4 字节长度前缀 + 65532 字节 JSON）的单帧填满 64KB 管道缓冲
    let base = Envelope::new("pad", serde_json::json!({ "p": "" }));
    let base_len = encode(&base).unwrap().len();
    let pad_len = 65_536usize.saturating_sub(base_len);
    let pad = Envelope::new("pad", serde_json::json!({ "p": "x".repeat(pad_len) }));
    assert_eq!(encode(&pad).unwrap().len(), 65_536);
    conn.send(&pad)
        .expect("exact 64KB frame should fit into kernel pipe buffer without blocking");
    assert!(!conn.is_write_poisoned());
}

#[test]
fn bounded_shutdown_write_unblocks_within_deadline_and_poisons_connection_vs_unbounded_send() {
    use std::time::Instant;

    // 1. 修复前基线对照：普通无界 Connection::send 在对端停止读取且缓冲满时无限挂起
    let (mut host_old, peer_old) = pair();
    fill_pipe_buffer_without_blocking(&mut host_old);
    let (done_tx, done_rx) = mpsc::channel::<(Duration, Result<(), String>)>();
    let sender_old = std::thread::spawn(move || {
        let started = Instant::now();
        let res = host_old
            .send(&Envelope::new("shutdown-manager", serde_json::json!({})))
            .map_err(|e| e.to_string());
        let _ = done_tx.send((started.elapsed(), res));
    });
    // 等待 200ms 确认原无界 send 仍阻塞挂起，绝不会自行返回
    assert!(
        done_rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "unbounded Connection::send should remain blocked while peer stops reading"
    );
    // 释放对端句柄解除阻塞并记录真实挂起耗时
    drop(peer_old);
    let (old_elapsed, old_res) = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    sender_old.join().unwrap();
    eprintln!(
        "[r2-pipe-bench] before_fix_unbounded_send_blocked_until_peer_drop={old_elapsed:?} res={old_res:?}"
    );
    assert!(
        old_elapsed >= Duration::from_millis(180),
        "unbounded send must have stayed blocked until peer dropped (elapsed={old_elapsed:?})"
    );

    // 2. 修复后退出有界写入：对端保持存活不读不关，send_until 在 80ms 预算内自主取消并毒化写端
    let (mut host_new, _peer_alive_stalled) = pair();
    fill_pipe_buffer_without_blocking(&mut host_new);
    let started = Instant::now();
    let err = host_new
        .send_until(
            &Envelope::new("shutdown-manager", serde_json::json!({})),
            Instant::now() + Duration::from_millis(80),
        )
        .expect_err("bounded send_until must time out on stalled pipe");
    let new_elapsed = started.elapsed();
    eprintln!("[r2-pipe-bench] after_fix_bounded_send_until_timed_out={new_elapsed:?}");

    assert!(
        matches!(err, ProtocolError::Io(ref e) if e.kind() == io::ErrorKind::TimedOut),
        "expected TimedOut, got {err:?}"
    );
    assert!(
        new_elapsed >= Duration::from_millis(50) && new_elapsed < Duration::from_millis(500),
        "bounded write took unexpected duration: {new_elapsed:?}"
    );
    assert!(
        host_new.is_write_poisoned(),
        "timed-out in-flight write must poison the connection write stream"
    );

    // 毒化后禁止继续发送任何后续帧（防止部分帧后协议损坏或重复发送）
    let follow_up_until = host_new.send_until(
        &Envelope::new("follow-up", serde_json::json!({})),
        Instant::now() + Duration::from_secs(1),
    );
    assert!(matches!(
        follow_up_until,
        Err(ProtocolError::Io(ref e)) if e.kind() == io::ErrorKind::BrokenPipe
    ));
    let follow_up_send = host_new.send(&Envelope::new("follow-up-2", serde_json::json!({})));
    assert!(matches!(
        follow_up_send,
        Err(ProtocolError::Io(ref e)) if e.kind() == io::ErrorKind::BrokenPipe
    ));
}

#[test]
fn shutdown_manager_and_closing_reply_enforce_deadline_and_ack_flag_truthfulness() {
    use std::time::Instant;
    use webtools_ipc::HostSession;

    // 1. shutdown_manager 在管道阻塞时于 deadline 内返回 TimedOut，且 closing_acknowledged 保持 false
    let (mut host_conn, _peer_stalled) = pair();
    fill_pipe_buffer_without_blocking(&mut host_conn);
    let mut session1 = HostSession::new(host_conn);
    let started = Instant::now();
    let err = session1
        .shutdown_manager(Duration::from_millis(80))
        .expect_err("shutdown_manager must time out when write blocks");
    let elapsed = started.elapsed();
    eprintln!("[r2-pipe-bench] shutdown_manager_blocked_write_elapsed={elapsed:?}");
    assert!(matches!(err, ProtocolError::Io(ref e) if e.kind() == io::ErrorKind::TimedOut));
    assert!(elapsed < Duration::from_millis(500));
    assert!(session1.closing);
    assert!(!session1.closing_acknowledged);
    assert!(session1.connection().is_write_poisoned());

    // 2. pump_for_shutdown 收到 electron-host-closing 后回复写入超时 -> closing=true, closing_acknowledged=false
    let (mut host_conn2, mut peer2) = pair();
    peer2
        .send(&Envelope::new("electron-host-closing", serde_json::json!({})))
        .unwrap();
    fill_pipe_buffer_without_blocking(&mut host_conn2);
    let mut session2 = HostSession::new(host_conn2);
    let started2 = Instant::now();
    let err2 = session2
        .pump_for_shutdown(Duration::from_millis(80))
        .expect_err("closing ACK reply must time out on stalled pipe");
    let elapsed2 = started2.elapsed();
    eprintln!("[r2-pipe-bench] closing_ack_blocked_write_elapsed={elapsed2:?}");
    assert!(matches!(err2, ProtocolError::Io(ref e) if e.kind() == io::ErrorKind::TimedOut));
    assert!(elapsed2 < Duration::from_millis(500));
    assert!(session2.closing);
    assert!(
        !session2.closing_acknowledged,
        "closing_acknowledged must stay false when ACK write times out"
    );
    drop(peer2);

    // 3. 对端发完 electron-host-closing 后立即断管 -> dispatch 与 dispatch_during_shutdown 均不置位 closing_acknowledged
    for use_shutdown_pump in [false, true] {
        let (host_conn3, mut peer3) = pair();
        peer3
            .send(&Envelope::new("electron-host-closing", serde_json::json!({})))
            .unwrap();
        drop(peer3);
        let mut session3 = HostSession::new(host_conn3);
        let res = if use_shutdown_pump {
            session3.pump_for_shutdown(Duration::from_secs(1))
        } else {
            session3.pump(Duration::from_secs(1))
        };
        assert!(res.is_err(), "reply to closed pipe must fail");
        assert!(session3.closing);
        assert!(
            !session3.closing_acknowledged,
            "closing_acknowledged must stay false when ACK write fails on broken pipe (shutdown_pump={use_shutdown_pump})"
        );
    }

    // 4. 正常响应：两处路径回复成功后均置位 closing_acknowledged = true
    for use_shutdown_pump in [false, true] {
        let (host_conn4, mut peer4) = pair();
        let req = Envelope::new("electron-host-closing", serde_json::json!({}));
        let req_id = req.request_id.clone();
        peer4.send(&req).unwrap();
        let mut session4 = HostSession::new(host_conn4);
        let res = if use_shutdown_pump {
            session4.pump_for_shutdown(Duration::from_secs(1))
        } else {
            session4.pump(Duration::from_secs(1))
        };
        assert_eq!(res.unwrap(), true);
        assert!(session4.closing);
        assert!(session4.closing_acknowledged);
        let ack = peer4.poll(Duration::from_secs(1)).unwrap().unwrap();
        assert_eq!(ack.kind, "ack");
        assert_eq!(ack.payload["replyToId"], req_id);
        assert_eq!(ack.payload["ok"], true);
    }
}

/// 阻塞测试保护伞：持有对端连接至被测函数通知结束或 watchdog 超时；
/// 若回归导致永久挂起，watchdog 会在超时后主动释放对端句柄解除阻塞，避免测试进程卡死。
fn spawn_peer_watchdog(
    peer: Connection,
    limit: Duration,
) -> (mpsc::Sender<()>, std::thread::JoinHandle<bool>) {
    let (done_tx, done_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let fired = done_rx.recv_timeout(limit).is_err();
        drop(peer);
        fired
    });
    (done_tx, handle)
}

#[test]
fn normal_pump_electron_host_closing_enforces_bounded_write_and_zero_poll_uses_independent_budget() {
    use std::time::Instant;
    use webtools_ipc::HostSession;

    // 1. 普通 session.pump(Duration::ZERO) 收到 electron-host-closing，对端存活停读且缓冲写满 ->
    //    必须按独立 closing_reply_timeout 有界超时取消，绝不永久阻塞，且 closing_acknowledged=false
    let (mut host_conn, mut peer_stalled) = pair();
    peer_stalled
        .send(&Envelope::new("electron-host-closing", serde_json::json!({})))
        .unwrap();
    fill_pipe_buffer_without_blocking(&mut host_conn);
    // 等待对端写入的 electron-host-closing 帧到达内核读缓冲，确保 pump(Duration::ZERO) 立即读到
    std::thread::sleep(Duration::from_millis(15));

    let (done_tx, watchdog) = spawn_peer_watchdog(peer_stalled, Duration::from_millis(1500));
    let mut session = HostSession::new(host_conn);
    session.set_closing_reply_timeout(Duration::from_millis(80));
    let started = Instant::now();
    let err = session
        .pump(Duration::ZERO)
        .expect_err("normal pump must time out replying electron-host-closing on stalled pipe");
    let elapsed = started.elapsed();
    let _ = done_tx.send(());
    let watchdog_fired = watchdog.join().unwrap();

    eprintln!(
        "[r3-pipe-bench] normal_pump_closing_blocked_write_elapsed={elapsed:?} watchdog_fired={watchdog_fired}"
    );
    assert!(
        !watchdog_fired,
        "watchdog must NOT fire; normal dispatch closing reply must self-cancel within deadline"
    );
    assert!(
        matches!(err, ProtocolError::Io(ref e) if e.kind() == io::ErrorKind::TimedOut),
        "expected TimedOut, got {err:?}"
    );
    assert!(
        elapsed >= Duration::from_millis(50) && elapsed < Duration::from_millis(500),
        "unexpected bounded write elapsed={elapsed:?}"
    );
    assert!(session.closing);
    assert!(
        !session.closing_acknowledged,
        "closing_acknowledged must stay false when normal dispatch ACK write times out"
    );
    assert!(
        session.connection().is_write_poisoned(),
        "timed-out closing reply must poison write stream to block subsequent writes"
    );
    assert!(matches!(
        session
            .connection()
            .send(&Envelope::new("after-poison", serde_json::json!({}))),
        Err(ProtocolError::Io(ref e)) if e.kind() == io::ErrorKind::BrokenPipe
    ));

    // 2. 生产真实调用方式 pump(Duration::ZERO) 收到正常 electron-host-closing ->
    //    读取轮询切片为 0，但写入使用独立预算，ACK 必须正常成功写出且 closing_acknowledged=true
    let (host_conn2, mut peer_ok) = pair();
    let closing_req = Envelope::new("electron-host-closing", serde_json::json!({}));
    let closing_id = closing_req.request_id.clone();
    peer_ok.send(&closing_req).unwrap();
    let mut session2 = HostSession::new(host_conn2);
    let mut pumped = false;
    for _ in 0..50 {
        if session2.pump(Duration::ZERO).unwrap() {
            pumped = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(pumped, "pump(Duration::ZERO) should read electron-host-closing");
    assert!(session2.closing);
    assert!(
        session2.closing_acknowledged,
        "pump(Duration::ZERO) must use independent write budget so normal ACK succeeds"
    );
    assert!(!session2.connection().is_write_poisoned());
    let ack = peer_ok.poll(Duration::from_secs(1)).unwrap().unwrap();
    assert_eq!(ack.kind, "ack");
    assert_eq!(ack.payload["replyToId"], closing_id);
    assert_eq!(ack.payload["ok"], true);
}

#[test]
fn normal_request_receiving_electron_host_closing_uses_bounded_write_and_does_not_replay() {
    use std::time::Instant;
    use webtools_ipc::HostSession;

    // 1. 普通 request() 等待其他 ACK 期间，对端发来 electron-host-closing 且停读、管道写满 ->
    //    必须在独立 closing_reply_timeout 内返回 TimedOut，不无限阻塞，不误标 closing_acknowledged
    let (mut host_conn, mut peer_stalled) = pair();
    peer_stalled
        .send(&Envelope::new("electron-host-closing", serde_json::json!({})))
        .unwrap();
    // 预留少量空间先让 open-page 帧能写入内核缓冲，剩余空间不足以容纳随后的 closing ACK
    let open_req = Envelope::new("open-page", serde_json::json!({ "section": "favorites" }));
    let open_len = encode(&open_req).unwrap().len();
    let base = Envelope::new("pad", serde_json::json!({ "p": "" }));
    let base_len = encode(&base).unwrap().len();
    let pad_len = 65_536usize.saturating_sub(base_len + open_len);
    host_conn
        .send(&Envelope::new(
            "pad",
            serde_json::json!({ "p": "z".repeat(pad_len) }),
        ))
        .expect("fill buffer leaving exact room for open-page");

    let (done_tx, watchdog) = spawn_peer_watchdog(peer_stalled, Duration::from_millis(1500));
    let mut session = HostSession::new(host_conn);
    session.set_closing_reply_timeout(Duration::from_millis(80));
    let started = Instant::now();
    let err = session
        .request(&open_req, Duration::from_secs(3))
        .expect_err("request() must fail within bounded closing reply timeout on stalled pipe");
    let elapsed = started.elapsed();
    let _ = done_tx.send(());
    let watchdog_fired = watchdog.join().unwrap();

    eprintln!(
        "[r3-pipe-bench] normal_request_closing_blocked_write_elapsed={elapsed:?} watchdog_fired={watchdog_fired}"
    );
    assert!(!watchdog_fired, "watchdog must NOT fire on request() closing reply");
    assert!(
        matches!(err, ProtocolError::Io(ref e) if e.kind() == io::ErrorKind::TimedOut),
        "expected TimedOut, got {err:?}"
    );
    assert!(elapsed >= Duration::from_millis(50) && elapsed < Duration::from_millis(500));
    assert!(session.closing);
    assert!(!session.closing_acknowledged);
    assert!(session.connection().is_write_poisoned());

    // 2. 正常对端在 request() 等待期间发送 electron-host-closing，再发送业务请求然后关管 ->
    //    closing ACK 正常送达，后续业务走 dispatch_during_shutdown 拒 HOST_CLOSING，绝不重放 open-page
    let (host_conn2, mut peer2) = pair();
    let peer_thread = std::thread::spawn(move || {
        let mut open_count = 0usize;
        let first = peer2.poll(Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(first.kind, "open-page");
        open_count += 1;

        let closing_ack = peer2
            .request(
                &Envelope::new("electron-host-closing", serde_json::json!({})),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(closing_ack.ok);

        let biz_ack = peer2
            .request(
                &Envelope::new("super-panel-settings-get", serde_json::json!({})),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(!biz_ack.ok);
        assert_eq!(biz_ack.error.unwrap().code, "HOST_CLOSING");

        // 确认宿主从未重复发送第二条 open-page
        assert!(peer2.poll(Duration::from_millis(40)).unwrap().is_none());
        assert_eq!(open_count, 1);
        drop(peer2);
    });

    let mut session2 = HostSession::new(host_conn2);
    session2.set_panel_handler(Box::new(|_| {
        panic!("panel_handler must NOT run once closing=true during request()");
    }));
    let req_err = session2
        .request(
            &Envelope::new("open-page", serde_json::json!({ "section": "settings" })),
            Duration::from_secs(3),
        )
        .expect_err("peer closed pipe without answering open-page");
    assert!(matches!(
        req_err,
        ProtocolError::Io(ref e) if e.kind() == io::ErrorKind::BrokenPipe
    ));
    assert!(session2.closing);
    assert!(session2.closing_acknowledged);
    peer_thread.join().unwrap();
}

#[test]
fn open_page_receiving_closing_before_ack_preserves_result_cleans_ownership_and_emits_no_followup_sync() {
    use std::sync::{Arc, Mutex};
    use webtools_ipc::{state::LauncherStateStore, HostOwnership, HostSession};

    let (host_conn, mut peer) = pair();
    let (done_tx, done_rx) = mpsc::channel();
    let peer_thread = std::thread::spawn(move || {
        // 1. 正常完成 acquire_and_sync 的 queued / delivered 两轮 host-ownership-sync
        for _ in 0..2 {
            let sync = peer.poll(Duration::from_secs(2)).unwrap().unwrap();
            assert_eq!(sync.kind, "host-ownership-sync");
            peer.reply(&sync, true, Some(serde_json::json!({ "exiting": false })))
                .unwrap();
        }
        // 2. 收到 open-page 请求
        let open_req = peer.poll(Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(open_req.kind, "open-page");
        assert_eq!(open_req.payload["section"], "favorites");

        // 3. 在回复 open-page ACK 之前先发送 electron-host-closing，并确认宿主回复 closing ACK
        let closing_ack = peer
            .request(
                &Envelope::new("electron-host-closing", serde_json::json!({})),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(closing_ack.ok, "host must acknowledge electron-host-closing");

        // 4. 再返回原 open-page 请求的有效 ACK
        peer.reply(&open_req, true, Some(serde_json::json!({ "opened": true })))
            .unwrap();

        // 5. 保持连接一段时间，确认宿主绝不会再发送 finish_request / end_session 的 host-ownership-sync 或新业务
        assert!(
            peer.poll(Duration::from_millis(120)).unwrap().is_none(),
            "host must NOT send follow-up host-ownership-sync or new requests after closing=true"
        );
        done_tx.send(()).unwrap();
        let _ = peer.poll(Duration::from_millis(50));
    });

    let ownership = HostOwnership::default();
    ownership.begin_session("open-page-session");
    let mut session = HostSession::with_shared_state(
        host_conn,
        Arc::new(Mutex::new(LauncherStateStore::memory())),
        ownership.clone(),
    );

    // 发起真实 open_page：内部执行 acquire -> request("open-page") -> finish_request
    let ack = session
        .open_page("req-open-1", "favorites")
        .expect("open_page must return the valid ACK received after closing");
    assert!(ack.ok);
    assert_eq!(ack.result.as_ref().unwrap()["opened"], true);
    assert!(session.closing);
    assert!(session.closing_acknowledged);

    // 模拟 HostCommand::OpenPage / Invoke / Translation 尾部的 end_session_after 清理与 sync_ownership()
    ownership.end_session("open-page-session");
    let skipped_sync = session
        .sync_ownership()
        .expect("sync_ownership in closing state must short-circuit without I/O error");
    assert!(!skipped_sync.ok);
    assert_eq!(skipped_sync.error.unwrap().code, "HOST_CLOSING");

    // 验证本地 ownership.complete("req-open-1") 与 end_session("open-page-session") 均已干净清理
    assert!(
        !ownership.has_owners(),
        "local request and session ownership must still be cleaned up in closing state"
    );

    // 验证已进入退出态后再次调用 open_page / request 绝不再向连接发包
    let second_open = session.open_page("req-open-2", "settings").unwrap();
    assert!(!second_open.ok);
    assert_eq!(second_open.error.unwrap().code, "HOST_CLOSING");
    assert!(session
        .request(
            &Envelope::new("plugin-task-trigger", serde_json::json!({})),
            Duration::from_secs(1)
        )
        .is_err());

    done_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    drop(session);
    peer_thread.join().unwrap();
}
