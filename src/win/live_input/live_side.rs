//! Ignored desktop fixtures only. Use the MCP execution path without a panel or data directory.
use super::*;
use crate::{
    data::Switch,
    mcp::Control,
    plan,
    win::{plan::prepare, stop},
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicIsize, AtomicUsize, Ordering::SeqCst},
};
use windows::Win32::Foundation::LRESULT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetAsyncKeyState, GetFocus, VK_LBUTTON,
};

const SWITCH: u32 = WM_APP + 10;
const LETTER: u32 = WM_APP + 11;
const ESCAPE: u32 = WM_APP + 12;
const POP: u32 = WM_APP + 13;
const DRAG_ESCAPE: u32 = WM_APP + 14;
const EM_GETSEL: u32 = 0x00b0;
const EM_SETSEL: u32 = 0x00b1;
const EM_POSFROMCHAR: u32 = 0x00d6;

pub(super) fn on_message(
    mode: Mode,
    window: HWND,
    edit: HWND,
    second: HWND,
    other: HWND,
    msg: &MSG,
) -> bool {
    if msg.hwnd != window {
        return false;
    }
    // SAFETY: Called only by the fixture's window thread, on its own controls.
    unsafe {
        match msg.message {
            SWITCH => {
                let _ = ShowWindow(second, SW_SHOW);
                let _ = SetFocus(Some(other));
                assert_eq!(GetFocus(), other)
            }
            LETTER => live_plan::interrupt(Mode::Letter, window, edit),
            // Like an app that comes forward again when it has finished loading.
            POP => {
                keyboard::bring_forward(window, 0);
            }
            ESCAPE | DRAG_ESCAPE => live_plan::interrupt(Mode::Escape, window, edit),
            WM_CLOSE if mode == Mode::SaveQuestion => {
                let _ = EnableWindow(window, false);
                SetWindowTextW(second, w!("Save changes?")).unwrap();
                child(second, w!("BUTTON"), w!("Save"), 160, BS_PUSHBUTTON, 202);
                let _ = ShowWindow(second, SW_SHOW);
            }
            _ => return false,
        }
    }
    true
}
fn post(h: HWND, msg: u32) {
    // SAFETY: Only test-owned windows receive these pointer-free messages.
    unsafe { PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0)) }.unwrap()
}
fn run(f: &Fixture, steps: Value, event: Option<u32>, save: bool) -> Value {
    run_with(f, steps, event, save, Arc::new(Control::default()), &[])
}
fn run_with(
    f: &Fixture,
    steps: Value,
    event: Option<u32>,
    save: bool,
    c: Arc<Control>,
    on: &[Switch],
) -> Value {
    let exe = std::env::current_exe().unwrap();
    let app = exe.file_name().unwrap().to_str().unwrap();
    let p = plan::read(
        json!({"app":app,"steps":steps,"after":if save{"close"}else{"back"}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let _slot = stop::Slot::take().unwrap();
    let mut ready = prepare(&p, Some(f.window), None, Some(c.clone()), None, None).unwrap();
    ready.choose(on);
    // Simulate the launch handoff only. The actual WM_CLOSE and timeout are real.
    if save {
        ready.fixture_opened(app, f.window).unwrap()
    }
    ready.first(&p).unwrap();
    let h = f.window.0 as usize;
    let sender = event.map(|msg| {
        thread::spawn(move || {
            wait_until(|| c.step.load(std::sync::atomic::Ordering::SeqCst) == 1);
            if msg == DRAG_ESCAPE {
                wait_until(left_down);
            } else {
                thread::sleep(Duration::from_millis(150));
            }
            post(HWND(h as *mut _), msg);
        })
    });
    let r = ready.run(&p, None).unwrap();
    if let Some(t) = sender {
        t.join().unwrap()
    }
    serde_json::from_str(&r.render(true).unwrap()).unwrap()
}

static CHOICES: AtomicUsize = AtomicUsize::new(0);
static DIALOG: AtomicIsize = AtomicIsize::new(0);

/// Counts how often the drop-down tells its window that the choice changed.
/// The right text in the box does not prove that an app would act on it.
pub(super) fn count_choices(window: HWND) {
    unsafe extern "system" fn count(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_COMMAND && w.0 == (CBN_SELCHANGE as usize) << 16 | 104 {
            CHOICES.fetch_add(1, SeqCst);
        }
        // SAFETY: The procedure this window had before, stored below.
        unsafe {
            let old = std::mem::transmute::<isize, WNDPROC>(DIALOG.load(SeqCst));
            CallWindowProcW(old, h, m, w, l)
        }
    }
    CHOICES.store(0, SeqCst);
    // SAFETY: The window belongs to this thread and the procedure is static.
    unsafe {
        DIALOG.store(GetWindowLongPtrW(window, GWLP_WNDPROC), SeqCst);
        SetWindowLongPtrW(window, GWLP_WNDPROC, count as *const () as isize);
    }
}

fn left_down() -> bool {
    // SAFETY: Read only the left button state in this opted-in fixture.
    (unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) }) < 0
}

fn char_point(hwnd: HWND, index: usize) -> [i32; 2] {
    use windows::Win32::{Foundation::POINT, Graphics::Gdi::ClientToScreen};
    // SAFETY: The native fixture edit owns the requested character.
    let packed = unsafe { SendMessageW(hwnd, EM_POSFROMCHAR, Some(WPARAM(index)), None) }.0;
    assert_ne!(packed, -1);
    let mut p = POINT {
        x: i32::from(packed as i16) + 1,
        y: i32::from((packed >> 16) as i16) + 5,
    };
    // SAFETY: The POINT is writable and the edit belongs to the fixture.
    assert!(unsafe { ClientToScreen(hwnd, &mut p) }.as_bool());
    [p.x, p.y]
}

#[test]
#[ignore = "selects fixture text with a real drag"]
fn live_side_drag_selects_edit_text() {
    fixture(Mode::Ordinary, |f| {
        // SAFETY: Set text only on the test edit, with a static string.
        unsafe { SetWindowTextW(f.edit, w!("alpha bravo charlie")) }.unwrap();
        let a = char_point(f.edit, 6);
        let b = char_point(f.edit, 11);
        let r = run(
            f,
            json!([{"do":"drag","path":[a,b],"over":{"id":"101"}}]),
            None,
            false,
        );
        assert_eq!(r["status"], "done", "{r}");
        // SAFETY: EM_GETSEL returns packed indices for our short test string.
        let selection = unsafe { SendMessageW(f.edit, EM_GETSEL, None, None) }.0 as u32;
        assert_eq!(selection, 6 | 11 << 16);
        assert!(!left_down());
    });
}

#[test]
#[ignore = "interrupts a real drag with Esc"]
fn live_side_drag_escape_releases_button() {
    fixture(Mode::Ordinary, |f| {
        // SAFETY: Set text only on the test edit, with a static string.
        unsafe { SetWindowTextW(f.edit, w!("alpha bravo charlie delta echo foxtrot")) }.unwrap();
        let a = char_point(f.edit, 1);
        let b = char_point(f.edit, 21);
        let path = [a, b].repeat(6);
        let r = run(
            f,
            json!([{"do":"drag","path":path}]),
            Some(DRAG_ESCAPE),
            false,
        );
        assert_eq!(r["steps"][0]["status"], "partial", "{r}");
        assert_eq!(r["reason"], plan::events::ESC, "{r}");
        assert!(!left_down());
    });
}

#[test]
#[ignore = "replaces text in an old text box that ignores Ctrl+A"]
fn live_side_set_replaces_old_text() {
    fixture(Mode::Ordinary, |f| {
        // SAFETY: Set text and the caret only in the test edit.
        unsafe {
            SetWindowTextW(f.edit, w!("alpha bravo charlie")).unwrap();
            SendMessageW(f.edit, EM_SETSEL, Some(WPARAM(6)), Some(LPARAM(11)));
        }
        let steps = json!([{"do":"set","target":{"id":"101"},"value":"new text"}]);
        let r = run(f, steps, None, false);
        assert_eq!(r["steps"][0]["status"], "verified", "{r}");
        assert_eq!(value(f.edit), "new text");
    });
}

fn slowly(f: &Fixture, steps: Value, event: Option<u32>) -> (Value, u128) {
    let c = Arc::new(Control::default());
    assert!(c.panel.set(crate::mcp::display::Link::agreeing()).is_ok());
    let start = std::time::Instant::now();
    let r = run_with(f, steps, event, false, c, &[Switch::SlowPointer]);
    (r, start.elapsed().as_millis())
}

#[test]
#[ignore = "changes, drags and clicks in the fixture with the slow pointer"]
fn live_side_slow_pointer() {
    fixture(Mode::Ordinary, |f| {
        // SAFETY: Set text only on the test edit, with a static string.
        unsafe { SetWindowTextW(f.edit, w!("alpha bravo charlie")) }.unwrap();
        let path = [char_point(f.edit, 6), char_point(f.edit, 11)];
        let (r, ms) = slowly(
            f,
            json!([
                {"do":"click","method":"control","target":{"id":"103"}},
                {"do":"set","target":{"id":"101"},"value":"alpha delta charlie"},
                {"do":"drag","path":path,"over":{"id":"101"}}
            ]),
            None,
        );
        assert_eq!(r["status"], "done", "{r}");
        assert_eq!(value(f.edit), "alpha delta charlie");
        // Watching takes 600 ms for each step and is not counted as work.
        assert!((1800..8000).contains(&ms), "{ms}");
        assert!(
            r["total_ms"].as_u64().unwrap() + 1800 <= ms as u64,
            "{r} {ms}"
        );
    });
}

#[test]
#[ignore = "presses Esc while the slow pointer is on its way"]
fn live_side_slow_pointer_escape() {
    fixture(Mode::Ordinary, |f| {
        let steps = json!([{"do":"click","method":"control","target":{"id":"103"}}]);
        let (r, _) = slowly(f, steps, Some(ESCAPE));
        assert_eq!(r["reason"], plan::events::ESC, "{r}");
        // SAFETY: Query our test checkbox only.
        let box_ = unsafe { GetDlgItem(Some(f.window), 103) }.unwrap();
        // SAFETY: As above.
        let checked = unsafe { SendMessageW(box_, BM_GETCHECK, None, None) }.0;
        assert_eq!(checked, 0, "clicked after Esc");
    });
}

#[test]
#[ignore = "changes a real combo box and edit in the fixture"]
fn live_side_set_combo_and_edit() {
    fixture(Mode::SetValues, |f| {
        let r = run(
            f,
            json!([
                {"do":"set","target":{"id":"104"},"value":"24"},
                {"do":"set","target":{"id":"101"},"value":"new text"}
            ]),
            None,
            false,
        );
        assert_eq!(r["status"], "done", "{r}");
        assert_eq!(r["steps"][0]["status"], "verified", "{r}");
        assert_eq!(r["steps"][0]["value"], "24");
        assert_eq!(r["steps"][1]["status"], "verified", "{r}");
        assert_eq!(value(f.edit), "new text");
        // SAFETY: Query the selected index in the fixture combo only.
        unsafe {
            let combo = GetDlgItem(Some(f.window), 104).unwrap();
            assert_eq!(SendMessageW(combo, CB_GETCURSEL, None, None).0, 1);
        }
        assert_eq!(CHOICES.load(SeqCst), 1, "the window was not told once");
    });
}
fn click(f: &Fixture) {
    let start = mouse::position().unwrap();
    let r = run(
        f,
        json!([{"do":"click","method":"control","target":{"id":"103"}}]),
        None,
        false,
    );
    assert_eq!(r["status"], "done", "{r}");
    assert_eq!(r["steps"][0]["method"], "control");
    assert_eq!(r["steps"][0]["status"], "not_verified");
    // SAFETY: Query our test checkbox only.
    wait_until(|| unsafe { SendMessageW(f.button, BM_GETCHECK, None, None).0 == 1 });
    assert_eq!(mouse::position().unwrap(), start)
}
#[test]
#[ignore = "real UIA checkbox"]
fn live_side_pointer_unchanged() {
    fixture(Mode::Ordinary, click)
}

#[test]
#[ignore = "activates a second fixture and toggles a covered checkbox"]
fn live_side_covered_control() {
    fixture(Mode::Ordinary, |f| {
        post(f.window, SWITCH);
        let focused = || {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: Read-only foreground and focus queries.
            unsafe {
                GetForegroundWindow() == f.second
                    && GetGUIThreadInfo(0, &mut info).is_ok()
                    && info.hwndFocus == f.other_edit
            }
        };
        wait_until(focused);
        click(f);
        thread::sleep(Duration::from_millis(200));
        assert!(focused())
    })
}
/// Watches for a second and a half that front window and focus never change.
fn undisturbed(window: HWND, edit: HWND) -> thread::JoinHandle<bool> {
    let (window, edit) = (window.0 as usize, edit.0 as usize);
    thread::spawn(move || {
        let end = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < end {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: Read-only foreground and focus queries.
            let kept = unsafe {
                GetForegroundWindow().0 as usize == window
                    && GetGUIThreadInfo(0, &mut info).is_ok()
                    && info.hwndFocus.0 as usize == edit
            };
            if !kept {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        true
    })
}
/// Like two programs: the user's window has its own thread and input queue.
#[test]
#[ignore = "activates a window on another thread and toggles a covered checkbox"]
fn live_side_other_program() {
    fixture(Mode::Ordinary, |f| {
        let (tx, rx) = mpsc::channel();
        let user = thread::spawn(move || {
            let window = create_window(180, None);
            let edit = child(window, w!("EDIT"), w!(""), 30, 0, 201);
            // SAFETY: This thread owns both windows and runs their messages.
            unsafe {
                let _ = ShowWindow(window, SW_SHOW);
                keyboard::bring_forward(window, 0);
                let _ = SetFocus(Some(edit));
                tx.send((window.0 as usize, edit.0 as usize)).unwrap();
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 && msg.message != WM_APP {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                DestroyWindow(window).unwrap()
            }
        });
        let (window, edit) = rx.recv().unwrap();
        let own = Fixture {
            second: HWND(window as *mut _),
            other_edit: HWND(edit as *mut _),
            ..*f
        };
        let watch = undisturbed(own.second, own.other_edit);
        click(&own);
        let kept = watch.join().unwrap();
        post(own.second, WM_APP);
        user.join().unwrap();
        assert!(kept)
    })
}
/// Starts with the second window in front. The plan's window has to come
/// forward once, stay there, and give the front back at the end.
fn fronts(steps: Value, on: &[Switch]) {
    fixture(Mode::Ordinary, |f| {
        // SAFETY: Read foreground identity only.
        let front = || unsafe { GetForegroundWindow() }.0 as usize;
        let (window, second) = (f.window.0 as usize, f.second.0 as usize);
        post(f.window, SWITCH);
        wait_until(|| front() == second);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = done.clone();
        let watcher = thread::spawn(move || {
            let mut seen = vec![second];
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let now = front();
                if now != 0 && seen.last() != Some(&now) {
                    seen.push(now)
                }
                thread::sleep(Duration::from_millis(2))
            }
            seen
        });
        let c = Arc::new(Control::default());
        assert!(c.panel.set(crate::mcp::display::Link::agreeing()).is_ok());
        let r = run_with(f, steps, None, false, c, on);
        thread::sleep(Duration::from_millis(200));
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(r["status"], "done", "{r}");
        assert_eq!(watcher.join().unwrap(), [second, window, second]);
    })
}
#[test]
#[ignore = "brings the fixture to the front for a sign-in answered by the test"]
fn live_side_signed_in_page_stays_in_front() {
    fronts(
        json!([
            {"do":"sign_in","site":"example.com"},
            {"do":"wait","for":{"id":"103"}},
            {"do":"wait","for":{"id":"never"},"gone":true,"timeout_ms":500},
            {"do":"click","method":"control","target":{"id":"103"}}
        ]),
        &[],
    )
}
#[test]
#[ignore = "keeps the fixture in front during reading, a click and typing"]
fn live_side_works_in_front() {
    fronts(
        json!([
            {"do":"wait","for":{"id":"103"}},
            {"do":"click","method":"control","target":{"id":"103"}},
            {"do":"click","target":{"id":"101"}},
            {"do":"type","method":"keys","text":"ab"},
            {"do":"wait","for":{"id":"never"},"gone":true,"timeout_ms":500}
        ]),
        &[Switch::InFront],
    )
}
#[test]
#[ignore = "types into the test edit, then the fixture takes the front by itself"]
fn live_side_late_popup() {
    fixture(Mode::Ordinary, |f| {
        // SAFETY: Read foreground identity only.
        let front = || unsafe { GetForegroundWindow() }.0 as usize;
        let (window, second) = (f.window.0 as usize, f.second.0 as usize);
        post(f.window, SWITCH);
        wait_until(|| front() == second);
        let watcher = thread::spawn(move || {
            // The plan first waits for two seconds without input.
            let end = Instant::now() + Duration::from_secs(10);
            while front() != window && Instant::now() < end {
                thread::sleep(Duration::from_millis(5))
            }
            wait_until(|| front() == second);
            post(HWND(window as *mut _), POP);
            wait_until(|| front() == window);
            wait_until(|| front() == second);
            thread::sleep(Duration::from_millis(200));
            front() == second
        });
        let r = run(
            f,
            json!([
                {"do":"type","method":"keys","text":"a"},
                {"do":"wait","for":{"name":"not present"},"timeout_ms":2000}
            ]),
            None,
            false,
        );
        // A search cut short by the popup is fine here. The front matters.
        let reason = r["reason"].as_str().unwrap();
        assert!(reason.starts_with("wait timed out"), "{r}");
        assert!(watcher.join().unwrap());
        assert_eq!(front(), second)
    })
}
#[test]
#[ignore = "sends untagged input while waiting"]
fn live_side_background_letter() {
    fixture(Mode::Ordinary, |f| {
        let r = run(
            f,
            json!([{"do":"wait","for":{"name":"not present"},"timeout_ms":900}]),
            Some(LETTER),
            false,
        );
        assert_eq!(r["reason"], "wait timed out", "{r}");
        assert_eq!(value(f.edit).to_lowercase(), "z")
    })
}
#[test]
#[ignore = "sends untagged input during real typing"]
fn live_side_typing_letter() {
    fixture(Mode::Letter, |f| {
        let r = run(
            f,
            json!([{"do":"type","method":"keys","text":"a".repeat(256)}]),
            None,
            false,
        );
        assert_eq!(r["reason"], plan::events::USER_KEY, "{r}");
        assert_eq!(r["steps"][0]["status"], "partial")
    })
}
#[test]
#[ignore = "sends untagged Esc during a background wait"]
fn live_side_escape() {
    fixture(Mode::Ordinary, |f| {
        let r = run(
            f,
            json!([{"do":"wait","for":{"name":"not present"},"timeout_ms":3000}]),
            Some(ESCAPE),
            false,
        );
        assert_eq!(r["reason"], plan::events::ESC, "{r}")
    })
}
#[test]
#[ignore = "posts WM_CLOSE to the fixture with a save question"]
fn live_side_save_question() {
    fixture(Mode::SaveQuestion, |f| {
        let r = run(
            f,
            json!([{"do":"open","app":std::env::current_exe().unwrap().file_name().unwrap().to_str().unwrap()}]),
            None,
            true,
        );
        assert_eq!(r["status"], "done", "{r}");
        assert_eq!(r["after"], plan::side::close_result(false), "{r}");
        // SAFETY: The test owns both windows.
        assert!(unsafe {
            IsWindow(Some(f.window)).as_bool() && IsWindowVisible(f.second).as_bool()
        });
        assert_eq!(value(f.second), "Save changes?")
    })
}
