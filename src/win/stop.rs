use super::{mouse, service};
use crate::{data::Data, mcp::Control, mcp::display::FAST, plan::events::ESC};
use std::{cell::RefCell, sync::Arc, time::Instant};

struct Guard {
    data: Option<Data>,
    control: Option<Arc<Control>>,
    last: Instant,
}
thread_local! {static GUARD:RefCell<Option<Guard>>=const{RefCell::new(None)};}

use crate::{
    input::{Check, Point},
    plan::events::Signals,
};
use std::{
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering::SeqCst},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use windows::{
    Win32::{
        Foundation::*,
        Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
        System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount, Threading::*},
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

// Force initialization before installation. No lock or allocation on the hot path.
static SIGNALS: LazyLock<Signals> = LazyLock::new(Signals::default);
static QUIT: AtomicBool = AtomicBool::new(false);
static ALIVE: AtomicBool = AtomicBool::new(false);

pub(crate) struct Slot(HANDLE);
impl Slot {
    pub fn take() -> Check<Self> {
        Self::named(w!("Local\\DeskLeash.Plan"), 0)
    }
    pub(crate) fn journal() -> Check<Self> {
        Self::named(w!("Global\\DeskLeash.Journal"), 3000)
    }
    fn named(name: windows::core::PCWSTR, wait: u32) -> Check<Self> {
        // SAFETY: The name is static. Acquire separately so
        // WAIT_ABANDONED transfers ownership just like a successful wait.
        let h = unsafe { CreateMutexW(None, false, name) }.map_err(|_| "plan mutex unavailable")?;
        // SAFETY: h is a valid mutex handle, with a bounded wait.
        match unsafe { WaitForSingleObject(h, wait) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(h)),
            other => {
                // SAFETY: We did not acquire this handle's mutex.
                let _ = unsafe { CloseHandle(h) };
                Err(if other == WAIT_TIMEOUT {
                    "another plan is running"
                } else {
                    "plan mutex wait failed"
                })
            }
        }
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        // SAFETY: Only the acquiring thread owns this slot.
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

unsafe extern "system" fn keyboard(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: WH_KEYBOARD_LL supplies this structure for HC_ACTION.
        let k = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        let down = matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        service::event(k.dwExtraInfo == tag(), k.time);
        // Tab, system keys and the Windows keys can initiate an app switch.
        if down
            && k.dwExtraInfo != tag()
            && (w.0 as u32 == WM_SYSKEYDOWN || matches!(k.vkCode, 9 | 0x5b | 0x5c))
        {
            SIGNALS.switching()
        }
        if SIGNALS.key(k.dwExtraInfo, k.vkCode == VK_ESCAPE.0 as u32, down) {
            return LRESULT(1);
        }
    }
    // SAFETY: Forward the unmodified callback parameters.
    unsafe { CallNextHookEx(None, code, w, l) }
}

unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: WH_MOUSE_LL supplies this structure for HC_ACTION.
        let m = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        let own = if w.0 as u32 == WM_MOUSEMOVE {
            SIGNALS.movement(
                m.dwExtraInfo,
                Point {
                    x: m.pt.x,
                    y: m.pt.y,
                },
                m.time,
            )
        } else {
            m.dwExtraInfo == tag()
        };
        service::event(own, m.time);
        match w.0 as u32 {
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL => SIGNALS.button(m.dwExtraInfo),
            _ => {}
        }
    }
    // SAFETY: Forward everything, including the press that stopped us.
    unsafe { CallNextHookEx(None, code, w, l) }
}

struct Hook(HHOOK);
impl Drop for Hook {
    fn drop(&mut self) {
        ALIVE.store(false, SeqCst);
        // SAFETY: Each successful installation has one owner on this thread.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

fn install() -> Check<(Hook, Hook)> {
    let err = "cannot install stop hooks";
    // SAFETY: Both procedures live in the executable for the entire loop.
    unsafe {
        let module = Some(GetModuleHandleW(None).map_err(|_| err)?.into());
        let keys =
            Hook(SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0).map_err(|_| err)?);
        let mouse =
            Hook(SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0).map_err(|_| err)?);
        Ok((keys, mouse))
    }
}

fn pump(ready: mpsc::SyncSender<Check<()>>) {
    let _hooks = match install() {
        Ok(h) => h,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    ALIVE.store(true, SeqCst);
    if ready.send(Ok(())).is_err() {
        return;
    }
    let mut quitting = None;
    loop {
        // Low-level hooks are delivered as sent messages. Peek dispatches
        // them even if there are no posted messages in this thread's queue.
        let mut msg = MSG::default();
        // SAFETY: Writable local message, no application-owned windows here.
        unsafe {
            if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                DispatchMessageW(&msg);
            }
        }
        // Keep pumping until the swallowed Esc has its matching release.
        // No runner input can occur while the owner is joining this thread.
        // A disconnected device may never deliver the up event. Bound
        // teardown even when the stop happened during a panic or EOF.
        if QUIT.load(SeqCst)
            && (!SIGNALS.swallowing.load(SeqCst)
                || quitting
                    .get_or_insert_with(Instant::now)
                    .elapsed()
                    .as_secs()
                    >= 1)
        {
            break;
        }
        // SAFETY: No handles to borrow. Wake promptly on new input or shutdown.
        if unsafe { MsgWaitForMultipleObjectsEx(None, 10, QS_ALLINPUT, MWMO_INPUTAVAILABLE) }
            == WAIT_FAILED
        {
            break;
        }
    }
}

