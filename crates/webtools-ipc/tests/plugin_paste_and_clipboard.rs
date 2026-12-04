use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use webtools_ipc::session::{PastePayload, SurfaceRequest};
use webtools_ipc::{Connection, Envelope, HostSession, PipeServer};

#[test]
fn plugin_host_capabilities_negotiation_intersects_available_handlers() {
    let name = format!("WebTools.cap.neg.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        // 仅挂载 surface handler，未挂载 clipboard_files handler
        session.set_surface_request_handler(Box::new(|_| true));
        for _ in 0..3 {
            session.pump(Duration::from_secs(2)).unwrap();
        }
    });

    let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();
    let ack = client
        .request(
            &Envelope::new(
                "plugin-host-capabilities-negotiate-v1",
                json!({ "capabilities": ["plugin-paste-v1", "plugin-clipboard-files-v1", "unknown-cap"] }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(ack.ok);
    assert_eq!(
        ack.result.unwrap()["capabilities"],
        json!(["plugin-paste-v1"])
    );

    // 非法负载（多余字段 / 非字符串条目）应被拒绝
    let extra = client
        .request(
            &Envelope::new(
                "plugin-host-capabilities-negotiate-v1",
                json!({ "capabilities": ["plugin-paste-v1"], "extra": 1 }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(!extra.ok);
    assert_eq!(extra.error.unwrap().code, "INVALID_REQUEST");

    let bad_entry = client
        .request(
            &Envelope::new(
                "plugin-host-capabilities-negotiate-v1",
                json!({ "capabilities": [123] }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(!bad_entry.ok);
    assert_eq!(bad_entry.error.unwrap().code, "INVALID_REQUEST");

    host.join().unwrap();
}

#[test]
fn plugin_paste_v1_validates_payloads_whitelists_fields_and_forwards_requests() {
    let name = format!("WebTools.paste.v1.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let observed = Arc::new(Mutex::new(Vec::<SurfaceRequest>::new()));
    let observed_host = Arc::clone(&observed);

    let too_many_paths: Vec<String> = (0..257).map(|i| format!(r"D:\f-{i}.txt")).collect();
    let invalid_cases = vec![
        ("missing kind", json!({ "text": "hi" })),
        ("unsupported kind", json!({ "kind": "image", "dataUrl": "x" })),
        ("extra field on text", json!({ "kind": "text", "text": "hi", "extra": 1 })),
        ("extra field on clipboard", json!({ "kind": "clipboard", "text": "no" })),
        ("extra field on files", json!({ "kind": "files", "paths": [r"D:\a.txt"], "text": "no" })),
        ("non-bool fireAndForget", json!({ "kind": "clipboard", "fireAndForget": "yes" })),
        ("empty text", json!({ "kind": "text", "text": "" })),
        ("text with NUL", json!({ "kind": "text", "text": "a\0b" })),
        ("empty paths", json!({ "kind": "files", "paths": [] })),
        ("paths over 256 limit", json!({ "kind": "files", "paths": too_many_paths })),
        ("path with control char", json!({ "kind": "files", "paths": ["D:\\a\nb.txt"] })),
        ("path with NUL char", json!({ "kind": "files", "paths": ["D:\\a\0b.txt"] })),
    ];
    let total_requests = 4 + invalid_cases.len();

    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_surface_request_handler(Box::new(move |req| {
            observed_host.lock().unwrap().push(req);
            true
        }));
        for _ in 0..total_requests {
            session.pump(Duration::from_secs(2)).unwrap();
        }
    });

    let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();
    // 4 组合法请求
    for payload in [
        json!({ "kind": "text", "text": "hello", "fireAndForget": true }),
        json!({ "kind": "files", "paths": [r"D:\a.txt", r"D:\b.png"] }),
        json!({ "kind": "clipboard" }),
        json!({ "kind": "clipboard", "fireAndForget": false }),
    ] {
        let ack = client
            .request(&Envelope::new("plugin-paste-v1", payload), Duration::from_secs(2))
            .unwrap();
        assert!(ack.ok);
        assert_eq!(ack.result.unwrap()["pasted"], json!(true));
    }

    // 全部非法用例均应被拒绝且不触发 handler
    for (label, payload) in invalid_cases {
        let ack = client
            .request(&Envelope::new("plugin-paste-v1", payload), Duration::from_secs(2))
            .unwrap();
        assert!(!ack.ok, "case '{label}' must fail validation");
        assert_eq!(
            ack.error.unwrap().code,
            "INVALID_REQUEST",
            "case '{label}' must return INVALID_REQUEST"
        );
    }

    host.join().unwrap();
    let recorded = observed.lock().unwrap();
    assert_eq!(
        *recorded,
        vec![
            SurfaceRequest::PasteUnified {
                payload: PastePayload::Text("hello".into()),
                fire_and_forget: true,
            },
            SurfaceRequest::PasteUnified {
                payload: PastePayload::Files(vec![r"D:\a.txt".into(), r"D:\b.png".into()]),
                fire_and_forget: false,
            },
            SurfaceRequest::PasteUnified {
                payload: PastePayload::Clipboard,
                fire_and_forget: false,
            },
            SurfaceRequest::PasteUnified {
                payload: PastePayload::Clipboard,
                fire_and_forget: false,
            },
        ]
    );
}

#[test]
fn plugin_clipboard_files_v1_validates_bounds_and_propagates_clipboard_errors() {
    let name = format!("WebTools.clip.files.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let too_many_paths: Vec<String> = (0..257).map(|i| format!(r"D:\f-{i}.txt")).collect();

    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        // 第 1 次请求在未挂载 handler 时应报 NOT_AVAILABLE
        session.pump(Duration::from_secs(2)).unwrap();

        session.set_clipboard_files_handler(Box::new(|write_paths| match write_paths {
            None => Ok(vec![r"D:\one.txt".into(), r"D:\two.png".into()]),
            Some(paths) if paths[0].contains("fail") => Err("clipboard locked".into()),
            Some(_) => Ok(Vec::new()),
        }));
        for _ in 0..8 {
            session.pump(Duration::from_secs(2)).unwrap();
        }
    });

    let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();

    let unavail = client
        .request(&Envelope::new("plugin-clipboard-files-read-v1", json!({})), Duration::from_secs(2))
        .unwrap();
    assert!(!unavail.ok);
    assert_eq!(unavail.error.unwrap().code, "NOT_AVAILABLE");

    // 合法读取
    let read_ok = client
        .request(&Envelope::new("plugin-clipboard-files-read-v1", json!({})), Duration::from_secs(2))
        .unwrap();
    assert!(read_ok.ok);
    assert_eq!(read_ok.result.unwrap()["paths"], json!([r"D:\one.txt", r"D:\two.png"]));

    // 读取携带多余字段 -> INVALID_REQUEST
    let read_extra = client
        .request(&Envelope::new("plugin-clipboard-files-read-v1", json!({ "extra": true })), Duration::from_secs(2))
        .unwrap();
    assert!(!read_extra.ok);
    assert_eq!(read_extra.error.unwrap().code, "INVALID_REQUEST");

    // 合法写入
    let write_ok = client
        .request(
            &Envelope::new("plugin-clipboard-files-write-v1", json!({ "paths": [r"D:\ok.txt"] })),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(write_ok.ok);
    assert_eq!(write_ok.result.unwrap()["written"], json!(true));

    // handler 报错 -> CLIPBOARD_ERROR
    let write_err = client
        .request(
            &Envelope::new("plugin-clipboard-files-write-v1", json!({ "paths": [r"D:\fail.txt"] })),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(!write_err.ok);
    assert_eq!(write_err.error.unwrap().code, "CLIPBOARD_ERROR");

    // 4 组写入非法边界：多余字段 / 空数组 / 超 256 / 含控制字符
    for payload in [
        json!({ "paths": [r"D:\ok.txt"], "extra": 1 }),
        json!({ "paths": [] }),
        json!({ "paths": too_many_paths }),
        json!({ "paths": ["D:\\bad\tpath.txt"] }),
    ] {
        let ack = client
            .request(&Envelope::new("plugin-clipboard-files-write-v1", payload), Duration::from_secs(2))
            .unwrap();
        assert!(!ack.ok);
        assert_eq!(ack.error.unwrap().code, "INVALID_REQUEST");
    }

    host.join().unwrap();
}

#[test]
fn clipboard_history_ipc_subscription_push_and_active_window_roundtrip() {
    use webtools_ipc::projection::{matches_window_filter, parse_projection};
    use webtools_ipc::session::ClipboardHistoryRequest;

    let name = format!("WebTools.clip.hist.{}", webtools_ipc::new_request_id());
    let server = PipeServer::bind(&name).unwrap();
    let subscribed = Arc::new(Mutex::new(Vec::<bool>::new()));
    let subscribed_host = Arc::clone(&subscribed);

    let host = std::thread::spawn(move || {
        let mut session = HostSession::new(server.accept().unwrap());
        session.set_clipboard_history_handler(Box::new(move |req| match req {
            ClipboardHistoryRequest::SetSubscribed(enabled) => {
                subscribed_host.lock().unwrap().push(enabled);
                Ok(json!({ "subscribed": enabled }))
            }
            ClipboardHistoryRequest::Query { limit, since_seq, types } => Ok(json!({
                "entries": [{
                    "seq": since_seq.unwrap_or(1) + 1,
                    "kind": types.as_ref().and_then(|t| t.first()).cloned().unwrap_or_else(|| "text".into()),
                    "capturedAt": 1700000000000u64,
                    "text": format!("limit={limit}")
                }],
                "hasMore": false,
                "latestSeq": 5
            })),
            ClipboardHistoryRequest::ResolveImageFile { seq } => Ok(json!({
                "fileName": if seq == 2 { json!("0000000002.png") } else { json!(null) }
            })),
        }));
        // 协商 + subscribe + query + image-file + invalid
        for _ in 0..5 {
            session.pump(Duration::from_secs(2)).unwrap();
        }
        // 单向非阻塞事件推送
        session
            .send_clipboard_changed(json!({
                "seq": 6,
                "kind": "text",
                "capturedAt": 1700000000123u64,
                "text": "pushed"
            }))
            .unwrap();
        // 附带活动窗口上下文发起 feature-invoke
        session.set_next_active_window(Some(json!({
            "processName": "Code.exe",
            "className": "Chrome_WidgetWin_1",
            "title": "main.rs",
            "pid": 1234,
            "rect": { "x": 0, "y": 0, "width": 1200, "height": 800 }
        })));
        let req_id = webtools_ipc::new_request_id();
        let ack = session
            .feature_invoke(&req_id, "org.example.clip", "history", "launcher")
            .unwrap();
        assert!(ack.ok);
    });

    let mut client = Connection::connect(&name, Duration::from_secs(2)).unwrap();
    let neg = client
        .request(
            &Envelope::new(
                "plugin-host-capabilities-negotiate-v1",
                json!({ "capabilities": ["plugin-clipboard-history-v1", "active-window-context-v1"] }),
            ),
            Duration::from_secs(2),
        )
        .unwrap();
    assert!(neg.ok);
    assert_eq!(
        neg.result.unwrap()["capabilities"],
        json!(["plugin-clipboard-history-v1", "active-window-context-v1"])
    );

    let sub = client
        .request(&Envelope::new("plugin-clipboard-subscribe-v1", json!({ "enabled": true })), Duration::from_secs(2))
        .unwrap();
    assert!(sub.ok);

    let page = client
        .request(&Envelope::new("plugin-clipboard-history-v1", json!({ "limit": 20, "sinceSeq": 1, "types": ["text"] })), Duration::from_secs(2))
        .unwrap();
    assert!(page.ok);
    assert_eq!(page.result.unwrap()["entries"][0]["text"], json!("limit=20"));

    let img = client
        .request(&Envelope::new("plugin-clipboard-history-image-file-v1", json!({ "seq": 2 })), Duration::from_secs(2))
        .unwrap();
    assert!(img.ok);
    assert_eq!(img.result.unwrap()["fileName"], json!("0000000002.png"));

    let bad_limit = client
        .request(&Envelope::new("plugin-clipboard-history-v1", json!({ "limit": 51 })), Duration::from_secs(2))
        .unwrap();
    assert!(!bad_limit.ok);
    assert_eq!(bad_limit.error.unwrap().code, "INVALID_REQUEST");

    // 接收单向推送事件
    let pushed = client.poll(Duration::from_secs(2)).unwrap().expect("must receive clipboard event");
    assert_eq!(pushed.kind, "native-clipboard-changed-v1");
    assert_eq!(pushed.payload["seq"], json!(6));

    // 响应 ownership + feature-invoke，并验证携带了 activeWindow
    let saw_active_window = loop {
        let msg = client.poll(Duration::from_secs(2)).unwrap().expect("expected invoke flow");
        if msg.kind == "host-ownership-sync" {
            client.reply(&msg, true, Some(json!({ "exiting": false }))).unwrap();
        } else if msg.kind == "feature-invoke" {
            assert_eq!(msg.payload["activeWindow"]["processName"], json!("Code.exe"));
            client
                .reply(
                    &msg,
                    true,
                    Some(json!({ "requestId": msg.payload["requestId"], "status": "accepted", "reasonCode": "accepted" })),
                )
                .unwrap();
            break true;
        }
    };
    assert!(saw_active_window);
    host.join().unwrap();
    assert_eq!(*subscribed.lock().unwrap(), vec![true]);

    // 同步校验 FeatureProjectionV2 中的 windowFilter 解析与匹配
    let projection = parse_projection(&json!({
        "projectionVersion": 2,
        "hostSessionId": "11111111-1111-4111-8111-111111111111",
        "revision": 1,
        "generatedAtUnixMs": 1700000000000u64,
        "features": [{
            "ref": { "pluginId": "org.example.ide", "featureId": "fmt" },
            "pluginName": "IDE Tools",
            "title": "Format",
            "commands": ["fmt"],
            "acceptedContexts": [{ "type": "none", "sources": [] }],
            "iconToken": "plugin",
            "featureKind": "runtime-v3",
            "group": "plugin-features",
            "windowFilter": { "processNames": ["Code.exe"], "classNames": ["Chrome_WidgetWin_1"] }
        }]
    }))
    .unwrap();
    let row = &projection.features[0];
    assert!(matches_window_filter(row, Some("code.exe"), Some("Chrome_WidgetWin_1")));
    assert!(!matches_window_filter(row, Some("notepad.exe"), Some("Chrome_WidgetWin_1")));
    assert!(!matches_window_filter(row, Some("code.exe"), Some("Notepad")));
}
