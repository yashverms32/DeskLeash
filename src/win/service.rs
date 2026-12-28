use super::{guard::Client, initialize, plan, uia::Deadline};
use crate::{
    data::{Data, Settings},
    input::Check,
    mcp::{Backend, Control, Look},
};
pub(super) use plan::allowed_frame;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HWND,
    Globalization::{CSTR_EQUAL, CompareStringOrdinal},
    Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash},
    System::SystemInformation::{GetTickCount, GetTickCount64},
    UI::Input::KeyboardAndMouse::*,
};

pub(crate) fn same_name(left: &str, right: &str) -> bool {
    let a: Vec<_> = left.encode_utf16().collect();
    let b: Vec<_> = right.encode_utf16().collect();
    // SAFETY: Both UTF-16 slices are valid for this ordinal comparison.
    unsafe { CompareStringOrdinal(&a, &b, true) == CSTR_EQUAL }
}
pub(crate) fn digest(bytes: &[u8]) -> Check<String> {
    let mut output = [0u8; 32];
    // SAFETY: Windows 10 SHA-256 pseudo-handle, bounded input, exact digest size.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut output) }
        .ok()
        .map_err(|_| "SHA-256 unavailable")?;
    Ok(output.iter().map(|b| format!("{b:02x}")).collect())
}

// Preserve the last human tick across consecutive plans. Only discount an
// exact match with an event identified by the monitor's random tag.
static OWN: AtomicU64 = AtomicU64::new(u64::MAX);
static HUMAN: AtomicU64 = AtomicU64::new(0);
pub(super) fn event(own: bool, tick: u32) {
    if own {
        OWN.store(tick.into(), SeqCst)
    } else {
        HUMAN.store(tick.into(), SeqCst);
        OWN.store(u64::MAX, SeqCst)
    }
}
fn age() -> Check<u32> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: The API writes one initialized structure of the advertised size.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return Err("cannot check user input");
    }
    let last = if OWN.load(SeqCst) == u64::from(info.dwTime) {
        HUMAN.load(SeqCst) as u32
    } else {
        info.dwTime
    };
    // SAFETY: Both ticks use the wrapping millisecond uptime clock.
    let elapsed = unsafe { GetTickCount() }.wrapping_sub(last);
    Ok(if elapsed > i32::MAX as u32 {
        0
    } else {
        elapsed
    })
}
pub(super) fn before_hooks() {
    if let Ok(ms) = age() {
        // SAFETY: Same tick source as GetLastInputInfo.
        HUMAN.store(unsafe { GetTickCount() }.wrapping_sub(ms).into(), SeqCst)
    }
}
#[cfg(debug_assertions)]
pub(crate) fn fixture_window(raw: usize) -> Check<()> {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0;
    // SAFETY: Validate only the supplied fixture HWND and borrow a local PID.
    unsafe { GetWindowThreadProcessId(HWND(raw as *mut _), Some(&mut pid)) };
    let process = super::guard::Process::open(pid)?;
    let path = std::path::Path::new(&process.path);
    let debug = std::env::current_exe().map_err(|_| "cannot locate debug executable")?;
    // Cargo can place the integration binary in deps/ or in
    // build/deskleash/<hash>/out/. Both are under this profile.
    let profile = debug.parent().ok_or("missing debug directory")?;
    if !path.starts_with(profile)
        || !path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("live_mcp-"))
            .is_some_and(|hash| !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("expected a live_mcp test window");
    }
    Ok(())
}

pub(crate) fn console() -> bool {
    use windows::Win32::System::Console::*;
    let mut mode = CONSOLE_MODE::default();
    // SAFETY: Borrow stdin, and query only. Pipes cannot pass this check.
    unsafe {
        GetStdHandle(STD_INPUT_HANDLE)
            .and_then(|h| GetConsoleMode(h, &mut mode))
            .is_ok()
    }
}
pub(super) fn idle() -> Check<Option<u32>> {
    Ok((!held()).then_some(age()?))
}
fn held() -> bool {
    // SAFETY: Read only the high bit of each virtual key, including buttons.
    (1..=254).any(|key| unsafe { GetAsyncKeyState(key) } < 0)
}
pub(crate) fn active() -> bool {
    !age().is_ok_and(|ms| ms >= 2000) || held()
}

#[derive(Default)]
pub(crate) struct Worker {
    client: Option<Rc<Client>>,
    cache: Rc<RefCell<plan::Cache>>,
}
impl Worker {
    fn client(&mut self) -> Check<Rc<Client>> {
        if let Some(client) = &self.client {
            return Ok(client.clone());
        }
        initialize().map_err(|_| "DPI awareness unavailable")?;
        let client = Client::start(Deadline(Instant::now() + Duration::from_secs(10)))?;
        self.client = Some(client.clone());
        Ok(client)
    }
}
impl Backend for Worker {
    type Ready = plan::Prepared;
    fn activity(&self) -> u64 {
        super::stop::activity()
    }
    fn arm(&self, before: u64) -> Check<()> {
        super::stop::arm(before)
    }
    fn monitored(&self) -> Check<()> {
        super::stop::check()
    }
    fn prepare(
        &mut self,
        p: &crate::plan::Plan,
        data: &Data,
        control: Arc<Control>,
    ) -> Check<Self::Ready> {
        let client = self.client()?;
        let required = data.fixture.map(|h| HWND(h as *mut _));
        plan::prepare(
            p,
            required,
            Some(data),
            Some(control),
            Some(client),
            Some(self.cache.clone()),
        )
    }
    fn first(ready: &mut Self::Ready, p: &crate::plan::Plan) -> Check<bool> {
        ready.first(p)
    }
    fn panel(data: &Data) -> Option<crate::mcp::display::Supervisor> {
        crate::mcp::display::Supervisor::new(data)
    }
    fn warm(&mut self) {
        if self.client().is_ok() {
            self.cache.borrow_mut().warm()
        }
    }
    fn now(&self) -> u64 {
        // SAFETY: No parameters, monotonic system clock.
        unsafe { GetTickCount64() }
    }
    fn idle(&self) -> Check<Option<u32>> {
        idle()
    }
    fn look(&mut self, l: Look, settings: &Settings) -> Check<serde_json::Value> {
        // Other stdio processes use the same slot. Never start a UIA
        // capture over a plan or a second capture in this desktop session.
        let _slot = super::Slot::take().map_err(|_| "busy")?;
        let result = plan::observe(self.client()?, l, settings);
        if result.is_err() {
            self.client = None
        }
        result
    }
    fn run(
        &mut self,
        p: &crate::plan::Plan,
        data: &Data,
        _: Arc<Control>,
        ready: Self::Ready,
    ) -> Check<crate::plan::Report> {
        let result = ready.run(p, Some(data));
        if !result.as_ref().is_ok_and(|r| r.status == "done") {
            self.client = None
        }
        result
    }
}
