//! Desktop-only tests. No helper in this module is called by ordinary tests.
use super::{guard::perform_for, initialize, keyboard, mouse};
use crate::input::{self, Point};
use std::{
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        UI::{
            Input::KeyboardAndMouse::{SetFocus, VK_TAB},
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

mod live_plan;
mod live_side;
mod stage4;

static SERIAL: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Blocks,
    OwnedPicture,
    SaveQuestion,
    Ordinary,
    SetValues,
    Slow,
    ReadOnly,
    Multiline,
    Switch,
    Menu,
    Delayed,
    Escape,
    Letter,
    Motion,
}

struct Owner {
    window: HWND,
    id: u32,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: Only the thread that created the test windows receives WM_QUIT.
        let quit = unsafe {
            // Cancel a nested menu loop first, including on assertion failure.
            let _ = PostMessageW(Some(self.window), WM_CANCELMODE, WPARAM(0), LPARAM(0));
            PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0))
        };
        let joined = self.handle.take().unwrap().join();
        if !thread::panicking() {
            joined.unwrap();
            quit.unwrap();
        }
    }
}

struct Fixture {
    window: HWND,
    edit: HWND,
    password: HWND,
    button: HWND,
    second: HWND,
    other_edit: HWND,
}

fn create_window(x: i32, owner: Option<HWND>) -> HWND {
    // SAFETY: System dialog class and static strings. Show only after setup.
    unsafe {
        CreateWindowExW(
            Default::default(),
            w!("#32770"),
            w!("DeskLeash input test"),
            WS_POPUP,
            x,
            100,
            480,
            320,
            owner,
            None,
            None,
            None,
        )
    }
    .unwrap()
}

fn child(parent: HWND, class: PCWSTR, title: PCWSTR, y: i32, style: i32, id: usize) -> HWND {
    // SAFETY: This thread owns the parent. Callers pass static class and caption strings.
    unsafe {
        CreateWindowExW(
            Default::default(),
            class,
            title,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(style as u32),
            30,
            y,
            400,
            65,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
    }
    .unwrap()
}

fn owner(mode: Mode, ready: mpsc::Sender<([usize; 6], u32)>) {
    let window = create_window(100, None);
    let style = if mode == Mode::Multiline {
        ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL
    } else if mode == Mode::ReadOnly {
        ES_AUTOHSCROLL | ES_READONLY
    } else {
        ES_AUTOHSCROLL
    };
    let edit = child(window, w!("EDIT"), w!(""), 30, style, 101);
    let password = child(window, w!("EDIT"), w!(""), 120, ES_PASSWORD, 102);
    let button = child(
        window,
        w!("BUTTON"),
        w!("Test toggle"),
        210,
        BS_AUTOCHECKBOX,
        103,
    );
    if mode == Mode::SetValues {
        live_side::count_choices(window);
        let combo = child(window, w!("COMBOBOX"), w!(""), 180, CBS_DROPDOWNLIST, 104);
        // SAFETY: These synchronous messages copy static strings into our combo.
        unsafe {
            for text in [w!("12"), w!("24")] {
                assert!(
                    SendMessageW(combo, CB_ADDSTRING, None, Some(LPARAM(text.0 as isize))).0 >= 0
                );
            }
            assert_eq!(
                SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(0)), None).0,
                0
            );
        }
    }
    let owned = mode == Mode::OwnedPicture;
    let _blocks = (mode == Mode::Blocks || owned).then(|| stage4::blocks(window));
    let second = create_window(if owned { 300 } else { 180 }, owned.then_some(window));
    let _popup_blocks = owned.then(|| stage4::blocks(second));
    let other = if owned {
        child(second, w!("EDIT"), w!("test-only"), 30, ES_PASSWORD, 201)
    } else {
        child(second, w!("EDIT"), w!(""), 30, 0, 201)
    };
    // SAFETY: All handles were created here. Only test windows may be activated.
    unsafe {
        let _ = ShowWindow(window, SW_SHOW);
        if owned {
            let _ = ShowWindow(second, SW_SHOWNOACTIVATE);
        }
        // Another program may be in front when the tests start.
        keyboard::bring_forward(window, 0);
        assert_eq!(
            GetForegroundWindow(),
            window,
            "test window did not gain foreground"
        );
        let _ = SetFocus(Some(edit));
        ready
            .send((
                [window, edit, password, button, second, other].map(|h| h.0 as usize),
                GetWindowThreadProcessId(window, None),
            ))
            .unwrap();
        let mut msg = MSG::default();
        let mut switched = false;
        let mut interrupted = false;
        loop {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                -1 => panic!("GetMessageW failed"),
                0 => break,
                _ => {}
            }
            if live_side::on_message(mode, window, edit, second, other, &msg) {
                continue;
            }
            live_plan::on_message(mode, window, edit, &msg, &mut interrupted);
            // Let the standard dialog manager handle a real Tab keystroke.
            if msg.message == WM_KEYDOWN
                && msg.wParam.0 == VK_TAB.0 as usize
                && GetForegroundWindow() == window
                && IsDialogMessageW(window, &msg).as_bool()
            {
                continue;
            }
            let _ = TranslateMessage(&msg);
            if mode == Mode::Slow && msg.message == WM_CHAR && msg.hwnd == edit {
                thread::sleep(Duration::from_millis(25));
            }
            DispatchMessageW(&msg);
            if mode == Mode::Switch
                && !switched
                && msg.message == WM_CHAR
                && msg.hwnd == edit
                && GetWindowTextLengthW(edit) == 8
            {
                assert_eq!(GetForegroundWindow(), window);
                switched = true;
                let _ = ShowWindow(second, SW_SHOW);
                assert_eq!(GetForegroundWindow(), second);
                let _ = SetFocus(Some(other));
            }
        }
    }
}

