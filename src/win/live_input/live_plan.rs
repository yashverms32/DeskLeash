//! Only invoked by the ignored, serialized fixture tests.
use super::*;
use crate::{
    plan,
    win::{plan::run_for, stop},
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

static ESC_EVENTS: AtomicUsize = AtomicUsize::new(0);
static CHOICE: AtomicUsize = AtomicUsize::new(0);

pub(super) fn interrupt(mode: Mode, window: HWND, edit: HWND) {
    let events = if mode == Mode::Motion {
        vec![INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 40,
                    dwFlags: MOUSEEVENTF_MOVE,
                    ..Default::default()
                },
            },
        }]
    } else {
        let key = if mode == Mode::Escape {
            VK_ESCAPE
        } else {
            VK_Z
        };
        [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP]
            .map(|flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            })
            .to_vec()
    };
    // SAFETY: Only interrupt the foreground test edit. These inputs are
    // intentionally untagged to exercise the real low-level callback path.
    unsafe {
        assert!(stop::active());
        assert_eq!(GetForegroundWindow(), window);
        assert_eq!(GetFocus(), edit);
        assert_eq!(
            SendInput(&events, size_of::<INPUT>() as i32) as usize,
            events.len()
        );
    }
}

pub(super) fn on_message(mode: Mode, window: HWND, edit: HWND, msg: &MSG, interrupted: &mut bool) {
    if matches!(msg.message, WM_KEYDOWN | WM_KEYUP) && msg.wParam.0 == VK_ESCAPE.0 as usize {
        ESC_EVENTS.fetch_add(1, SeqCst);
    }
    // SAFETY: This is the fixture owner thread with live windows. The menu
    // is private to the nested loop and destroyed before checking the choice.
    unsafe {
        if msg.message == WM_KEYUP && msg.wParam.0 == VK_F4.0 as usize {
            if mode == Mode::Menu {
                assert_eq!(GetForegroundWindow(), window);
                let menu = CreatePopupMenu().unwrap();
                AppendMenuW(menu, MF_STRING, 77, w!("Pilot choice")).unwrap();
                let choice = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY,
                    210,
                    220,
                    None,
                    window,
                    None,
                );
                DestroyMenu(menu).unwrap();
                CHOICE.store(choice.0 as usize, SeqCst);
            } else if mode == Mode::Delayed {
                assert_ne!(SetTimer(Some(window), 42, 400, None), 0);
            }
        }
        if mode == Mode::Delayed && msg.message == WM_TIMER && msg.wParam.0 == 42 {
            KillTimer(Some(window), 42).unwrap();
            child(window, w!("STATIC"), w!("Ready now"), 190, 0, 104);
        }
        if matches!(mode, Mode::Escape | Mode::Letter | Mode::Motion)
            && !*interrupted
            && msg.message == WM_CHAR
            && msg.hwnd == edit
            && GetWindowTextLengthW(edit) == 7
        {
            // WM_CHAR is observed before dispatch, on the eighth character.
            *interrupted = true;
            interrupt(mode, window, edit);
        }
    }
}

impl Fixture {
    fn plan(&self, steps: Value) -> Value {
        let exe = std::env::current_exe().unwrap();
        let app = exe.file_name().unwrap().to_str().unwrap();
        let data = json!({"app":app,"steps":steps}).to_string();
        let plan = plan::read(data.as_bytes()).unwrap();
        let report = run_for(&plan, 0, Some(self.window));
        assert!(!stop::active());
        serde_json::from_str(&report.render(true).unwrap()).unwrap()
    }
}

#[test]
#[ignore = "sends real input to the test edit and clicks the test checkbox"]
fn live_plan_edit_click_wait_expect() {
    fixture(Mode::Ordinary, |f| {
        let r = f.plan(json!([
            {"do":"type","text":"hello"},
            {"do":"wait","for":{"name":"Test toggle"}},
            {"do":"click","target":{"name":"Test toggle"}},
            {"do":"expect","for":{"id":"101"},"text_equals":"hello","enabled":true}
        ]));
        assert_eq!(r["status"], "done", "{r}");
        // SAFETY: Only query our test checkbox.
        wait_until(|| unsafe { SendMessageW(f.button, BM_GETCHECK, None, None).0 == 1 });
    })
}

