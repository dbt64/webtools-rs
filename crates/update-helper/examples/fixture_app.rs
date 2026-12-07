//! 供 update-helper 集成测试使用的隔离进程夹具。

use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use webtools_ipc::update_pipe::UpdatePipeServer;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PostQuitMessage,
    RegisterClassW, TranslateMessage, MSG, WM_CLOSE, WM_DESTROY, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--process-fixture") => run_process_fixture(),
        Some("--window-fixture") => run_window_fixture(),
        Some("--host-fixture") if args.len() == 4 => {
            run_host_fixture(&args[1], &args[2], args[3] == "refuse");
        }
        _ => std::process::exit(2),
    }
}

fn run_process_fixture() {
    println!("READY");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
}

fn run_window_fixture() {
    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    let class_name: Vec<u16> = "WebToolsUpdateFixtureWindow".encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = "WebTools Fixture".encode_utf16().chain(Some(0)).collect();
    let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let mut wc: WNDCLASSW = unsafe { std::mem::zeroed() };
    wc.lpfnWndProc = Some(wnd_proc);
    wc.hInstance = hinstance;
    wc.lpszClassName = class_name.as_ptr();
    unsafe { RegisterClassW(&wc) };

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            -32000,
            -32000,
            100,
            100,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinstance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        std::process::exit(3);
    }

    println!("READY");
    let _ = io::stdout().flush();

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn run_host_fixture(pipe_name: &str, manager_exe: &str, refuse: bool) {
    let mut manager = std::process::Command::new(manager_exe)
        .arg("--process-fixture")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("spawn manager fixture");
    let mut ready_line = String::new();
    let mut reader = io::BufReader::new(manager.stdout.take().unwrap());
    reader.read_line(&mut ready_line).unwrap();
    assert_eq!(ready_line.trim(), "READY");

    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();
    // 测试拒绝场景时，给 UpdatePipeServer 传入不匹配的 PID 以模拟宿主拒绝退出
    let expected_pid = if refuse {
        std::process::id() + 999
    } else {
        std::process::id()
    };
    let server = UpdatePipeServer::start(pipe_name, expected_pid, true, move || {
        stop_clone.store(true, Ordering::SeqCst);
    })
    .unwrap();

    println!("READY");
    let _ = io::stdout().flush();

    let stdin_stop = stop.clone();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = io::stdin().lock().read_line(&mut line);
        stdin_stop.store(true, Ordering::SeqCst);
    });

    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(20));
    }

    if let Some(mut stdin) = manager.stdin.take() {
        let _ = writeln!(stdin, "exit");
    }
    let _ = manager.wait();
    server.stop();
}
