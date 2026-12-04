use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use webtools_ipc::session::InputSimRequest;
use webtools_ipc::{Connection, Envelope, HostSession, PipeServer};

#[test]
fn plugin_input_sim_and_screen_pixel_negotiate_and_validate_strictly() {
    let name = format!("WebTools.input.sim.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let seen = Arc::new(Mutex::new(Vec::<InputSimRequest>::new()));
    let seen_server = Arc::clone(&seen);

    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_input_sim_handler(Box::new(move |req| {
            seen_server.lock().unwrap().push(req.clone());
            match req {
                InputSimRequest::GetCursorPoint => Ok(json!({ "x": 120, "y": 340 })),
                _ => Ok(json!({ "ok": true })),
            }
        }));
        session.set_screen_pixel_handler(Box::new(|x, y| {
            Ok(json!({ "hex": "#AABBCC", "r": 170, "g": 187, "b": 204, "x": x, "y": y }))
        }));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if session.pump(Duration::from_millis(50)).is_err() {
                break;
            }
        }
    });

    let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();

    // 1. post-hello 能力协商返回 plugin-input-sim-v1 与 plugin-screen-pixel-v1
    let neg = client
        .request(
            &Envelope::new(
                "plugin-host-capabilities-negotiate-v1",
                json!({ "capabilities": ["plugin-input-sim-v1", "plugin-screen-pixel-v1"] }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(neg.ok);
    assert_eq!(
        neg.result.unwrap()["capabilities"],
        json!(["plugin-input-sim-v1", "plugin-screen-pixel-v1"])
    );

    // 2. 危险组合键表驱动黑名单必须返回 UNSUPPORTED_COMBINATION
    for (key, mods) in [
        ("delete", json!(["ctrl", "alt"])),
        ("l", json!(["meta"])),
        ("r", json!(["meta"])),
        ("x", json!(["meta"])),
        ("f4", json!(["alt"])),
    ] {
        let res = client
            .request(
                &Envelope::new(
                    "plugin-input-keyboard-tap-v1",
                    json!({ "key": key, "modifiers": mods }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(!res.ok, "combo {key}+{mods} must be rejected");
        assert_eq!(res.error.unwrap().code, "UNSUPPORTED_COMBINATION");
    }

    // 3. 合法按键、输入、鼠标与取色调用放行
    let tap = client
        .request(
            &Envelope::new(
                "plugin-input-keyboard-tap-v1",
                json!({ "key": "C", "modifiers": ["CTRL"] }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(tap.ok);

    let typed = client
        .request(
            &Envelope::new("plugin-input-type-text-v1", json!({ "text": "hello" })),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(typed.ok);

    // 超 4096 字符必须返回 LIMIT_EXCEEDED
    let too_long = client
        .request(
            &Envelope::new(
                "plugin-input-type-text-v1",
                json!({ "text": "x".repeat(4097) }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(!too_long.ok);
    assert_eq!(too_long.error.unwrap().code, "LIMIT_EXCEEDED");

    let mv = client
        .request(
            &Envelope::new("plugin-input-mouse-move-v1", json!({ "x": -100, "y": 500 })),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(mv.ok);

    let click = client
        .request(
            &Envelope::new(
                "plugin-input-mouse-click-v1",
                json!({ "button": "right", "double": true }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(click.ok);

    let cursor = client
        .request(
            &Envelope::new("plugin-input-cursor-point-v1", json!({})),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(cursor.ok);
    assert_eq!(cursor.result.unwrap(), json!({ "x": 120, "y": 340 }));

    let pixel = client
        .request(
            &Envelope::new("plugin-screen-pixel-color-v1", json!({ "x": 120, "y": 340 })),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(pixel.ok);
    assert_eq!(pixel.result.unwrap()["hex"], json!("#AABBCC"));

    // 越界坐标必须被拒绝
    let bad_pixel = client
        .request(
            &Envelope::new("plugin-screen-pixel-color-v1", json!({ "x": 40000, "y": 0 })),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(!bad_pixel.ok);
    assert_eq!(bad_pixel.error.unwrap().code, "INVALID_REQUEST");

    drop(client);
    host.join().unwrap();

    let recorded = seen.lock().unwrap();
    assert_eq!(recorded.len(), 5);
    assert_eq!(
        recorded[0],
        InputSimRequest::KeyboardTap {
            key: "c".into(),
            modifiers: vec!["ctrl".into()],
        }
    );
}

#[test]
fn plugin_input_keyboard_tap_rejects_f04_and_f_plus_4_as_invalid_and_blocks_alt_f4() {
    let name = format!("WebTools.input.fkeys.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();

    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_input_sim_handler(Box::new(|_| Ok(json!({ "ok": true }))));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if session.pump(Duration::from_millis(50)).is_err() {
                break;
            }
        }
    });

    let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();

    // f04 与 f+4 必须作为未知键返回 INVALID_REQUEST，不得绕过黑名单
    for key in ["f04", "f+4"] {
        let res = client
            .request(
                &Envelope::new(
                    "plugin-input-keyboard-tap-v1",
                    json!({ "key": key, "modifiers": ["alt"] }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(!res.ok, "{key}+alt must be rejected");
        assert_eq!(res.error.unwrap().code, "INVALID_REQUEST");
    }

    // f4 + alt 走危险快捷键黑名单返回 UNSUPPORTED_COMBINATION
    let alt_f4 = client
        .request(
            &Envelope::new(
                "plugin-input-keyboard-tap-v1",
                json!({ "key": "f4", "modifiers": ["alt"] }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(!alt_f4.ok);
    assert_eq!(alt_f4.error.unwrap().code, "UNSUPPORTED_COMBINATION");

    drop(client);
    host.join().unwrap();
}

#[test]
fn send_invoke_omits_active_window_when_combined_payload_exceeds_16kb() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let name = format!("WebTools.invoke.budget.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let received_invoke = Arc::new(Mutex::new(None::<serde_json::Value>));
    let received_client = Arc::clone(&received_invoke);
    let negotiated_done = Arc::new(AtomicBool::new(false));
    let negotiated_client = Arc::clone(&negotiated_done);

    let manager_thread = std::thread::spawn(move || {
        let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();
        // 先协商 active-window-context-v1，确保 HostSession 开启 activeWindow 注入
        let neg = client
            .request(
                &Envelope::new(
                    "plugin-host-capabilities-negotiate-v1",
                    json!({ "capabilities": ["active-window-context-v1"] }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(neg.ok);
        negotiated_client.store(true, Ordering::SeqCst);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let Ok(Some(msg)) = client.poll(Duration::from_millis(50)) else {
                continue;
            };
            if msg.kind == "host-ownership-sync" {
                client
                    .send(&Envelope::new(
                        "ack",
                        json!({
                            "replyToId": msg.request_id,
                            "replyToType": msg.kind,
                            "ok": true,
                            "result": { "exiting": false },
                        }),
                    ))
                    .unwrap();
            } else if msg.kind == "feature-invoke" {
                *received_client.lock().unwrap() = Some(msg.payload.clone());
                client
                    .send(&Envelope::new(
                        "ack",
                        json!({
                            "replyToId": msg.request_id,
                            "replyToType": msg.kind,
                            "ok": true,
                            "result": { "requestId": msg.payload["requestId"], "status": "accepted", "reasonCode": "accepted" },
                        }),
                    ))
                    .unwrap();
                break;
            }
        }
    });

    let mut session = HostSession::new(server.accept().unwrap());
    // 驱动一次协商处理
    let neg_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < neg_deadline {
        let _ = session.pump(Duration::from_millis(20));
        if negotiated_done.load(Ordering::SeqCst) {
            break;
        }
    }
    assert!(negotiated_done.load(Ordering::SeqCst));

    // 构造接近 16KB 的合法多文件选区（60 条约 265B JSON 项 ≈ 16.0KB <= 16,384，加上 ~620B activeWindow 后 > 16,384）
    let long_segment = "a".repeat(224);
    let items: Vec<(webtools_ipc::projection::ContextKind, String)> = (0..60)
        .map(|i| {
            (
                webtools_ipc::projection::ContextKind::Files,
                format!("C:\\dir\\{i:02}-{long_segment}.txt"),
            )
        })
        .collect();
    let selection = webtools_ipc::projection::Selection::items(items);

    // 合法但加上后会撑爆 16KB 预算的 activeWindow
    let active_window = json!({
        "processName": "Code.exe",
        "className": "Chrome_WidgetWin_1",
        "title": "T".repeat(500),
        "pid": 1234,
        "rect": { "x": 0, "y": 0, "width": 1920, "height": 1080 },
    });
    session.set_next_active_window(Some(active_window));

    let ack = session
        .feature_invoke_with_selection(
            "6528d127-0182-4a60-9e4b-8c89070c50f0",
            "dev.example.files",
            "batch",
            &selection,
            "super-panel",
        )
        .expect("oversized activeWindow must degrade without returning Err");
    assert!(ack.ok);

    manager_thread.join().unwrap();
    let invoke_payload = received_invoke
        .lock()
        .unwrap()
        .clone()
        .expect("manager must receive feature-invoke");
    assert!(
        invoke_payload.get("activeWindow").is_none(),
        "activeWindow should be omitted when combined payload exceeds 16KB"
    );
}

#[test]
fn renegotiation_without_active_window_resets_active_window_flag() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let name = format!("WebTools.renegotiate.reset.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let received_invoke = Arc::new(Mutex::new(None::<serde_json::Value>));
    let received_client = Arc::clone(&received_invoke);
    let renegotiated_done = Arc::new(AtomicBool::new(false));
    let renegotiated_client = Arc::clone(&renegotiated_done);

    let manager_thread = std::thread::spawn(move || {
        let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();
        // 首次协商开启 active-window-context-v1
        let first = client
            .request(
                &Envelope::new(
                    "plugin-host-capabilities-negotiate-v1",
                    json!({ "capabilities": ["active-window-context-v1"] }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(first.ok);
        assert_eq!(first.result.unwrap()["capabilities"], json!(["active-window-context-v1"]));

        // 二次协商移除 active-window-context-v1，宿主必须将 active_window_negotiated 复位为 false
        let second = client
            .request(
                &Envelope::new(
                    "plugin-host-capabilities-negotiate-v1",
                    json!({ "capabilities": [] }),
                ),
                Duration::from_secs(2),
            )
            .unwrap();
        assert!(second.ok);
        assert_eq!(second.result.unwrap()["capabilities"], json!([]));
        renegotiated_client.store(true, Ordering::SeqCst);

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let Ok(Some(msg)) = client.poll(Duration::from_millis(50)) else {
                continue;
            };
            if msg.kind == "host-ownership-sync" {
                client
                    .send(&Envelope::new(
                        "ack",
                        json!({
                            "replyToId": msg.request_id,
                            "replyToType": msg.kind,
                            "ok": true,
                            "result": { "exiting": false },
                        }),
                    ))
                    .unwrap();
            } else if msg.kind == "feature-invoke" {
                *received_client.lock().unwrap() = Some(msg.payload.clone());
                client
                    .send(&Envelope::new(
                        "ack",
                        json!({
                            "replyToId": msg.request_id,
                            "replyToType": msg.kind,
                            "ok": true,
                            "result": { "requestId": msg.payload["requestId"], "status": "accepted", "reasonCode": "accepted" },
                        }),
                    ))
                    .unwrap();
                break;
            }
        }
    });

    let mut session = HostSession::new(server.accept().unwrap());
    let neg_deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::time::Instant::now() < neg_deadline {
        let _ = session.pump(Duration::from_millis(20));
        if renegotiated_done.load(Ordering::SeqCst) {
            break;
        }
    }
    assert!(renegotiated_done.load(Ordering::SeqCst));

    let selection = webtools_ipc::projection::Selection::items(vec![(
        webtools_ipc::projection::ContextKind::Files,
        "C:\\demo.txt".to_string(),
    )]);
    session.set_next_active_window(Some(json!({
        "processName": "Code.exe",
        "className": "Chrome_WidgetWin_1",
        "title": "WebTools",
        "pid": 1234,
        "rect": { "x": 0, "y": 0, "width": 1280, "height": 720 },
    })));

    let ack = session
        .feature_invoke_with_selection(
            "6528d127-0182-4a60-9e4b-8c89070c50f1",
            "dev.example.files",
            "batch",
            &selection,
            "super-panel",
        )
        .unwrap();
    assert!(ack.ok);

    manager_thread.join().unwrap();
    let invoke_payload = received_invoke
        .lock()
        .unwrap()
        .clone()
        .expect("manager must receive feature-invoke");
    assert!(
        invoke_payload.get("activeWindow").is_none(),
        "activeWindow must not be injected after renegotiation drops active-window-context-v1"
    );
}
