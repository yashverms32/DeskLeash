//! Only on an idle desktop with both debug binaries and no other panels.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};
use windows::{
    Win32::{
        Foundation::{LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::*,
        UI::HiDpi::GetDpiForWindow,
    },
    core::PCWSTR,
};

#[derive(PartialEq, Clone, Copy)]
enum CasePanel {
    Focus,
    Capture,
    Through,
    Avoid,
    Stop,
    Approve,
    SignIn,
}

/// Real button presses during a test. A person answering the card would make
/// the approval test fail for the wrong reason.
static HUMAN: AtomicUsize = AtomicUsize::new(0);
unsafe extern "system" fn watch(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: HC_ACTION supplies this structure. Every event is forwarded.
    unsafe {
        if code == HC_ACTION as i32
            && matches!(w.0 as u32, WM_LBUTTONDOWN | WM_RBUTTONDOWN)
            && (*(l.0 as *const MSLLHOOKSTRUCT)).flags & LLMHF_INJECTED == 0
        {
            HUMAN.fetch_add(1, SeqCst);
        }
        CallNextHookEx(None, code, w, l)
    }
}

fn rect(h: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: Caller keeps the test or panel window alive.
    unsafe { GetWindowRect(h, &mut r).unwrap() }
    r
}
/// An installed panel can be running too. It is hidden while its server has
/// no plan, so only a visible window can belong to this test.
fn visible(title: PCWSTR) -> Option<HWND> {
    let mut last = None;
    // SAFETY: Static titles and queries only. Each handle comes from Windows.
    unsafe {
        while let Ok(h) = FindWindowExW(None, last, None, title) {
            if IsWindowVisible(h).as_bool() {
                return Some(h);
            }
            last = Some(h)
        }
    }
    None
}
fn overlay(title: PCWSTR) -> HWND {
    let h = visible(title).unwrap();
    // SAFETY: Style query on a visible overlay.
    unsafe {
        assert_ne!(
            GetWindowLongW(h, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE.0,
            0
        );
        h
    }
}
fn click(point: POINT, expected: HWND) {
    // SAFETY: Check the actual root again immediately before sending the
    // balanced click. Never click outside the fixture or its Stop button.
    unsafe {
        SetCursorPos(point.x, point.y).unwrap();
        assert_eq!(GetAncestor(WindowFromPoint(point), GA_ROOT), expected);
        let input = [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP].map(|dw_flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: dw_flags,
                    ..Default::default()
                },
            },
        });
        assert_eq!(SendInput(&input, size_of::<INPUT>() as i32), 2);
    }
}

