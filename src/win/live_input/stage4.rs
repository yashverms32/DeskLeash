use super::*;
use crate::{
    plan::{self, Mapping},
    win::{guard::Process, plan::run_for, uia::Com},
};
use serde_json::{Value, json};
use windows::Win32::{
    Foundation::{CloseHandle, ERROR_NO_MORE_FILES},
    Graphics::{Gdi::*, Imaging::*},
    System::{Com::*, Diagnostics::ToolHelp::*},
    UI::{HiDpi::GetDpiForWindow, Shell::SHCreateMemStream},
};

fn notepad_running() -> bool {
    // SAFETY: Snapshot is read-only. Close before returning and only
    // interpret end-of-enumeration as proof of absence.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap();
        let mut p = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut next = Process32FirstW(snapshot, &mut p);
        let running = loop {
            if let Err(error) = next {
                break error.code() != windows::core::Error::from(ERROR_NO_MORE_FILES).code();
            }
            let name = String::from_utf16_lossy(&p.szExeFile);
            if name
                .trim_end_matches('\0')
                .eq_ignore_ascii_case("notepad.exe")
            {
                break true;
            }
            next = Process32NextW(snapshot, &mut p);
        };
        CloseHandle(snapshot).unwrap();
        running
    }
}

fn run(app: &str, step: Value, required: Option<HWND>) -> plan::Report {
    let input = json!({"app":app,"steps":[step]}).to_string();
    let p = plan::read(input.as_bytes()).unwrap();
    run_for(&p, 0, required)
}
fn own_app() -> String {
    std::env::current_exe()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

#[test]
#[ignore = "launches and focuses Notepad, then requests close only on the verified new window"]
fn live_open_notepad() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    if notepad_running() {
        eprintln!("Skipping because Notepad is running or absence could not be verified");
        return;
    }
    // Without "stay" the window that was in front comes back.
    let input = json!({"app":"notepad.exe","after":"stay","steps":[
        {"do":"open","app":"notepad.exe"}
    ]});
    let p = plan::read(input.to_string().as_bytes()).unwrap();
    let r = run_for(&p, 0, None);
    assert_eq!(r.status, "done", "{}", r.render(false).unwrap());
    let handle = r.opened_window().expect("no window reported");
    let h = HWND(handle as *mut _);
    // Notepad was proven absent above, so any Notepad window is ours. Its first
    // process may hand over to another, so ask the window who owns it.
    // WM_CLOSE leaves save decisions to Notepad. Never answer any prompt.
    // SAFETY: Read the owner, then close only that verified window.
    unsafe {
        let mut owner = 0;
        GetWindowThreadProcessId(h, Some(&mut owner));
        assert!(Process::open(owner).unwrap().matches("notepad.exe"));
        assert_eq!(GetForegroundWindow(), h);
        PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        wait_until(|| !IsWindow(Some(h)).as_bool());
    }
}

