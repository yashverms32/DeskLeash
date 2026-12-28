use super::{
    initialize, keyboard, mouse, plan, stop,
    uia::{self, Com, Deadline},
    vault, window,
};
use crate::input::confirm::{Edit, Source, Trim};
use crate::input::typing::{Kind, Layout, Verification, accepts_text};
use crate::input::{
    self, Action, Backend, Check, Description, Event, Point, Report, Request, Target,
};
use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, WAIT_TIMEOUT},
        Globalization::{CSTR_EQUAL, CompareStringOrdinal},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
        },
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::PWSTR,
};

pub(super) const HOST: &str = "ApplicationFrameHost.exe";
const FOCUS: &str = "could not confirm keyboard focus";
pub(super) type Element = IUIAutomationElement;

// An open handle keeps the process identity pinned even if its window closes.
pub(super) struct Process {
    pub pid: u32,
    handle: HANDLE,
    pub path: String,
    pub created: u64,
    name: Vec<u16>,
}

impl Drop for Process {
    fn drop(&mut self) {
        // SAFETY: This object uniquely owns the OpenProcess handle.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

impl Process {
    pub fn open(pid: u32) -> Check<Self> {
        // SAFETY: Request read and synchronization rights only.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
        }
        .map_err(|_| "cannot pin process")?;
        let mut process = Self {
            pid,
            handle,
            path: String::new(),
            created: 0,
            name: vec![],
        };
        let mut born = Default::default();
        // SAFETY: The process handle has query rights. Each output is separate.
        unsafe {
            windows::Win32::System::Threading::GetProcessTimes(
                handle,
                &mut born,
                &mut Default::default(),
                &mut Default::default(),
                &mut Default::default(),
            )
        }
        .map_err(|_| "cannot verify process creation")?;
        process.created = (u64::from(born.dwHighDateTime) << 32) | u64::from(born.dwLowDateTime);
        let mut path = vec![0u16; 32768];
        let mut len = path.len() as u32;
        // SAFETY: len describes the entire writable buffer in UTF-16 units.
        unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut len,
            )
        }
        .map_err(|_| "cannot resolve executable")?;
        process.path =
            String::from_utf16(&path[..len as usize]).map_err(|_| "invalid executable path")?;
        process.name = path[..len as usize]
            .rsplit(|u| *u == b'\\' as u16)
            .next()
            .ok_or("empty path")?
            .to_vec();
        Ok(process)
    }
    pub fn matches(&self, app: &str) -> bool {
        let expected: Vec<_> = app.encode_utf16().collect();
        // SAFETY: Both buffers live for the comparison, with explicit lengths.
        unsafe { CompareStringOrdinal(&self.name, &expected, true) == CSTR_EQUAL }
    }
    pub fn same(&self, other: &Self) -> bool {
        self.running()
            && self.pid == other.pid
            && self.created == other.created
            && self.path == other.path
    }
    pub fn verify(&self) -> Check<()> {
        if self.same(&Self::open(self.pid)?) {
            Ok(())
        } else {
            Err("process identity changed")
        }
    }
    pub fn running(&self) -> bool {
        // SAFETY: The handle has synchronization rights. Zero never blocks.
        unsafe { WaitForSingleObject(self.handle, 0) == WAIT_TIMEOUT }
    }
}

#[derive(Clone)]
pub(super) struct Pin {
    pub hwnd: HWND,
    pub frame: Rc<Process>,
    pub hosted: bool,
    pub content: Option<Rc<Process>>,
    pub host_child: Option<HWND>,
    pub root: Element,
}

impl Pin {
    pub fn new(hwnd: HWND, frame: Process, automation: &IUIAutomation) -> Check<Self> {
        vault::check(hwnd, &frame.path)?;
        // SAFETY: UIA validates the HWND. The process is checked again before use.
        let root = unsafe { automation.ElementFromHandle(hwnd) }
            .map_err(|_| "foreground UIA root unavailable")?;
        Ok(Self {
            hwnd,
            hosted: frame.matches(HOST),
            frame: Rc::new(frame),
            content: None,
            host_child: None,
            root,
        })
    }
    pub fn alive(&self) -> Check<()> {
        if !self.frame.running() || self.content.as_ref().is_some_and(|p| !p.running()) {
            return Err("target process exited");
        }
        Ok(())
    }
}