fn fixture(mode: Mode, check: impl FnOnce(&Fixture)) {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    initialize().unwrap();
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || owner(mode, tx));
    let (handles, id) = rx.recv().unwrap();
    let _guard = Owner {
        window: HWND(handles[0] as *mut _),
        id,
        handle: Some(handle),
    };
    let [window, edit, password, button, second, other_edit] = handles.map(|n| HWND(n as *mut _));
    check(&Fixture {
        window,
        edit,
        password,
        button,
        second,
        other_edit,
    });
}

impl Fixture {
    fn run(&self, args: &[&str]) -> serde_json::Value {
        let exe = std::env::current_exe().unwrap();
        let app = exe.file_name().unwrap().to_str().unwrap();
        let argv: Vec<_> = args
            .iter()
            .copied()
            .chain(["--app", app])
            .map(String::from)
            .collect();
        let req = input::parse(&argv).unwrap();
        // This restriction also closes the race between setup and session creation.
        let report = perform_for(&req, Some(self.window));
        serde_json::from_str(&report.render(true).unwrap()).unwrap()
    }
}

fn wait_until(mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(2);
    while !done() {
        assert!(Instant::now() < end, "test window did not process input");
        thread::sleep(Duration::from_millis(10));
    }
}

fn value(hwnd: HWND) -> String {
    let mut text = [0; 4096];
    // SAFETY: The test process owns this edit and the slice is writable.
    let n = unsafe { GetWindowTextW(hwnd, &mut text) };
    String::from_utf16(&text[..n as usize]).unwrap()
}

#[test]
#[ignore = "sends real input and moves the pointer"]
fn live_input_pointer() {
    fixture(Mode::Ordinary, |f| {
        let mut rect = RECT::default();
        // SAFETY: The test window is live and the rectangle is writable.
        unsafe { GetWindowRect(f.window, &mut rect) }.unwrap();
        for (x, y) in [
            (rect.left + 2, rect.top + 2),
            (rect.right - 3, rect.top + 2),
            (rect.left + 2, rect.bottom - 3),
            (rect.right - 3, rect.bottom - 3),
            (
                rect.left.midpoint(rect.right),
                rect.top.midpoint(rect.bottom),
            ),
        ] {
            let r = f.run(&["move", "--at", &format!("{x},{y}")]);
            assert_eq!(r["status"], "ok", "{r}");
            let Point {
                x: actual_x,
                y: actual_y,
            } = mouse::position().unwrap();
            assert!(actual_x.abs_diff(x) <= 1 && actual_y.abs_diff(y) <= 1);
        }
    });
}

#[test]
#[ignore = "sends real input and clicks a test button"]
fn live_input_click() {
    fixture(Mode::Ordinary, |f| {
        let r = f.run(&["click", "--name", "Test toggle"]);
        assert_eq!(r["status"], "ok", "{r}");
        // SAFETY: BM_GETCHECK takes no pointers and targets our checkbox button.
        wait_until(|| unsafe { SendMessageW(f.button, BM_GETCHECK, None, None).0 == 1 });
    });
}

#[test]
#[ignore = "sends real input to a test edit"]
fn live_input_unicode() {
    fixture(Mode::Ordinary, |f| {
        let text = "café xyz😺 mix";
        let r = f.run(&["type", text]);
        assert!(
            matches!(r["status"].as_str(), Some("verified" | "not_verified")),
            "{r}"
        );
        wait_until(|| value(f.edit) == text);
    });
}