#[test]
#[ignore = "installs stop hooks and queries the real Start menu"]
fn live_open_unknown() {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let name = format!(
        "deskleash-missing-{}-{}.exe",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let r = run(&name, json!({"do":"open","app":name}), None);
    let text = r.render(false).unwrap();
    assert_eq!(r.status, "refused", "{text}");
    assert!(
        text.contains("code 2,") && text.contains("opened=false"),
        "{text}"
    );
}

#[test]
#[ignore = "shows and switches between two test windows with real stop hooks"]
fn live_open_activate() {
    fixture(Mode::Ordinary, |f| {
        // SAFETY: Only the second test window is shown. The runner
        // is restricted to the first, with launching disabled.
        unsafe {
            let _ = ShowWindow(f.second, SW_SHOW);
        }
        keyboard::bring_forward(f.second, 0);
        // SAFETY: Read foreground identity only.
        wait_until(|| unsafe { GetForegroundWindow() } == f.second);
        let app = own_app();
        let r = run(&app, json!({"do":"open","app":app}), Some(f.window));
        let text = r.render(false).unwrap();
        assert!(
            r.status == "done" && text.contains("outcome=activated"),
            "{text}"
        );
    })
}

pub(super) struct Blocks(HBITMAP);
impl Drop for Blocks {
    fn drop(&mut self) {
        // SAFETY: Fixture shutdown releases the bitmap we created.
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}
pub(super) fn blocks(h: HWND) -> Blocks {
    // SS_BITMAP control with a red/green boundary at local x=230.
    let label = child(h, w!("STATIC"), w!(""), 246, 14, 301);
    let data: Vec<u32> = (0..400 * 64)
        .map(|i| if i % 400 < 200 { 0xff0000 } else { 0x00ff00 })
        .collect();
    // SAFETY: CreateBitmap copies exactly the initialized BGRA buffer.
    // The enclosing fixture keeps the bitmap alive for the control.
    unsafe {
        let bmp = CreateBitmap(400, 64, 1, 32, Some(data.as_ptr().cast()));
        assert!(!bmp.is_invalid());
        SendMessageW(
            label,
            STM_SETIMAGE,
            Some(WPARAM(0)),
            Some(LPARAM(bmp.0 as isize)),
        );
        Blocks(bmp)
    }
}

fn decode(bytes: &[u8]) -> ([u32; 2], Vec<u8>) {
    let _com = Com::start().unwrap();
    // SAFETY: Decode the committed in-memory PNG on this COM thread,
    // with an output buffer sized from the decoded frame.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
        let stream = SHCreateMemStream(Some(bytes)).unwrap();
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .unwrap();
        let frame = decoder.GetFrame(0).unwrap();
        let src = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGR, &frame).unwrap();
        let (mut w, mut h) = (0, 0);
        src.GetSize(&mut w, &mut h).unwrap();
        let mut data = vec![0; (w * h * 4) as usize];
        src.CopyPixels(std::ptr::null(), w * 4, &mut data).unwrap();
        ([w, h], data)
    }
}

fn shot(f: &Fixture) -> (Mapping, Vec<u8>) {
    thread::sleep(Duration::from_millis(200));
    let r = run(
        &own_app(),
        json!({"do":"screenshot","max_side":240}),
        Some(f.window),
    );
    let output = r.render(true).unwrap();
    let json: Value = serde_json::from_str(&output).unwrap();
    let p = &json["steps"][0]["screenshot"];
    eprintln!("capture timings and mapping {p}");
    assert_eq!(r.status, "done", "{output}");
    assert_eq!(json["input_sent"], false);
    let (image_size, data) = decode(r.png(1).unwrap());
    let m = r.mapping(1).unwrap();
    assert_eq!(m.image_size, image_size);
    (m, data)
}

fn pixel(m: Mapping, data: &[u8], x: usize, y: usize) -> &[u8] {
    let i = (y * m.image_size[0] as usize + x) * 4;
    &data[i..i + 3]
}
fn rectangle(h: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: Fixture HWND and writable local RECT.
    unsafe { GetWindowRect(h, &mut r) }.unwrap();
    r
}