pub(super) struct Client {
    pub automation: IUIAutomation,
    _com: Com,
}
impl Client {
    pub fn start(deadline: Deadline) -> Check<Rc<Self>> {
        let com = Com::start().map_err(|_| "COM initialization failed")?;
        let automation =
            uia::create_automation(deadline).map_err(|_| "UIA initialization failed")?;
        Ok(Rc::new(Self {
            automation,
            _com: com,
        }))
    }
}

// Only the list of properties is reusable. GetFocusedElementBuildCache
// fetches a fresh snapshot on every call, including each side of a read.
fn focus_request(automation: &IUIAutomation) -> Option<IUIAutomationCacheRequest> {
    // SAFETY: These are metadata only, never value or text properties.
    unsafe {
        let request = automation.CreateCacheRequest().ok()?;
        for id in [
            UIA_IsPasswordPropertyId,
            UIA_IsEnabledPropertyId,
            UIA_NativeWindowHandlePropertyId,
            UIA_ProcessIdPropertyId,
        ] {
            request.AddProperty(id).ok()?;
        }
        Some(request)
    }
}

// A second top-level target never replaces the foreground guard.
pub(super) struct Session {
    // Passive sessions can read a pinned background window, never perform input.
    pub passive: bool,
    pub(super) read_cancel: Option<Arc<AtomicBool>>,
    read_monitored: bool,
    pub pin: Pin,
    pub anchor: Option<Pin>,
    pub plan: Option<plan::Context>,
    pub app: String,
    pub automation: IUIAutomation,
    pub deadline: Deadline,
    typing_end: Option<Instant>,
    pub focused: Option<Element>,
    pub focus_hwnd: Option<HWND>,
    pub mouse: mouse::State,
    focus_cache: Option<IUIAutomationCacheRequest>,
    changed_focus: bool,
    clock: Instant,
    // Fields drop in declaration order. Release all UIA interfaces first.
    _client: Rc<Client>,
}

impl std::ops::Deref for Session {
    type Target = Pin;
    fn deref(&self) -> &Pin {
        &self.pin
    }
}

pub fn perform(req: &Request) -> Report {
    perform_for(req, None)
}

// Live tests additionally restrict execution to one exact fixture HWND.
pub(super) fn perform_for(req: &Request, required: Option<HWND>) -> Report {
    let start = Instant::now();
    let mut report = Report::new(req);
    let result = (|| {
        if required.is_none() {
            let data = crate::data::Data::local()?;
            data.ready()?;
            data.settings()?.allow(&req.app)?;
        }
        Session::new(req, start, required)
    })()
    .and_then(|mut session| {
        let result = input::execute(&mut session, req, &mut report);
        // Never disclose a hosted frame's candidates unless its app was proven.
        if session.hosted && session.content.is_none() {
            report.target = None;
            report.candidates.clear();
        }
        result
    });
    if let Err(reason) = result {
        report.fail(reason);
    }
    report.elapsed_ms = start.elapsed().as_millis();
    report
}

impl Session {
    fn new(req: &Request, start: Instant, required: Option<HWND>) -> Check<Self> {
        initialize().map_err(|_| "physical pixel DPI awareness unavailable")?;
        if req.app.eq_ignore_ascii_case(HOST) {
            return Err("specify the hosted app, not ApplicationFrameHost.exe");
        }
        let (hwnd, pid) = window::foreground_identity().map_err(|_| "no foreground window")?;
        if required.is_some_and(|h| h != hwnd) {
            return Err("test window lost foreground");
        }
        if keyboard::busy(&[]) {
            return Err("user holds a modifier or mouse button");
        }
        let frame = Process::open(pid)?;
        let hosted = frame.matches(HOST);
        if !hosted && !frame.matches(&req.app) {
            return Err("foreground process does not match --app");
        }
        let deadline = Deadline(start + Duration::from_secs(10));
        let client = Client::start(deadline)?;
        let pin = Pin::new(hwnd, frame, &client.automation)?;
        let typing_end =
            matches!(req.action, Action::Type(..)).then_some(start + Duration::from_secs(60));
        Self::bind(pin, &req.app, client, deadline, typing_end, None, false)
    }

    pub fn bind(
        pin: Pin,
        app: &str,
        client: Rc<Client>,
        deadline: Deadline,
        typing_end: Option<Instant>,
        plan: Option<plan::Context>,
        passive: bool,
    ) -> Check<Self> {
        let session = Self {
            passive,
            read_cancel: None,
            read_monitored: false,
            pin,
            anchor: None,
            plan,
            app: app.to_owned(),
            automation: client.automation.clone(),
            typing_end,
            deadline,
            focused: None,
            focus_hwnd: None,
            mouse: Default::default(),
            focus_cache: typing_end.and_then(|_| focus_request(&client.automation)),
            changed_focus: false,
            clock: Instant::now(),
            _client: client,
        };
        session.check()?;
        Ok(session)
    }

