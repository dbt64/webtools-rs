//! 真实跨进程 Windows 命名管道测试对端（供 R1-01 真实 Rust HostSession + NativeManagerClient 集成测试使用）。
//! 运行真实 `PipeServer` + `HostSession` 非阻塞事件循环，通过 stdin 接收测试指令、向 stdout 输出 JSON 事件行。

use serde_json::json;
use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use webtools_ipc::{BeginFeatureInvokeOutcome, HostSession, PipeServer};

fn emit(value: serde_json::Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

fn main() {
    let pipe_name = std::env::args()
        .nth(1)
        .expect("usage: interactive_defer_peer <pipe_name>");
    let started = Instant::now();
    let elapsed_ms = || started.elapsed().as_millis() as u64;

    let server = PipeServer::bind(&pipe_name).expect("bind named pipe");
    emit(json!({ "event": "listening", "pipe": pipe_name, "elapsedMs": elapsed_ms() }));

    let conn = server.accept().expect("accept pipe client");
    let mut session = HostSession::new(conn);

    // 独立线程读取 stdin 控制指令（JSON 行），不阻塞 HostSession 非阻塞循环
    let (cmd_tx, cmd_rx) = mpsc::channel::<serde_json::Value>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
                if cmd_tx.send(val).is_err() {
                    break;
                }
            }
        }
    });

    // 等待客户端完成 hello 与能力协商
    let hello = session
        .wait_for_hello(Duration::from_secs(10))
        .expect("wait hello");
    emit(json!({
        "event": "hello",
        "pid": hello.process_id,
        "elapsedMs": elapsed_ms(),
    }));

    loop {
        // 1. 泵送管道入站消息（含能力协商、feature-invoke-defer-v2、独立入站请求、最终 ACK）
        match session.pump(Duration::from_millis(20)) {
            Ok(_) => {}
            Err(error) => {
                emit(json!({
                    "event": "pipe-error",
                    "error": error.to_string(),
                    "elapsedMs": elapsed_ms(),
                }));
                break;
            }
        }

        // 2. 结算已完成或已超时的非阻塞 feature-invoke（每笔仅结算一次）
        for done in session.take_completed_feature_invokes() {
            match done.outcome {
                Ok(ack) => emit(json!({
                    "event": "invoke-settled",
                    "requestId": done.business_request_id,
                    "wireRequestId": done.wire_request_id,
                    "ok": ack.ok,
                    "result": ack.result,
                    "error": ack.error.map(|e| e.code),
                    "elapsedMs": elapsed_ms(),
                })),
                Err(reason) => emit(json!({
                    "event": "invoke-timeout",
                    "requestId": done.business_request_id,
                    "wireRequestId": done.wire_request_id,
                    "reason": reason,
                    "elapsedMs": elapsed_ms(),
                })),
            }
        }

        // 3. 非阻塞处理来自测试驱动端的 Launcher 侧排队指令
        while let Ok(cmd) = cmd_rx.try_recv() {
            let op = cmd["op"].as_str().unwrap_or("");
            match op {
                "begin-invoke" => {
                    let req_id = cmd["requestId"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(webtools_ipc::new_request_id);
                    let plugin = cmd["pluginId"].as_str().unwrap_or("dev.webtools.ocr");
                    let feature = cmd["featureId"].as_str().unwrap_or("ocr-screenshot-copy");
                    let source = cmd["source"].as_str().unwrap_or("hotkey");
                    match session.begin_feature_invoke(&req_id, plugin, feature, source) {
                        Ok(BeginFeatureInvokeOutcome::Pending {
                            wire_request_id,
                            business_request_id,
                        }) => emit(json!({
                            "event": "invoke-started",
                            "requestId": business_request_id,
                            "wireRequestId": wire_request_id,
                            "elapsedMs": elapsed_ms(),
                        })),
                        Ok(BeginFeatureInvokeOutcome::Immediate(ack)) => emit(json!({
                            "event": "invoke-immediate",
                            "requestId": req_id,
                            "ok": ack.ok,
                            "result": ack.result,
                            "elapsedMs": elapsed_ms(),
                        })),
                        Err(err) => emit(json!({
                            "event": "cmd-error",
                            "op": op,
                            "error": err.to_string(),
                            "elapsedMs": elapsed_ms(),
                        })),
                    }
                }
                "open-page" => {
                    let req_id = cmd["requestId"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(webtools_ipc::new_request_id);
                    let section = cmd["section"].as_str().unwrap_or("settings");
                    match session.open_page(&req_id, section) {
                        Ok(ack) => emit(json!({
                            "event": "open-page-done",
                            "requestId": req_id,
                            "ok": ack.ok,
                            "elapsedMs": elapsed_ms(),
                        })),
                        Err(err) => emit(json!({
                            "event": "cmd-error",
                            "op": op,
                            "error": err.to_string(),
                            "elapsedMs": elapsed_ms(),
                        })),
                    }
                }
                "cancel-invoke" => {
                    let req_id = cmd["requestId"].as_str().unwrap_or("");
                    let plugin = cmd["pluginId"].as_str().unwrap_or("dev.webtools.ocr");
                    let feature = cmd["featureId"].as_str().unwrap_or("ocr-screenshot-copy");
                    match session.cancel_pending_feature_invoke(req_id, plugin, feature) {
                        Ok(cancelled) => emit(json!({
                            "event": "invoke-cancel-sent",
                            "requestId": req_id,
                            "cancelled": cancelled,
                            "elapsedMs": elapsed_ms(),
                        })),
                        Err(err) => emit(json!({
                            "event": "cmd-error",
                            "op": op,
                            "error": err.to_string(),
                            "elapsedMs": elapsed_ms(),
                        })),
                    }
                }
                "shutdown" => {
                    let res = session.shutdown_manager(Duration::from_secs(5));
                    emit(json!({
                        "event": "shutdown-done",
                        "ok": res.is_ok(),
                        "error": res.err().map(|e| e.to_string()),
                        "elapsedMs": elapsed_ms(),
                    }));
                    return;
                }
                _ => {}
            }
        }
    }
}