// Same whole-screen raster operation as shot/pixels.rs. The fixture covers
// the primary work area. Compare the pixels under BOTH overlays before/after.
fn picture() -> Vec<u32> {
    // SAFETY: Local compatible DC and bitmap, deselected before GetDIBits.
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let dc = GetDC(None);
        let copy = CreateCompatibleDC(Some(dc));
        let bmp = CreateCompatibleBitmap(dc, w, h);
        let old = SelectObject(copy, bmp.into());
        BitBlt(copy, 0, 0, w, h, Some(dc), x, y, SRCCOPY | CAPTUREBLT).unwrap();
        SelectObject(copy, old);
        let mut bits = vec![0u32; (w * h) as usize];
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let rows = GetDIBits(
            copy,
            bmp,
            0,
            h as u32,
            Some(bits.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(copy);
        let _ = DeleteObject(bmp.into());
        ReleaseDC(None, dc);
        assert_eq!(rows, h);
        bits
    }
}
// The plan names a button that does not exist. Only a real approval could get
// far enough to look for it, and clicks made by software must not count.
fn software_cannot_allow(front: usize) {
    let mut s = Server::start(front);
    let h = HWND(front as *mut _);
    let exe = std::env::current_exe().unwrap();
    let app = exe.file_name().unwrap().to_str().unwrap();
    s.call(
        1,
        "run_plan",
        json!({"id":"approve","plan":{"app":app,"steps":[
            {"do":"click","target":{"name":"Delete everything"}}
        ]}}),
    );
    let start = Instant::now();
    let card = loop {
        assert!(start.elapsed() < Duration::from_secs(30));
        if let Some(card) = visible(w!("DeskLeash Plan")) {
            break card;
        }
        thread::sleep(Duration::from_millis(50));
    };
    // Past the short delay that protects against accidental clicks.
    thread::sleep(Duration::from_millis(1500));
    // SAFETY: Query foreground and scale without changing them.
    let (front_now, dpi) = unsafe { (GetForegroundWindow(), GetDpiForWindow(card) as i32) };
    assert_eq!(front_now, h);
    let r = rect(card);
    let y = r.bottom - 44 * dpi / 96;
    let quarter = (r.right - r.left) / 4;
    let allow = r.right - quarter;
    click(POINT { x: allow, y }, card);
    // An approved plan first waits two seconds for the user to be idle.
    // Looking earlier would pass even if the click had counted.
    let clicked = Instant::now();
    while clicked.elapsed() < Duration::from_secs(4) {
        assert!(
            !s.path.join("plans.json").exists(),
            "allowed {:?} after a software click, real clicks: {}",
            clicked.elapsed(),
            HUMAN.load(SeqCst)
        );
        thread::sleep(Duration::from_millis(20));
    }
    let x = r.left + quarter;
    click(POINT { x, y }, card);
    let report = s.recv(1).to_string();
    assert!(
        report.contains("did not allow"),
        "{report}, real clicks: {}",
        HUMAN.load(SeqCst)
    );
    assert!(!s.path.join("plans.json").exists());
    s.finish()
}
// The user types into the page while the card waits. That must neither stop
// the plan nor reach its report, and software cannot click Continue.
fn signing_in(front: usize) {
    let mut s = Server::start(front);
    let exe = std::env::current_exe().unwrap();
    let app = exe.file_name().unwrap().to_str().unwrap();
    s.call(
        1,
        "run_plan",
        json!({"id":"sign-in","plan":{"app":app,"steps":[
            {"do":"sign_in","site":"example.com"},
            {"do":"wait","for":{"id":"never-present"},"timeout_ms":100}
        ]}}),
    );
    let step = |s: &mut Server| {
        s.call(2, "status", json!({}));
        let status = s.recv(2);
        let status: Value =
            serde_json::from_str(status["content"][0]["text"].as_str().unwrap()).unwrap();
        status["step"].as_u64().unwrap_or(0)
    };
    let start = Instant::now();
    while step(&mut s) != 1 {
        assert!(start.elapsed() < Duration::from_secs(40));
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_millis(2000));
    for key in b"HUNTER".map(|c| VIRTUAL_KEY(c.into())) {
        let input = [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP].map(|flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: key,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        });
        // SAFETY: Balanced keys, checked to reach only the test edit.
        unsafe {
            assert_eq!(GetForegroundWindow(), HWND(front as *mut _));
            assert_eq!(SendInput(&input, size_of::<INPUT>() as i32), 2);
        }
        thread::sleep(Duration::from_millis(30));
    }
    let card = visible(w!("DeskLeash Plan")).unwrap();
    let r = rect(card);
    // SAFETY: Scale of the visible card.
    let y = r.bottom - 44 * unsafe { GetDpiForWindow(card) } as i32 / 96;
    let quarter = (r.right - r.left) / 4;
    let x = r.right - quarter;
    click(POINT { x, y }, card);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(step(&mut s), 1, "real clicks: {}", HUMAN.load(SeqCst));
    let x = r.left + quarter;
    click(POINT { x, y }, card);
    let report = s.recv(1).to_string();
    assert!(report.contains("chose Stop"), "{report}");
    let journal = std::fs::read_to_string(s.path.join("plans.json")).unwrap();
    for text in [report, journal] {
        assert!(!text.to_lowercase().contains("hunter"), "{text}");
    }
    assert!(!s.path.join("paused").exists());
    s.finish()
}
fn driver(case: CasePanel, front: usize, received: Arc<AtomicBool>) {
    if case == CasePanel::Approve {
        return software_cannot_allow(front);
    }
    if case == CasePanel::SignIn {
        return signing_in(front);
    }
    let mut s = Server::start(front);
    let h = HWND(front as *mut _);
    let exe = std::env::current_exe().unwrap();
    let app = exe.file_name().unwrap().to_str().unwrap();
    let r = rect(h);
    // SAFETY: Read the fixture's physical scale.
    let px = |n: i32| n * unsafe { GetDpiForWindow(h) } as i32 / 96;
    let x = if case == CasePanel::Avoid {
        r.right - px(160)
    } else {
        r.left + px(180)
    };
    let y = r.top + px(100);
    thread::sleep(Duration::from_millis(300));
    let before = (case == CasePanel::Capture).then(picture);
    s.call(
        1,
        "run_plan",
        json!({"id":"overlays","plan":{"app":app,"steps":[
            {"do":"move","target":{"at":[x,y]}},
            {"do":"wait","for":{"id":"never-present"},"timeout_ms":15000}
        ]}}),
    );
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < Duration::from_secs(40));
        s.call(2, "status", json!({}));
        let status = s.recv(2);
        let parsed: Value =
            serde_json::from_str(status["content"][0]["text"].as_str().unwrap()).unwrap();
        if parsed["step"] == 2 {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    thread::sleep(Duration::from_millis(300));
    let card = overlay(w!("DeskLeash Plan"));
    let pointer = overlay(w!("DeskLeash Pointer"));
    let (c, p) = (rect(card), rect(pointer));
    // SAFETY: Query foreground without changing it.
    assert_eq!(unsafe { GetForegroundWindow() }, h);
    match case {
        CasePanel::Through => {
            click(
                POINT {
                    x: p.left + px(48),
                    y: p.top + px(35),
                },
                h,
            );
        }
        CasePanel::Stop => {
            click(
                POINT {
                    x: c.left.midpoint(c.right),
                    y: c.bottom - px(44),
                },
                card,
            );
        }
        CasePanel::Avoid => {
            assert!(c.right + px(24) < x || c.top > y + px(24));
        }
        CasePanel::Capture => {
            let after = picture();
            let before = before.unwrap();
            // SAFETY: Virtual screen metrics match picture's coordinate system.
            let (ox, oy, w) = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                )
            };
            for area in [c, p] {
                let mut changed = 0;
                for yy in area.top..area.bottom {
                    for xx in area.left..area.right {
                        let i = ((yy - oy) * w + xx - ox) as usize;
                        changed += usize::from(before[i] != after[i]);
                    }
                }
                assert!(
                    changed < 100,
                    "overlay visible in picture ({changed} pixels)"
                );
            }
        }
        CasePanel::Focus | CasePanel::Approve | CasePanel::SignIn => {}
    }
    if case != CasePanel::Stop {
        s.send(json!({"method":"notifications/cancelled","params":{"requestId":1}}))
    }
    let report = s.recv(1);
    if matches!(case, CasePanel::Through | CasePanel::Stop) {
        assert!(if case == CasePanel::Through {
            report.to_string().contains("cancelled")
        } else {
            report.to_string().contains("paused by the user")
        });
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end
            && !if case == CasePanel::Through {
                received.load(SeqCst)
            } else {
                s.path.join("paused").is_file()
            }
        {
            thread::sleep(Duration::from_millis(10));
        }
        if case == CasePanel::Through {
            assert!(received.load(SeqCst))
        } else {
            assert!(s.path.join("paused").is_file())
        }
    }
    s.finish()
}
fn check(case: CasePanel) {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    deskleash::win::initialize().unwrap();
    let owned = Windows::new();
    let mut work = RECT::default();
    // SAFETY: Resize only our fixture, using the primary work area.
    unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            Default::default(),
        )
        .unwrap();
        SetWindowPos(
            owned.front,
            None,
            work.left,
            work.top,
            work.right - work.left,
            work.bottom - work.top,
            SWP_NOZORDER,
        )
        .unwrap();
        SetWindowPos(
            owned.edit,
            None,
            0,
            0,
            work.right - work.left,
            work.bottom - work.top,
            SWP_NOZORDER,
        )
        .unwrap();
    }
    HUMAN.store(0, SeqCst);
    // SAFETY: Static callback on this thread, which pumps messages below.
    let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(watch), None, 0).unwrap() };
    let front = owned.front.0 as usize;
    let received = Arc::new(AtomicBool::new(false));
    let signal = received.clone();
    let worker = thread::spawn(move || driver(case, front, signal));
    let start = Instant::now();
    while !worker.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(70));
        // SAFETY: Pump only the owning test thread and monitor real focus.
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.hwnd == owned.edit && msg.message == WM_LBUTTONDOWN {
                    received.store(true, SeqCst)
                }
                DispatchMessageW(&msg);
            }
            assert_eq!(GetForegroundWindow(), owned.front);
            assert_eq!(GetFocus(), owned.edit);
        }
        thread::sleep(Duration::from_millis(2))
    }
    // SAFETY: Installed above on this thread.
    let _ = unsafe { UnhookWindowsHookEx(hook) };
    worker.join().unwrap()
}

#[test]
#[ignore = "live desktop, activates and moves"]
fn live_panel_never_takes_focus() {
    check(CasePanel::Focus)
}
#[test]
#[ignore = "live desktop, captures all monitors"]
fn live_panel_card_and_pointer_absent_from_screen_picture() {
    check(CasePanel::Capture)
}
#[test]
#[ignore = "live desktop, clicks fixture"]
fn live_panel_click_through_pointer() {
    check(CasePanel::Through)
}
#[test]
#[ignore = "live desktop, moves pointer"]
fn live_panel_card_moves_off_target() {
    check(CasePanel::Avoid)
}
#[test]
#[ignore = "live desktop, clicks Stop"]
fn live_panel_stop_pauses_without_focus() {
    check(CasePanel::Stop)
}
#[test]
#[ignore = "live desktop, clicks the approval buttons"]
fn live_panel_software_clicks_cannot_allow() {
    check(CasePanel::Approve)
}
#[test]
#[ignore = "live desktop, types into the fixture and clicks the sign-in card"]
fn live_panel_sign_in() {
    check(CasePanel::SignIn)
}