    pub(super) fn read_pin(&self, pin: Pin) -> Check<Self> {
        self.time()?;
        let mut session = Self::bind(
            pin,
            &self.app,
            self._client.clone(),
            self.deadline,
            None,
            None,
            true,
        )?;
        session.read_cancel.clone_from(&self.read_cancel);
        session.read_monitored = self.read_monitored || self.plan.is_some();
        session.check()?;
        Ok(session)
    }

    /// Lets people see where the pointer is before anything happens there.
    /// Watching is not work, so it does not count against the time limits.
    pub(super) fn let_people_see(&mut self) -> Check<()> {
        let watched = stop::arrived()?;
        self.deadline.0 += watched;
        if let Some(ctx) = &mut self.plan {
            ctx.end += watched;
            ctx.watched += watched;
        }
        self.time()
    }

    pub fn time(&self) -> Check<()> {
        if self.read_monitored {
            stop::check()?;
        }
        if self
            .read_cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Err("cancelled");
        }
        if let Some(ctx) = &self.plan {
            stop::check()?;
            if Instant::now() >= ctx.end {
                return Err(crate::plan::TIMEOUT);
            }
        }
        if self.deadline.expired() {
            Err("input deadline exceeded")
        } else {
            Ok(())
        }
    }

    pub fn hosted_frame(&self) -> bool {
        self.hosted
    }

    pub fn in_background(&self) -> bool {
        self.plan.as_ref().is_some_and(|c| c.background)
    }
    pub fn gui(&self) -> Check<GUITHREADINFO> {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let thread = if self.in_background() {
            // SAFETY: Never substitute the user's foreground queue for a missing app thread.
            let id = unsafe { GetWindowThreadProcessId(self.hwnd, None) };
            if id == 0 {
                return Err(FOCUS);
            }
            id
        } else {
            0
        };
        // SAFETY: cbSize matches the output, zero selects the foreground thread.
        unsafe { GetGUIThreadInfo(thread, &mut info) }.map_err(|_| FOCUS)?;
        if let Some(ctx) = &self.plan {
            ctx.gui(self, &info)?;
            return Ok(info);
        }
        if info.hwndActive != self.hwnd
            || !info.hwndCapture.0.is_null()
            || !info.hwndMenuOwner.0.is_null()
            || !info.hwndMoveSize.0.is_null()
        {
            return Err("foreground changed or menu, drag or mouse capture active");
        }
        Ok(info)
    }

    fn native_pid(&self, window: HWND) -> Check<u32> {
        let mut pid = 0;
        // SAFETY: These queries validate both handles and write to a local PID.
        unsafe {
            if window.0.is_null()
                || GetAncestor(window, GA_ROOT) != self.hwnd
                || GetWindowThreadProcessId(window, Some(&mut pid)) == 0
            {
                return Err("window outside pinned frame");
            }
            if self.hosted && !IsChild(self.hwnd, window).as_bool() {
                return Err("unresolved hosted window");
            }
        }
        Ok(pid)
    }

    pub fn native(&mut self, window: HWND) -> Check<()> {
        let pid = self.native_pid(window)?;
        if !self.hosted {
            if pid != self.frame.pid {
                return Err("foreign process inside foreground window");
            }
        } else if let Some(content) = &self.content {
            if pid != content.pid || !content.running() {
                return Err("hosted process changed");
            }
        } else {
            let content = Process::open(pid)?;
            if pid == self.frame.pid || !content.matches(&self.app) {
                return Err("hosted process does not match --app");
            }
            vault::check(self.hwnd, &content.path)?;
            self.pin.content = Some(Rc::new(content));
        }
        Ok(())
    }

    pub fn same(&self, a: &Element, b: &Element) -> Check<bool> {
        self.time()?;
        // SAFETY: Both elements belong to this UIA session.
        unsafe { self.automation.CompareElements(a, b) }
            .map(|v| v.as_bool())
            .map_err(|_| "element identity unavailable")
    }

    // Virtual controls can have no HWND. Follow the raw tree to the exact
    // ancestor instead of trusting a name, a PID, or a focus flag.
    pub fn under(&self, node: &Element, ancestor: &Element) -> Check<()> {
        // SAFETY: All objects are used on the initializing MTA thread.
        let walker =
            unsafe { self.automation.RawViewWalker() }.map_err(|_| "UIA ancestry unavailable")?;
        let mut current = node.clone();
        for _ in 0..128 {
            if self.plan.as_ref().is_some_and(|ctx| ctx.typing) {
                self.time()?;
                // SAFETY: A custom menu can expose UIA focus without setting
                // the native menu flags. Inspect each ancestor on this walk.
                let role = unsafe { current.CurrentControlType() }.map_err(|_| FOCUS)?;
                if plan::menu_role(role) {
                    return Err("cannot type while a menu is active");
                }
            }
            if self.same(&current, ancestor)? {
                return Ok(());
            }
            // SAFETY: The walker and element are live. Missing parents fail closed.
            current = unsafe { walker.GetParentElement(&current) }
                .map_err(|_| "element outside target")?;
        }
        Err("UIA ancestry limit")
    }

    fn current_focus(&self) -> Check<Element> {
        if self.in_background() {
            let h = self.gui()?.hwndFocus;
            if h.0.is_null() || h == self.hwnd {
                return Err(FOCUS);
            }
            self.native_pid(h)?;
            // SAFETY: Resolve the exact native focus in the pinned thread, never a global sibling.
            unsafe { self.automation.ElementFromHandle(h) }.map_err(|_| FOCUS)
        } else {
            // SAFETY: Live UIA client.
            unsafe { self.automation.GetFocusedElement() }.map_err(|_| FOCUS)
        }
    }
    pub fn confirm_focus(&self) -> Check<&Element> {
        let expected = self.focused.as_ref().ok_or(FOCUS)?;
        // SAFETY: Getter on the live UIA client.
        let now = self.current_focus()?;
        if !self.same(expected, &now)? {
            return Err("focused element changed");
        }
        Ok(expected)
    }

    pub fn sleep_checked(&self, duration: Duration) -> Check<()> {
        let end = Instant::now() + duration;
        loop {
            self.time()?;
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(());
            }
            std::thread::sleep(remaining.min(Duration::from_millis(12)));
        }
    }

    pub fn focused_password(&self) -> Check<Option<bool>> {
        if self.in_background() {
            let e = self.confirm_focus()?;
            self.check_element(e)?;
            mouse::usable(e)?;
            return Ok(uia::current_password(e));
        }
        let Some(request) = &self.focus_cache else {
            return Ok(uia::current_password(self.confirm_focus()?));
        };
        self.time()?;
        // SAFETY: The cached properties are from this call, on the session's
        // COM thread. cached_password disables UIA's default false.
        unsafe {
            let current = self
                .automation
                .GetFocusedElementBuildCache(request)
                .map_err(|_| FOCUS)?;
            if !self.same(self.focused.as_ref().ok_or(FOCUS)?, &current)? {
                return Err("focused element changed");
            }
            let native = current.CachedNativeWindowHandle().map_err(|_| FOCUS)?;
            if !native.0.is_null() && self.focus_hwnd != Some(native) {
                return Err("native focus mismatch");
            }
            if !current.CachedIsEnabled().is_ok_and(|v| v.as_bool()) {
                return Err("focused control disabled");
            }
            if let Some(content) = &self.content
                && current.CachedProcessId().map_err(|_| FOCUS)? as u32 != content.pid
            {
                return Err("hosted UIA focus mismatch");
            }
            Ok(uia::cached_password(&current))
        }
    }

    pub(super) fn acquire(&mut self, renew: bool, protect: bool) -> Check<Option<bool>> {
        // The native HWND and pinned process are checked by ready() on
        // both sides. Rewalk ancestry on every new pin, including Enter/Tab.
        if !renew && protect && self.focus_cache.is_some() {
            keyboard::check_ime(self.focused.as_ref().ok_or(FOCUS)?)?;
            return self.focused_password();
        }
        let hwnd = self.gui()?.hwndFocus;
        self.native(hwnd)?;
        // SAFETY: UIA client and returned element stay inside this session.
        let current = self.current_focus()?;
        if (!renew || (self.in_background() && self.focused.is_some()))
            && !self.same(self.focused.as_ref().ok_or(FOCUS)?, &current)?
        {
            return Err("focused element changed");
        }
        if self.in_background() {
            self.check_element(&current)?;
        }
        if renew {
            self.changed_focus = self
                .focused
                .as_ref()
                .is_some_and(|old| self.same(old, &current) != Ok(true));
        }
        self.under(&current, &self.root)?;
        // SAFETY: Current property getters on the focused element.
        unsafe {
            let native = current.CurrentNativeWindowHandle().map_err(|_| FOCUS)?;
            if !native.0.is_null() && native != hwnd {
                return Err("native focus mismatch");
            }
            if !current.CurrentIsEnabled().is_ok_and(|v| v.as_bool()) {
                return Err("focused control disabled");
            }
            if let Some(content) = &self.content
                && current.CurrentProcessId().map_err(|_| FOCUS)? as u32 != content.pid
            {
                return Err("hosted UIA focus mismatch");
            }
        }
        self.focus_hwnd = Some(hwnd);
        keyboard::check_ime(&current)?;
        self.focused = Some(current);
        let focused = self.confirm_focus()?;
        let password = if protect {
            uia::current_password(focused)
        } else {
            None
        };
        // A slow provider may have answered for a virtual control whose
        // sibling now receives input through the same native HWND.
        self.confirm_focus()?;
        Ok(password)
    }
}