#[test]
#[ignore = "sends real input to open and click a standard #32768 popup menu"]
fn live_plan_popup_menu() {
    fixture(Mode::Menu, |f| {
        CHOICE.store(0, SeqCst);
        let r = f.plan(json!([
            {"do":"key","chord":"f4"},
            {"do":"wait","for":{"name":"Pilot choice","role":"MenuItem"}},
            {"do":"click","target":{"name":"Pilot choice","role":"MenuItem"}}
        ]));
        assert_eq!(r["status"], "done", "{r}");
        assert_eq!(r["steps"][2]["window"]["class"], "#32768");
        // Windows would move the real mouse for this menu by itself.
        assert_eq!(r["steps"][2]["method"], "mouse");
        wait_until(|| CHOICE.load(SeqCst) == 77)
    })
}

#[test]
#[ignore = "sends real input to start the test window timer"]
fn live_plan_delayed_control() {
    fixture(Mode::Delayed, |f| {
        let r = f.plan(json!([
            {"do":"key","chord":"f4"},
            {"do":"wait","for":{"name":"Ready now"},"timeout_ms":3000},
            {"do":"expect","for":{"name":"Ready now"},"text_contains":"Ready"}
        ]));
        assert_eq!(r["status"], "done", "{r}");
    })
}

#[test]
#[ignore = "sends real input before a failing assertion"]
fn live_plan_failed_expect() {
    fixture(Mode::Ordinary, |f| {
        let r = f.plan(json!([
            {"do":"type","text":"first"},
            {"do":"expect","for":{"id":"101"},"text_equals":"wrong"},
            {"do":"type","text":"later"}
        ]));
        assert_eq!(r["reason"], "text condition failed", "{r}");
        assert_eq!(r["steps"][2]["status"], "not_run");
        assert_eq!(value(f.edit), "first");
    })
}

#[test]
#[ignore = "sends real input to cancel a test menu with tagged Esc"]
fn live_plan_tagged_escape() {
    fixture(Mode::Menu, |f| {
        CHOICE.store(1, SeqCst);
        let r = f.plan(json!([
            {"do":"key","chord":"f4"},
            {"do":"wait","for":{"name":"Pilot choice"}},
            {"do":"key","chord":"esc"},
            {"do":"wait","for":{"name":"Pilot choice"},"gone":true}
        ]));
        assert_eq!(r["status"], "done", "{r}");
        wait_until(|| CHOICE.load(SeqCst) == 0)
    })
}

#[test]
#[ignore = "sends real input only in the fixture after hook cleanup during unwind"]
fn live_plan_unwind() {
    fixture(Mode::Ordinary, |f| {
        let unwind = std::panic::catch_unwind(|| {
            let _slot = stop::Slot::take().unwrap();
            let _monitor = stop::Monitor::start().unwrap();
            assert!(stop::active());
            panic!("test monitor cleanup")
        });
        assert!(unwind.is_err());
        assert!(!stop::active());
        let r = f.plan(json!([{"do":"type","text":"after cleanup"}]));
        assert_eq!(r["status"], "done", "{r}");
    })
}

fn interrupted(mode: Mode) {
    fixture(mode, |f| {
        ESC_EVENTS.store(0, SeqCst);
        let r = f.plan(json!([
            {"do":"move","target":{"id":"101"}},
            {"do":"type","method":"keys","text":"a".repeat(256)},
            {"do":"key","chord":"ctrl+n"}
        ]));
        let reason = match mode {
            Mode::Escape => "stopped by Esc",
            Mode::Letter => "stopped by user input: key",
            _ => "stopped by user input: mouse movement",
        };
        assert_eq!(r["reason"], reason, "{r}");
        assert_eq!(r["steps"][1]["characters_typed"], 8);
        assert_eq!(r["steps"][2]["status"], "not_run");
        thread::sleep(Duration::from_millis(100));
        let contents = value(f.edit).to_ascii_lowercase();
        assert_eq!(
            contents,
            if mode == Mode::Letter {
                "aaaaaaaaz"
            } else {
                "aaaaaaaa"
            }
        );
        assert_eq!(ESC_EVENTS.load(SeqCst), 0);
        for key in [
            VK_ESCAPE, VK_CONTROL, VK_LSHIFT, VK_RSHIFT, VK_Z, VK_A, VK_PACKET, VK_LBUTTON,
        ] {
            // SAFETY: Query only, no keys are pressed by this assertion.
            assert!(unsafe { GetAsyncKeyState(key.0 as i32) } >= 0)
        }
    })
}

#[test]
#[ignore = "sends real input and untagged Esc during typing"]
fn live_plan_escape() {
    interrupted(Mode::Escape)
}

#[test]
#[ignore = "sends real input and an untagged letter during typing"]
fn live_plan_letter() {
    interrupted(Mode::Letter)
}

#[test]
#[ignore = "sends real input and moves the pointer during typing"]
fn live_plan_motion() {
    interrupted(Mode::Motion)
}
