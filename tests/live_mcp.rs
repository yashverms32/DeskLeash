//! Opt in only on an idle, interactive Windows desktop.
//! The debug-only child requires the fixture HWND and checks both pause paths.
#![cfg(debug_assertions)]
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HWND,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

#[path = "live_mcp/panel.rs"]
mod panel;

static SERIAL: Mutex<()> = Mutex::new(());
struct Windows {
    front: HWND,
    back: HWND,
    edit: HWND,
}
impl Windows {
    fn new() -> Self {
        let create = |x| {
            // SAFETY: Only test-owned controls with static class names.
            unsafe {
                let h = CreateWindowExW(
                    Default::default(),
                    w!("#32770"),
                    w!("MCP fixture title"),
                    WS_POPUP,
                    x,
                    100,
                    480,
                    320,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let e = CreateWindowExW(
                    Default::default(),
                    w!("EDIT"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    30,
                    30,
                    400,
                    60,
                    Some(h),
                    Some(HMENU(101 as *mut _)),
                    None,
                    None,
                )
                .unwrap();
                (h, e)
            }
        };
        let (back, _) = create(160);
        let (front, edit) = create(100);
        // SAFETY: Activate only the test window and focus its own edit.
        unsafe {
            let _ = ShowWindow(back, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(front, SW_SHOW);
            if !SetForegroundWindow(front).as_bool() {
                // Windows only lets the program with the latest input do this.
                // Press an unassigned key that no app reacts to and ask again.
                let events = [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP].map(|flags| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0xe8),
                            dwFlags: flags,
                            ..Default::default()
                        },
                    },
                });
                assert_eq!(SendInput(&events, size_of::<INPUT>() as i32), 2);
                let _ = SetForegroundWindow(front);
            }
            let _ = SetFocus(Some(edit));
            assert_eq!(GetForegroundWindow(), front);
            assert_eq!(GetFocus(), edit);
        }
        Self { front, back, edit }
    }
    fn value(&self) -> String {
        let mut buf = [0; 12000];
        // SAFETY: Caller owns the edit and supplies the full buffer.
        let n = unsafe { GetWindowTextW(self.edit, &mut buf) };
        String::from_utf16(&buf[..n as usize]).unwrap()
    }
    fn escape(&self) {
        let events = [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP].map(|flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        });
        // SAFETY: Simulate untagged Esc only during typing in our foreground edit.
        unsafe {
            assert_eq!(GetForegroundWindow(), self.front);
            assert_eq!(GetFocus(), self.edit);
            assert_eq!(SendInput(&events, size_of::<INPUT>() as i32), 2);
        }
    }
}
impl Drop for Windows {
    fn drop(&mut self) {
        // SAFETY: The test thread created and owns both windows.
        unsafe {
            let _ = DestroyWindow(self.front);
            let _ = DestroyWindow(self.back);
        }
    }
}
struct Server {
    child: Child,
    out: BufReader<ChildStdout>,
    path: PathBuf,
}
impl Drop for Server {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}
impl Server {
    fn start(front: usize) -> Self {
        let path = PathBuf::from(format!("target/live-mcp-{front}"));
        fs::create_dir(&path).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_deskleash"))
            .arg("mcp")
            .env("DESKLEASH_TEST_HWND", front.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let mut server = Self { child, out, path };
        server.send(json!({"id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"live","version":"1"},"capabilities":{}}}));
        assert_eq!(server.recv(0)["protocolVersion"], "2025-06-18");
        server.send(json!({"method":"notifications/initialized"}));
        server
    }
    fn send(&mut self, mut msg: Value) {
        msg["jsonrpc"] = json!("2.0");
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{msg}").unwrap();
        input.flush().unwrap();
    }
    fn recv(&mut self, id: u32) -> Value {
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let mut v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], id);
        assert!(v.get("error").is_none());
        v["result"].take()
    }
    fn call(&mut self, id: u32, name: &str, args: Value) {
        self.send(json!({"id":id,"method":"tools/call","params":{"name":name,"arguments":args}}))
    }
    fn finish(&mut self) {
        drop(self.child.stdin.take());
        assert!(self.child.wait().unwrap().success());
        let mut errors = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut errors)
            .unwrap();
        assert!(errors.is_empty(), "unexpected stderr")
    }
}
#[derive(PartialEq, Clone, Copy, Debug)]
enum Case {
    Replay,
    Escape,
    Cancel,
    Eof,
}
fn drive(case: Case, front: usize, back: usize, typed: mpsc::Receiver<()>) {
    let start = Instant::now();
    let mut server = Server::start(front);
    let exe = std::env::current_exe().unwrap();
    let app = exe.file_name().unwrap().to_str().unwrap();
    if case == Case::Replay {
        let handle = format!("{back:#x}");
        server.call(1, "look", json!({"list":true}));
        let list = server.recv(1);
        assert!(
            list["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(&format!("window={handle} front=false"))
        );
        server.call(
            2,
            "look",
            json!({"window":handle,"app":app,"what":"both","under":{"id":"101"}}),
        );
        let look = server.recv(2);
        assert_eq!(look["isError"], false);
        assert!(
            look["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Edit")
        );
        assert_eq!(look["content"][2]["type"], "image");
        eprintln!("Start, list and background look took {:?}", start.elapsed());
        let args = json!({"id":"single","plan":{"app":app,"steps":[{"do":"type","text":"onlyonce"},{"do":"screenshot"}]}});
        let first = Instant::now();
        server.call(3, "run_plan", args.clone());
        let run = server.recv(3);
        assert_eq!(run["isError"], false, "{}", run["content"][0]["text"]);
        assert!(
            run["content"][1]["data"]
                .as_str()
                .unwrap()
                .starts_with("iVBOR")
        );
        eprintln!(
            "Plan including gate and screenshot took {:?}",
            first.elapsed()
        );
        let retry = Instant::now();
        server.call(4, "run_plan", args);
        let stored = server.recv(4);
        assert!(stored.to_string().contains("stored result"));
        eprintln!("Replay took {:?}", retry.elapsed());
    } else {
        let mut args = json!({"id":"stop","plan":{"app":app,"steps":[{"do":"type","method":"keys","text":"a".repeat(5000)}]}});
        server.call(3, "run_plan", args.clone());
        typed.recv_timeout(Duration::from_secs(40)).unwrap();
        let sent = Instant::now();
        match case {
            Case::Cancel => {
                server.send(json!({"method":"notifications/cancelled","params":{"requestId":3}}))
            }
            Case::Eof => drop(server.child.stdin.take()),
            _ => {}
        }
        let report = server.recv(3);
        assert_eq!(report["isError"], true);
        assert!(report.to_string().contains(if case == Case::Escape {
            "stopped by Esc"
        } else {
            "cancelled"
        }));
        eprintln!("{case:?} to report took {:?}", sent.elapsed());
        if case == Case::Escape {
            args["id"] = json!("after-stop");
            server.call(4, "run_plan", args);
            assert!(server.recv(4).to_string().contains("paused by the user"));
        }
    }
    server.finish();
    eprintln!("{case:?} total {:?}", start.elapsed())
}
fn fixture(case: Case) {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    deskleash::win::initialize().unwrap();
    let windows = Windows::new();
    let (front, back) = (windows.front.0 as usize, windows.back.0 as usize);
    let (tx, rx) = mpsc::channel();
    let driver = thread::spawn(move || drive(case, front, back, rx));
    let mut interrupted = false;
    let mut msg = MSG::default();
    let start = Instant::now();
    while !driver.is_finished() {
        assert!(start.elapsed().as_secs() < 90, "server timeout");
        // SAFETY: Pump the owning thread while the child queries UIA.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if case != Case::Replay
                    && !interrupted
                    && msg.message == WM_CHAR
                    && msg.hwnd == windows.edit
                    && GetWindowTextLengthW(windows.edit) >= 8
                {
                    interrupted = true;
                    if case == Case::Escape {
                        windows.escape()
                    }
                    tx.send(()).unwrap()
                }
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    driver.join().unwrap();
    if case == Case::Replay {
        assert_eq!(windows.value(), "onlyonce")
    } else {
        assert!((8..5000).contains(&windows.value().len()))
    }
}
#[test]
#[ignore = "activates test windows, types, and captures both fixtures"]
fn live_mcp_background_screenshot_replay() {
    fixture(Case::Replay)
}
#[test]
#[ignore = "types and sends simulated Esc to stop"]
fn live_mcp_escape_pause() {
    fixture(Case::Escape)
}
#[test]
#[ignore = "cancels real input mid-typing"]
fn live_mcp_cancel() {
    fixture(Case::Cancel)
}
#[test]
#[ignore = "closes the pipe during real typing"]
fn live_mcp_eof() {
    fixture(Case::Eof)
}