impl Backend for Session {
    fn phase(&mut self, phase: input::Phase) {
        if let Some(ctx) = &mut self.plan {
            ctx.phase(phase)
        }
    }
    fn menu_navigation(
        &self,
        keys: &[windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY],
    ) -> Check<bool> {
        self.plan
            .as_ref()
            .map_or(Ok(false), |ctx| ctx.navigation(self, keys))
    }
    fn background(&self) -> bool {
        self.in_background()
    }
    fn busy(&self, events: &[Event]) -> bool {
        !self.in_background() && keyboard::busy(events)
    }
    fn check(&self) -> Check<()> {
        self.time()?;
        if self.passive {
            return plan::validate_read(&self.pin);
        }
        if self.in_background() {
            self.check_background()?;
            if let Some(hwnd) = self.focus_hwnd
                && (self.gui()?.hwndFocus != hwnd
                    || self.native_pid(hwnd)? != self.content.as_ref().unwrap_or(&self.frame).pid)
            {
                return Err("background focus changed");
            }
            return self.time();
        }
        let info = self.gui()?;
        let expected_pid = self.content.as_ref().unwrap_or(&self.frame).pid;
        if let Some(hwnd) = self.focus_hwnd
            && (hwnd != info.hwndFocus || self.native_pid(hwnd)? != expected_pid)
        {
            return Err("native keyboard focus or process changed");
        }
        self.mouse.check()?;
        if let Some(hwnd) = self.mouse.window()
            && self.native_pid(hwnd)? != expected_pid
        {
            return Err("pointer target process changed");
        }
        self.pin.alive()?;
        let foreground = self.anchor.as_ref().unwrap_or(&self.pin);
        // A browser can switch to a password manager page in the middle of a step.
        if vault::titled(self.pin.hwnd) || vault::titled(foreground.hwnd) {
            return Err(vault::PRIVATE);
        }
        if self.plan.is_some() {
            if self.anchor.is_some() {
                plan::validate_window(foreground)?;
            }
            plan::validate_window(&self.pin)?;
        }
        window::check_foreground(foreground.hwnd, foreground.frame.pid)
            .map_err(|_| "foreground window or PID changed")
    }
    fn focus(&mut self, renew: bool, protect: bool) -> Check<Option<bool>> {
        let state = self.acquire(renew, protect)?;
        if renew && let Some(focused) = &self.focused {
            self.approve_focus(focused)?
        }
        // SAFETY: Only read bounds of the just-confirmed focus element.
        if renew
            && self.plan.as_ref().is_some_and(|ctx| ctx.typing)
            && let Some(e) = &self.focused
            && let Ok(rect) = unsafe { e.CurrentBoundingRectangle() }
            && rect.left < rect.right
            && rect.top < rect.bottom
        {
            stop::follow(crate::input::Point {
                x: rect.left,
                y: rect.bottom.saturating_sub(1),
            });
        }
        self.time()?;
        if let Some(end) = self.typing_end.take() {
            self.deadline = Deadline(end);
        }
        Ok(state)
    }
    fn describe_focus(&self) -> Description {
        // A field's Name sometimes mirrors its contents. Use its stable ID instead.
        let Some(control) = &self.focused else {
            return Description::default();
        };
        // SAFETY: Metadata getters on the element acquired by focus().
        let (role, id) = unsafe { (control.CurrentControlType(), control.CurrentAutomationId()) };
        Description::new(
            role.map(uia::role_name).unwrap_or_default(),
            "",
            &String::from_utf16_lossy(&id.unwrap_or_default()),
            None,
        )
    }
    fn checked_text_role(&self) -> Check<String> {
        // Called only on a new pin (including re-acquisition after Enter
        // or Tab). Every other batch proves focus still has that identity.
        let e = self.focused.as_ref().ok_or(FOCUS)?;
        let offers = |id| -> Check<bool> {
            self.time()?;
            // SAFETY: Both callers query boolean UIA pattern properties.
            let property = unsafe { e.GetCurrentPropertyValue(id) }
                .map_err(|_| "cannot determine text capabilities")?;
            bool::try_from(&property).map_err(|_| "unknown text capabilities")
        };
        let read_only = if offers(UIA_IsValuePatternAvailablePropertyId)? {
            // SAFETY: ValuePattern was advertised. Do not read the value.
            let read_only = unsafe {
                e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|pattern| pattern.CurrentIsReadOnly())
            }
            .map_err(|_| "cannot determine whether text control is read-only")?;
            Some(read_only.as_bool())
        } else {
            None
        };
        // SAFETY: Read only the type of the currently pinned control.
        let role = unsafe { e.CurrentControlType() }.ok();
        let standard = role.is_some_and(|role| {
            [
                UIA_EditControlTypeId,
                UIA_DocumentControlTypeId,
                UIA_ComboBoxControlTypeId,
            ]
            .contains(&role)
        });
        let text_pattern =
            read_only.is_none() && !standard && offers(UIA_IsTextPatternAvailablePropertyId)?;
        accepts_text(standard, read_only, text_pattern)?;
        Ok(role.map(uia::role_name).unwrap_or_default())
    }
    fn layout(&self) -> Check<impl Layout> {
        keyboard::FocusLayout::current(self)
    }
    fn settle(&mut self, kind: Kind) -> Check<()> {
        let ms = match kind {
            Kind::Keys => 24,
            Kind::Packet => 30,
            Kind::Navigation => {
                self.focus_hwnd = None;
                100
            }
        };
        self.sleep_checked(Duration::from_millis(ms))
    }
    fn baseline(&mut self) -> Option<Edit> {
        self.edit_baseline()
    }
    fn changed_focus(&self) -> bool {
        self.changed_focus
    }
    fn now_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }
    fn wait_ms(&mut self, ms: u64) -> Check<()> {
        self.sleep_checked(Duration::from_millis(ms))
    }
    fn read_piece(&mut self, source: Source, trim: Trim) -> Option<String> {
        self.snapshot(source, trim)
    }
    fn verify(&mut self, source: Source, wanted: &str, multiline: bool) -> Check<Verification> {
        self.verify_text(source, wanted, multiline)
    }
    fn empty_value(&self) -> Check<bool> {
        self.value_empty()
    }
    fn set_value(&mut self, text: &str) -> Check<bool> {
        self.write_value(text)
    }
    fn selection_collapsed(&self) -> bool {
        self.collapsed_selection().is_some()
    }
    fn select_end(&mut self) -> bool {
        self.select_document_end().is_some()
    }
    fn caret_at_end(&self) -> bool {
        self.end_selected() == Some(true)
    }
    fn resolve(&mut self, target: &Target, r: &mut Report) -> Check<Point> {
        self.resolve_point(target, r)
    }
    fn hit(&mut self, p: Point, r: &mut Report) -> Check<()> {
        self.check_hit(p, r)
    }
    fn move_to(&mut self, p: Point) -> Check<()> {
        self.place(p)
    }
    fn position(&self) -> Check<Point> {
        mouse::position()
    }
    fn routing(&mut self) -> Check<()> {
        self.check_routing()
    }
    fn drag_aim(&mut self, corners: &[Point]) -> Check<()> {
        if let Some(ctx) = &self.plan {
            for &point in &corners[1..] {
                self.time()?;
                stop::aim(point, ctx.label)?;
            }
        }
        Ok(())
    }
    fn drag_preflight(&mut self, samples: &[Point]) -> Check<()> {
        self.check_drag_path(samples)
    }
    fn drag_move(&mut self, previous: Point, next: Point) -> Check<()> {
        self.drag_sample(previous, next)
    }
}