pub(super) struct Monitor(Option<JoinHandle<()>>);
impl Monitor {
    #[cfg(test)]
    pub fn start() -> Check<Self> {
        Self::start_for(None, None)
    }
    pub fn start_for(data: Option<Data>, control: Option<Arc<Control>>) -> Check<Self> {
        service::before_hooks();
        let mut bytes = [0u8; size_of::<u32>()];
        // SAFETY: The system provider fills exactly this stack buffer.
        unsafe { BCryptGenRandom(None, &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
            .ok()
            .map_err(|_| "cannot generate input tag")?;
        // Keep the tag within 31 bits. A wider one came back changed on mouse
        // clicks, so the plan mistook its own click for the user's.
        let tag = (u32::from_ne_bytes(bytes) & 0x7fff_ffff) as usize;
        if tag == 0 {
            return Err("invalid input tag");
        }
        SIGNALS.reset(tag, mouse::position()?);
        background(control.is_some());
        QUIT.store(false, SeqCst);
        let (tx, rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .spawn(move || pump(tx))
            .map_err(|_| "cannot start stop monitor")?;
        GUARD.with(|g| {
            *g.borrow_mut() = Some(Guard {
                data,
                control,
                last: Instant::now(),
            })
        });
        let monitor = Self(Some(thread));
        rx.recv().map_err(|_| "stop monitor failed")??;
        Ok(monitor)
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        let mut data = GUARD.with(|g| g.take()).and_then(|g| g.data);
        let mut persist = || {
            if SIGNALS.poll(false) == Err(ESC)
                && let Some(data) = data.take()
                && data.pause().is_err()
            {
                eprintln!("could not persist Esc pause; process paused");
            }
        };
        // Publish the pause before waiting for a matching key-up. Check
        // again after joining in case Esc arrived during teardown.
        persist();
        QUIT.store(true, SeqCst);
        if let Some(handle) = self.0.take() {
            let _ = handle.join();
        }
        persist();
    }
}

pub(super) fn check() -> Check<()> {
    if !ALIVE.load(SeqCst) {
        return Err("stop monitor unavailable");
    }
    // SAFETY: Read only the high bit. Never consume or inject a key here.
    let down = unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } < 0;
    if !down {
        SIGNALS.own_esc.store(false, SeqCst)
    }
    SIGNALS.poll(down)?;
    GUARD.with(|g| {
        let mut guard = g.borrow_mut();
        let guard = guard.as_mut().ok_or("missing stop guard")?;
        if let Some(c) = &guard.control {
            c.check()?
        }
        if guard.last.elapsed().as_millis() >= 40
            && let Some(data) = &guard.data
        {
            data.ready()?;
            guard.last = Instant::now();
        }
        Ok(())
    })
}

/// Lets the user move and click while the card asks. Esc still stops.
pub(super) struct Asking;
impl Asking {
    pub fn start() -> Self {
        SIGNALS.ask(true);
        Self
    }
}
impl Drop for Asking {
    fn drop(&mut self) {
        SIGNALS.ask(false)
    }
}

fn panel() -> Option<Arc<crate::mcp::display::Link>> {
    GUARD.with(|g| g.borrow().as_ref()?.control.as_ref()?.panel.get().cloned())
}
/// How long the blue pointer takes to a target, and rests there before the
/// click, when the user wants to be able to follow it.
const SLOW: (u32, u32) = (400, 200);
pub(super) fn slow_pointer(on: bool) {
    if let Some(link) = panel() {
        link.travel(if on { SLOW.0 } else { FAST })
    }
}
/// Waits until the pointer has arrived and people had a moment to see where.
/// Esc still stops here, and so does the user's input during foreground work.
pub(super) fn arrived() -> Check<std::time::Duration> {
    let start = Instant::now();
    if panel().is_some_and(|link| link.slow()) {
        let wait = std::time::Duration::from_millis(u64::from(SLOW.0 + SLOW.1));
        while start.elapsed() < wait {
            check()?;
            thread::sleep(std::time::Duration::from_millis(15));
        }
    }
    Ok(start.elapsed())
}
pub(super) fn glide(p: Point) {
    if let Some(link) = panel() {
        link.glide(p)
    }
}
pub(super) fn follow(p: Point) {
    if let Some(link) = panel() {
        link.follow(p)
    }
}
pub(super) fn aim(p: Point, label: crate::panel::Label) -> Check<()> {
    // The thread-local borrow must end before check runs inside aim.
    if let Some(link) = panel() {
        link.aim(p, label, check)?
    }
    Ok(())
}

pub(super) fn switches() -> u64 {
    SIGNALS.switches()
}
pub(super) fn activity() -> u64 {
    SIGNALS.activity()
}
pub(super) fn arm(before: u64) -> Check<()> {
    SIGNALS.arm(before)
}
pub(super) fn background(on: bool) {
    SIGNALS.background(on)
}
pub(super) fn sending_escape() {
    SIGNALS.own_esc.store(true, SeqCst)
}
pub(super) fn tag() -> usize {
    SIGNALS.tag.load(SeqCst)
}
pub(super) fn placed(point: Point) {
    SIGNALS.placed(point)
}
pub(super) fn moving(point: Point) {
    // SetCursorPos has no tag. Exempt one exact destination for 100 ms,
    // never an interval of arbitrary movement. Hits still require exact position.
    // SAFETY: System uptime uses the same wrapping clock as MSLLHOOKSTRUCT.
    SIGNALS.expect_move(point, unsafe { GetTickCount() });
}

#[cfg(test)]
pub(super) fn active() -> bool {
    ALIVE.load(SeqCst)
}