#[test]
#[ignore = "sends real input to check 2000 characters in a test edit"]
fn live_input_long_mixed_case() {
    fixture(Mode::Ordinary, |f| {
        let text = "Press Esc! 123? AbC.".repeat(100);
        assert_eq!(text.chars().count(), 2000);
        let r = f.run(&["type", &text]);
        assert_eq!(r["characters_typed"], 2000, "{r}");
        assert_eq!(r["method"], "set", "{r}");
        assert_eq!(r["direct_set"], true, "{r}");
        // Only a guarded Ctrl+End is allowed if the provider lacks a
        // usable TextPattern selection. No per-character events.
        assert!(matches!(r["events_inserted"].as_u64(), Some(0 | 4)), "{r}");
        assert_eq!(r["status"], "verified", "{r}");
        assert!(
            value(f.edit) == text,
            "test edit differs from requested text"
        );
    });
}

#[test]
#[ignore = "sends real input mixing scan codes and Unicode in a test edit"]
fn live_input_mixed_fallback() {
    fixture(Mode::Ordinary, |f| {
        let text = "naïve café 😺 Ünïcode";
        let r = f.run(&["type", text]);
        assert_eq!(r["status"], "verified", "{r}");
        assert!(value(f.edit) == text, "mixed input did not round trip");
    });
}

#[test]
#[ignore = "sends real input if the read-only guard fails in the test edit"]
fn live_input_read_only() {
    fixture(Mode::ReadOnly, |f| {
        let before = value(f.edit);
        let r = f.run(&["type", "blocked"]);
        assert_eq!(r["status"], "refused", "{r}");
        assert_eq!(r["reason"], "focused text control is read-only", "{r}");
        assert_eq!(r["events_inserted"], 0);
        assert!(value(f.edit) == before);
    });
}

#[test]
#[ignore = "sends real input to append after direct set in a test multiline edit"]
fn live_input_set_then_append() {
    fixture(Mode::Multiline, |f| {
        // Classic EDIT may report Edit instead of Document. Exercise its
        // caret and selection without relying on Enter being allowed.
        let first = f.run(&["type", "first", "--method", "set"]);
        assert_eq!(first["status"], "verified", "{first}");
        assert_eq!(first["direct_set"], true);
        let next = f.run(&["type", " appended"]);
        assert_eq!(next["method"], "keys");
        assert!(value(f.edit) == "first appended", "did not append");
    });
}

#[test]
#[ignore = "sends real input to a nonempty test edit"]
fn live_input_auto_preserves_existing_text() {
    fixture(Mode::Ordinary, |f| {
        let first = f.run(&["type", "prefix "]);
        assert_eq!(first["status"], "verified", "{first}");
        let more = "hello ".repeat(17);
        let r = f.run(&["type", &more]);
        assert_eq!(r["method"], "keys", "{r}");
        assert_eq!(r["direct_set"], false);
        wait_until(|| value(f.edit) == format!("prefix {more}"));
    });
}

#[test]
#[ignore = "sends real input to a test edit that sleeps on every WM_CHAR"]
fn live_input_slow_edit() {
    fixture(Mode::Slow, |f| {
        let text = "Press esc 123! ".repeat(20);
        assert_eq!(text.chars().count(), 300);
        let r = f.run(&["type", &text, "--method", "keys"]);
        assert_eq!(r["status"], "verified", "{r}");
        assert_eq!(r["characters_typed"], 300);
        assert!(value(f.edit) == text, "slow edit lost input");
    });
}

#[test]
#[ignore = "sends real input including Enter"]
fn live_input_multiline() {
    fixture(Mode::Multiline, |f| {
        let r = f.run(&["type", "one\r\ntwo"]);
        assert!(
            matches!(r["status"].as_str(), Some("verified" | "not_verified")),
            "{r}"
        );
        wait_until(|| value(f.edit) == "one\r\ntwo");
    });
}

#[test]
#[ignore = "sends real input including Tab to test password refusal"]
fn live_input_tab_password() {
    fixture(Mode::Ordinary, |f| {
        let r = f.run(&["type", "ok\tstop"]);
        assert_eq!(r["status"], "partial", "{r}");
        assert_eq!(r["reason"], "password field", "{r}");
        assert_eq!(r["characters_typed"], 3);
        assert_eq!(value(f.edit), "ok");
        // SAFETY: Length query on the test's own password edit.
        assert_eq!(unsafe { GetWindowTextLengthW(f.password) }, 0);
    });
}

#[test]
#[ignore = "sends real input and switches between two test windows"]
fn live_input_focus_stolen() {
    fixture(Mode::Switch, |f| {
        let r = f.run(&["type", "12345678more"]);
        assert_eq!(r["status"], "partial", "{r}");
        assert_eq!(r["characters_typed"], 8);
        // SAFETY: Read the current handle without changing activation.
        assert_eq!(unsafe { GetForegroundWindow() }, f.second);
        assert_eq!(value(f.edit), "12345678");
        assert!(value(f.other_edit).is_empty());
    });
}