#[test]
#[ignore = "captures an owned popup and sets an edit in an interactive fixture"]
fn live_result_picture_with_owned_popup() {
    use crate::{
        mcp::Control,
        win::{plan::prepare, stop},
    };
    use std::sync::Arc;
    fixture(Mode::OwnedPicture, |f| {
        let app = own_app();
        let p = plan::read_mcp(
            json!({"app":app,"steps":[{"do":"set","target":{"id":"101"},"value":"24"}]})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let _slot = stop::Slot::take().unwrap();
        let mut ready = prepare(
            &p,
            Some(f.window),
            None,
            Some(Arc::new(Control::default())),
            None,
            None,
        )
        .unwrap();
        ready.first(&p).unwrap();
        let report = ready.run(&p, None).unwrap();
        assert_eq!(report.status, "done", "{}", report.render(true).unwrap());
        assert_eq!(value(f.edit), "24");
        let picture = report
            .picture
            .as_ref()
            .unwrap_or_else(|| panic!("{}", report.compact().unwrap()));
        assert_eq!(picture.popups_missing, 0);
        let mapping = picture.mapping;
        let (size, pixels) = decode(picture.png.as_deref().unwrap());
        assert_eq!(mapping.image_size, size);
        let main = rectangle(f.window);
        let popup = rectangle(f.second);
        let secret = rectangle(f.other_edit);
        assert_eq!(mapping.origin, [main.left, main.top]);
        assert_eq!(
            mapping.physical(f64::from(size[0]), f64::from(size[1])),
            [popup.right, popup.bottom]
        );
        let at = |x, y| {
            let [x, y] = mapping.image(x, y);
            pixel(mapping, &pixels, x.floor() as usize, y.floor() as usize)
        };
        assert_eq!(at(main.left + 60, main.top + 265), [0, 0, 255]);
        assert_eq!(at(popup.left + 365, popup.top + 265), [0, 255, 0]);
        assert_eq!(at(secret.left + 270, secret.top + 20), [0; 3]);
    });
}

#[test]
#[ignore = "shows a coloured test window on a 125% monitor and captures it"]
fn live_shot_mapping() {
    fixture(Mode::Blocks, |f| {
        // SAFETY: Query DPI on our live test HWND.
        if unsafe { GetDpiForWindow(f.window) } != 120 {
            eprintln!("Skipping mapping test, set fixture monitor to 125%");
            return;
        }
        let (m, data) = shot(f);
        let r = rectangle(f.window);
        let row = 139;
        let edge = (16..210)
            .find(|&x| pixel(m, &data, x, row)[1] > 200)
            .unwrap();
        assert!(pixel(m, &data, edge - 1, row)[2] > 200);
        let [x, _] = m.physical(edge as f64, row as f64);
        assert!((x - r.left - 230).abs() as f64 <= 0.5);
        let bottom = (row..160)
            .find(|&y| {
                pixel(m, &data, edge + 5, y)[2] > 100 || pixel(m, &data, edge + 5, y)[1] < 150
            })
            .unwrap();
        let [_, y] = m.physical(edge as f64, bottom as f64);
        assert!((y - r.top - 310).abs() as f64 <= 0.5);
        assert_eq!(m.origin, [r.left, r.top]);
    })
}

#[test]
#[ignore = "shows two test edits and captures just the fixture to verify password masking"]
fn live_shot_password() {
    fixture(Mode::Ordinary, |f| {
        let (m, data) = shot(f);
        for (h, secret) in [(f.edit, false), (f.password, true)] {
            let r = rectangle(h);
            let [x, y] = m.image(r.left + 100, r.top + 20);
            assert_eq!(pixel(m, &data, x as usize, y as usize) == [0; 3], secret);
        }
    })
}

#[test]
#[ignore = "overlaps two test windows and captures the covered foreground fixture"]
fn live_shot_cover() {
    fixture(Mode::Blocks, |f| {
        // SAFETY: Put only our test window above the fixture without activation.
        unsafe {
            SetWindowPos(
                f.second,
                Some(HWND_TOPMOST),
                180,
                100,
                480,
                320,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .unwrap();
        }
        let (m, data) = shot(f);
        let sample = pixel(m, &data, 170, 139);
        assert!(
            sample[1] > 200 && sample[2] < 30 && sample[0] < 30,
            "{sample:?}"
        );
    })
}

#[test]
#[ignore = "captures ALL monitors including unrelated apps, writes and removes a temporary PNG"]
fn live_shot_screen() {
    fixture(Mode::Ordinary, |f| {
        let path = std::env::temp_dir().join(format!(
            "pilot-live-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let args = [
            "screenshot",
            "--app",
            &own_app(),
            "--area",
            "screen",
            "--out",
            path.to_str().unwrap(),
        ]
        .map(String::from);
        let (p, _, _) = plan::command(&args).unwrap();
        let r = run_for(&p, 0, Some(f.window));
        let text = r.render(false).unwrap();
        eprintln!("{text}");
        if text.contains("\"saved\":true") {
            let bytes = std::fs::read(&path);
            std::fs::remove_file(&path).unwrap();
            assert!(bytes.unwrap().starts_with(b"\x89PNG"));
        } else {
            panic!("screen capture failed")
        }
        assert_eq!(r.status, "done");
    })
}
