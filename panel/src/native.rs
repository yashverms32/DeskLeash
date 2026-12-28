use crate::{
    Check,
    layout::{Monitor, Rect},
};
use std::{
    ffi::OsString,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::PathBuf,
    process::{Command, Stdio},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            SystemInformation::{GetLocalTime, GetSystemDirectoryW},
            Threading::*,
        },
        UI::{
            HiDpi::*,
            Shell::{DefSubclassProc, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, w},
};

const BAD: &str = "cannot position protected panel window";
/// The work area of the monitor at a point, without the taskbar.
pub fn desk(at: [i32; 2]) -> Check<Monitor> {
    screen(at, false)
}
/// The primary work area, or everything on the monitor at a point.
pub fn monitor(at: Option<[i32; 2]>) -> Check<Monitor> {
    screen(at.unwrap_or_default(), at.is_some())
}
fn screen([x, y]: [i32; 2], whole: bool) -> Check<Monitor> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dx, mut dy) = (0, 0);
    // SAFETY: PMv2 process. Origin is on the primary monitor. The work
    // rectangle and DPI outputs are local and used only after success.
    unsafe {
        let h = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(h, &mut info).as_bool() {
            return Err(BAD);
        }
        GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).map_err(|_| BAD)?;
    }
    let r = if whole { info.rcMonitor } else { info.rcWork };
    Ok(Monitor {
        area: Rect {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        },
        dpi: dx,
    })
}
pub fn cursor() -> Check<[i32; 2]> {
    let mut p = POINT::default();
    // SAFETY: Query only, with a stack-allocated point.
    unsafe { GetPhysicalCursorPos(&mut p) }.map_err(|_| BAD)?;
    Ok([p.x, p.y])
}
pub fn animate() -> bool {
    let mut enabled = BOOL(0);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes a single BOOL.
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut BOOL).cast()),
            Default::default(),
        )
    }
    .is_ok()
        && enabled.as_bool()
}
pub fn time() -> String {
    // SAFETY: No pointers, returns local wall time by value.
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

unsafe extern "system" fn no_activate(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }
    // SAFETY: Forward unchanged arguments along this subclass chain.
    unsafe { DefSubclassProc(h, msg, w, l) }
}

#[derive(Clone, Copy)]
pub struct Window(usize);
impl Window {
    // Called on the window's owning thread before it is ever visible.
    pub fn protect(raw: usize, kind: &str) -> Check<Self> {
        let win = Self(raw);
        let h = win.handle();
        // SAFETY: Tauri owns this top-level window until process shutdown.
        // The subclass callback is static and retains no user data.
        unsafe {
            if kind != "history" {
                let mut flags = WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
                if matches!(kind, "pointer" | "notice") {
                    flags |= WS_EX_LAYERED | WS_EX_TRANSPARENT
                }
                let old = GetWindowLongW(h, GWL_EXSTYLE) as u32;
                SetWindowLongW(
                    h,
                    GWL_EXSTYLE,
                    ((old | flags.0) & !WS_EX_APPWINDOW.0) as i32,
                );
                if GetWindowLongW(h, GWL_EXSTYLE) as u32 & flags.0 != flags.0
                    || !SetWindowSubclass(h, Some(no_activate), 1, 0).as_bool()
                {
                    return Err(BAD);
                }
                if matches!(kind, "pointer" | "notice") {
                    SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA).map_err(|_| BAD)?;
                }
            }
        }
        win.recordable(false)?;
        Ok(win)
    }
    /// Whether screenshots and recordings show this window.
    pub fn recordable(self, on: bool) -> Check<()> {
        let affinity = if on { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
        // SAFETY: Changes one attribute of this process's own window.
        unsafe { SetWindowDisplayAffinity(self.handle(), affinity) }
            .map_err(|_| "cannot change whether pictures show the panel")
    }
    fn handle(self) -> HWND {
        HWND(self.0 as *mut _)
    }
    pub fn show(self, r: Rect) -> Check<()> {
        // SAFETY: Synchronous physical placement. Never activate the overlay.
        unsafe {
            SetWindowPos(
                self.handle(),
                Some(HWND_TOPMOST),
                r.x,
                r.y,
                r.w,
                r.h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
            )
        }
        .map_err(|_| BAD)?;
        if !self.visible() {
            return Err(BAD);
        }
        Ok(())
    }
    pub fn visible(self) -> bool {
        // SAFETY: Borrow this handle for a visibility query.
        unsafe { IsWindowVisible(self.handle()).as_bool() && !IsIconic(self.handle()).as_bool() }
    }
    pub fn hide(self) {
        // SAFETY: Neither overlay has focus.
        unsafe {
            let _ = ShowWindow(self.handle(), SW_HIDE);
        }
    }
}

// The tray thread owns the mutex for its whole lifetime. If killed, Windows
// transfers abandoned ownership to the next waiter.
pub struct TrayLease(HANDLE);
impl TrayLease {
    pub fn acquire() -> Check<Self> {
        // SAFETY: Static name. Only this background thread waits.
        unsafe {
            let h = CreateMutexW(None, false, w!("Local\\DeskLeash.PanelTray")).map_err(|_| BAD)?;
            if matches!(
                WaitForSingleObject(h, INFINITE),
                WAIT_OBJECT_0 | WAIT_ABANDONED
            ) {
                Ok(Self(h))
            } else {
                let _ = CloseHandle(h);
                Err(BAD)
            }
        }
    }
}
impl Drop for TrayLease {
    fn drop(&mut self) {
        // SAFETY: Only the acquiring thread drops this guard.
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

// Presence only, shared across chats. This mutex is never locked.
pub struct Working(HANDLE);
impl Working {
    pub fn new() -> Check<Self> {
        // SAFETY: Named, non-inheritable, no initial ownership.
        unsafe { CreateMutexW(None, false, w!("Local\\DeskLeash.PanelWorking")) }
            .map(Self)
            .map_err(|_| BAD)
    }
    pub fn any() -> bool {
        // SAFETY: Open only an existing named handle. Drop closes the probe.
        unsafe {
            OpenMutexW(
                MUTEX_MODIFY_STATE,
                false,
                w!("Local\\DeskLeash.PanelWorking"),
            )
        }
        .map(Self)
        .is_ok()
    }
}
impl Drop for Working {
    fn drop(&mut self) {
        // SAFETY: Exactly one close per handle.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// Programs started from the tray must not keep the server's pipes open.
pub fn keep_pipes() -> Check<()> {
    use windows::Win32::System::Console::*;
    for kind in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE] {
        // SAFETY: Changes one flag on this process's own standard handle.
        unsafe {
            GetStdHandle(kind)
                .and_then(|h| SetHandleInformation(h, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0)))
        }
        .map_err(|_| "cannot protect panel pipes")?;
    }
    Ok(())
}

pub fn edit(path: PathBuf) -> Check<()> {
    let mut buf = [0u16; 512];
    // SAFETY: The binding supplies the buffer size in UTF-16 code units.
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("cannot locate Notepad");
    }
    let exe = PathBuf::from(OsString::from_wide(&buf[..n])).join("notepad.exe");
    let start = |flags: u32| {
        Command::new(&exe)
            .arg(&path)
            .creation_flags(flags)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };
    // Outside the panel's job, closing a chat cannot close unsaved settings.
    // A parent job can forbid that, and then the editor closes with the chat.
    start(CREATE_BREAKAWAY_FROM_JOB.0)
        .or_else(|_| start(0))
        .map(|_| ())
        .map_err(|_| "cannot open settings")
}
