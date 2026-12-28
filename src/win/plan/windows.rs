use super::*;
use crate::win::vault;
use ::windows::{
    Win32::{Foundation::LPARAM, Graphics::Dwm::*},
    core::BOOL,
};

const INCOMPLETE: &str = "target search incomplete";

pub(super) fn pid(hwnd: HWND) -> Check<u32> {
    let mut pid = 0;
    // SAFETY: Windows validates the handle and writes a local PID.
    if unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) } == 0 {
        Err(INCOMPLETE)
    } else {
        Ok(pid)
    }
}

pub(in crate::win) fn class(hwnd: HWND) -> String {
    let mut name = [0; 256];
    // SAFETY: The binding provides the writable slice length.
    let n = unsafe { GetClassNameW(hwnd, &mut name) };
    input::clean(&String::from_utf16_lossy(&name[..n as usize]))
}

pub(in crate::win) fn root(hwnd: HWND) -> HWND {
    // SAFETY: Read-only handle query.
    unsafe { GetAncestor(hwnd, GA_ROOT) }
}

pub(super) fn visible(hwnd: HWND) -> Check<bool> {
    // SAFETY: A disabled window is still visible in screenshots.
    Ok(shown(hwnd, false)? && unsafe { IsWindowEnabled(hwnd) }.as_bool())
}

pub(super) fn shown(hwnd: HWND, minimized: bool) -> Check<bool> {
    let mut cloaked = 0u32;
    // SAFETY: Read-only queries. DWM writes one DWORD into a local.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || (!minimized && IsIconic(hwnd).as_bool()) {
            return Ok(false);
        }
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast(),
            size_of::<u32>() as u32,
        )
        .map_err(|_| INCOMPLETE)?;
    }
    Ok(cloaked == 0)
}

pub(in crate::win) fn validate_window(pin: &Pin) -> Check<()> {
    if root(pin.hwnd) != pin.hwnd || pid(pin.hwnd)? != pin.frame.pid || !visible(pin.hwnd)? {
        return Err("target window changed or unavailable");
    }
    if let Some((child, process)) = pin.host_child.zip(pin.content.as_ref())
        && (root(child) != pin.hwnd || pid(child)? != process.pid)
    {
        return Err("hosted content changed");
    }
    pin.alive()
}

pub(super) fn describe(hwnd: HWND, tier: u8) -> Window {
    // A document's first line can become the title. Use HWND to distinguish
    // identical classes without exposing any part of the caption.
    Window {
        hwnd: hwnd.0 as usize,
        title: "[redacted]",
        class: class(hwnd),
        tier,
    }
}

pub(in crate::win) fn validate_read(pin: &Pin) -> Check<()> {
    if root(pin.hwnd) != pin.hwnd || pid(pin.hwnd)? != pin.frame.pid || !shown(pin.hwnd, true)? {
        return Err("window changed or unavailable");
    }
    pin.alive()?;
    vault::check(pin.hwnd, &pin.frame.path)
}

struct List {
    guarded: bool,
    handles: Vec<HWND>,
    end: Instant,
    incomplete: bool,
}

/// Window class of the list that a classic drop-down opens.
pub(super) const COMBO_LIST: &str = "ComboLBox";

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchScope {
    Plan,
    Set,
    OpenList,
}

unsafe extern "system" fn collect(hwnd: HWND, param: LPARAM) -> BOOL {
    // SAFETY: EnumWindows and EnumChildWindows synchronously borrow our List.
    let list = unsafe { &mut *(param.0 as *mut List) };
    if (list.guarded && stop::check().is_err())
        || Instant::now() >= list.end
        || list.handles.len() >= 5000
    {
        list.incomplete = true;
        return BOOL(0);
    }
    list.handles.push(hwnd);
    BOOL(1)
}

pub(super) fn enumerate(parent: Option<HWND>, end: Instant) -> Check<Vec<HWND>> {
    handles(parent, end, true)
}
pub(super) fn handles(parent: Option<HWND>, end: Instant, guarded: bool) -> Check<Vec<HWND>> {
    let mut list = List {
        guarded,
        handles: Vec::new(),
        end,
        incomplete: false,
    };
    let param = LPARAM((&mut list as *mut List) as isize);
    // SAFETY: List lives until enumeration returns. No asynchronous callbacks.
    unsafe {
        if parent.is_some() {
            let _ = EnumChildWindows(parent, Some(collect), param);
        } else {
            EnumWindows(Some(collect), param).map_err(|_| INCOMPLETE)?
        }
    }
    if list.incomplete {
        Err(INCOMPLETE)
    } else {
        Ok(list.handles)
    }
}

pub(super) fn pin_window(
    hwnd: HWND,
    app: &str,
    client: &IUIAutomation,
    end: Instant,
) -> Check<Option<Pin>> {
    let pin = match_window(hwnd, app, client, end)?;
    if let Some(p) = &pin {
        validate_window(p)?
    }
    Ok(pin)
}

pub(super) fn match_window(
    hwnd: HWND,
    app: &str,
    client: &IUIAutomation,
    end: Instant,
) -> Check<Option<Pin>> {
    let frame = Process::open(pid(hwnd)?)?;
    let mut content = None;
    let mut child = None;
    if frame.matches(HOST) {
        for h in enumerate(Some(hwnd), end)? {
            stop::check()?;
            if Instant::now() >= end {
                return Err(INCOMPLETE);
            }
            // SAFETY: The HWND came from this frame's child enumeration.
            if !unsafe { IsWindowVisible(h) }.as_bool() {
                continue;
            }
            let id = pid(h)?;
            if id == frame.pid {
                continue;
            }
            let p = Process::open(id)?;
            if !p.matches(app) {
                continue;
            }
            if content
                .as_ref()
                .is_some_and(|old: &Rc<Process>| old.pid != id)
            {
                return Err("ambiguous hosted content");
            }
            content = Some(Rc::new(p));
            child = Some(h);
        }
        if content.is_none() {
            return Ok(None);
        }
    } else if !frame.matches(app) {
        return Ok(None);
    }
    let mut pin = Pin::new(hwnd, frame, client)?;
    if let Some(p) = &content {
        vault::check(hwnd, &p.path)?
    }
    pin.content = content;
    pin.host_child = child;
    Ok(Some(pin))
}

pub(super) fn owned(hwnd: HWND, foreground: HWND) -> Check<bool> {
    owned_by(hwnd, foreground, stop::check)
}

pub(super) fn owned_by(mut hwnd: HWND, owner: HWND, check: impl Fn() -> Check<()>) -> Check<bool> {
    for _ in 0..64 {
        check()?;
        if hwnd == owner {
            return Ok(true);
        }
        // SAFETY: GW_OWNER is a read-only walk, bounded against stale cycles.
        let Ok(next) = (unsafe { GetWindow(hwnd, GW_OWNER) }) else {
            return Ok(false);
        };
        hwnd = next;
    }
    Err(INCOMPLETE)
}

/// The window that owns this toolbar, drop-down or dialog, or the window itself.
pub(super) fn main_window(hwnd: HWND) -> Check<HWND> {
    let id = pid(hwnd)?;
    plan::side::main_of(
        hwnd,
        // SAFETY: Read-only owner query. A stale handle has no owner.
        |h| unsafe { GetWindow(h, GW_OWNER) }.ok(),
        |h| {
            if pid(h) != Ok(id) {
                return None;
            }
            let mut r = RECT::default();
            // SAFETY: Read-only queries with a local output.
            let sized = unsafe {
                IsIconic(h).as_bool()
                    || GetWindowRect(h, &mut r).is_ok() && r.left < r.right && r.top < r.bottom
            };
            Some(sized && shown(h, true).unwrap_or(false))
        },
    )
    .ok_or(INCOMPLETE)
}

pub(super) fn enabled(hwnd: HWND) -> bool {
    // SAFETY: Read-only query.
    unsafe { IsWindowEnabled(hwnd) }.as_bool()
}

fn belongs(hwnd: HWND, pin: &Pin) -> Check<bool> {
    let id = pid(hwnd)?;
    Ok(id == pin.frame.pid || pin.content.as_ref().is_some_and(|p| p.pid == id))
}

fn menu(info: &GUITHREADINFO) -> bool {
    let flags = GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE;
    (info.flags & flags).0 != 0 || !info.hwndMenuOwner.0.is_null()
}

impl Context {
    // Chrome and WinUI can expose a menu only through UIA, with keyboard
    // focus on a virtual menu item and a separate popup HWND. Keep both the
    // focus identity and the popup's process alive through the final check.
    fn custom_menu(&self, s: &Session) -> Check<bool> {
        let fg = s.anchor.as_ref().unwrap_or(&s.pin);
        s.time()?;
        // SAFETY: Focus is read on our live UIA thread.
        let focus =
            unsafe { s.automation.GetFocusedElement() }.map_err(|_| "menu focus unavailable")?;
        if let Some((expected, extra)) = self.menu_focus.get() {
            if !s.same(&focus, expected)? {
                return Err("menu focus changed");
            }
            let pin = extra.as_ref().unwrap_or(fg);
            validate_window(pin)?;
            s.under(&focus, &pin.root)?;
            check_content(pin, &focus)?;
            return Ok(true);
        }
        // SAFETY: Current properties and walker are from this client's MTA.
        let (role, walker) = unsafe { (focus.CurrentControlType(), s.automation.RawViewWalker()) };
        if !role.is_ok_and(menu_role) {
            return Ok(false);
        }
        let walker = walker.map_err(|_| INCOMPLETE)?;
        let mut node = focus.clone();
        for _ in 0..128 {
            s.time()?;
            // SAFETY: Walk towards a native ancestor, never using its label.
            let h = unsafe { node.CurrentNativeWindowHandle() }.map_err(|_| INCOMPLETE)?;
            if !h.0.is_null() {
                let hwnd = root(h);
                let extra = if hwnd == fg.hwnd {
                    None
                } else {
                    Some(s.other(hwnd)?.ok_or("menu outside app")?)
                };
                let pin = extra.as_ref().unwrap_or(fg);
                s.under(&focus, &pin.root)?;
                check_content(pin, &focus)?;
                self.menu_focus
                    .set((focus, extra))
                    .map_err(|_| "menu changed")?;
                return Ok(true);
            }
            // SAFETY: The current node belongs to this UIA client.
            node = unsafe { walker.GetParentElement(&node) }.map_err(|_| INCOMPLETE)?;
        }
        Err("menu ancestry limit")
    }

    pub(in crate::win) fn gui(&self, s: &Session, info: &GUITHREADINFO) -> Check<()> {
        let fg = s.anchor.as_ref().unwrap_or(&s.pin);
        if (info.hwndActive != fg.hwnd && !(self.background && info.hwndActive.0.is_null()))
            || !info.hwndMoveSize.0.is_null()
            || info.flags.contains(GUI_INMOVESIZE)
        {
            return Err("foreground changed or move/size active");
        }
        let capture = info.hwndCapture;
        let custom = self.menu_focus.get().is_some()
            || (!capture.0.is_null() && !menu(info) && !self.typing);
        let active = (custom && self.custom_menu(s)?) || menu(info);
        if active {
            let owner = info.hwndMenuOwner;
            if !owner.0.is_null() && (root(owner) != fg.hwnd || !belongs(owner, fg)?) {
                return Err("menu owner outside pinned foreground");
            }
        }
        let safe_capture = capture.0.is_null()
            || (active
                && belongs(capture, fg)?
                && (root(capture) == fg.hwnd
                    || class(root(capture)) == "#32768"
                    || self.menu_focus.get().is_some_and(|(_, p)| {
                        p.as_ref().is_some_and(|p| p.hwnd == root(capture))
                    })));
        plan::menu_allowed(self.typing, active, safe_capture)?;
        if let Some(expected) = self.navigation_owner.get()
            && (!active || expected != info.hwndMenuOwner)
        {
            return Err("menu changed");
        }
        Ok(())
    }

    pub(in crate::win) fn navigation(&self, s: &Session, keys: &[VIRTUAL_KEY]) -> Check<bool> {
        let info = s.gui()?;
        if !matches!(
            keys,
            [VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_RETURN | VK_ESCAPE | VK_HOME | VK_END]
        ) {
            return Ok(false);
        }
        // The menu loop may have no focused HWND. Only non-text navigation
        // may bypass edit focus, with a rechecked menu owner up to dispatch.
        if menu(&info) {
            self.navigation_owner.set(Some(info.hwndMenuOwner));
            return Ok(true);
        }
        self.custom_menu(s)
    }
}

impl Session {
    /// Part of the plan's window: itself, or something it owns. A popup that is
    /// in front does not cut the plan off from the window behind it.
    pub(in crate::win) fn related(&self, hwnd: HWND) -> Check<bool> {
        let base = self
            .plan
            .as_ref()
            .filter(|ctx| ctx.side)
            .and_then(|ctx| ctx.owner.as_deref().or(self.anchor.as_ref()))
            .map_or(self.hwnd, |pin| pin.hwnd);
        owned(hwnd, base)
    }

    /// The open list of a classic drop-down is a window of its own without an
    /// owner. It runs on the thread of the window that holds the drop-down.
    fn combo_list(&self, hwnd: HWND) -> bool {
        let thread = |h| {
            // SAFETY: Read-only query, zero for a stale handle.
            unsafe { GetWindowThreadProcessId(h, None) }
        };
        class(hwnd) == COMBO_LIST && thread(hwnd) != 0 && thread(hwnd) == thread(self.hwnd)
    }

    pub(super) fn set_related(&self, hwnd: HWND) -> Check<bool> {
        if self.combo_list(hwnd) {
            return Ok(true);
        }
        if let Some(owner) = self.plan.as_ref().and_then(|ctx| ctx.owner.as_ref()) {
            owned(hwnd, owner.hwnd)
        } else {
            self.related(hwnd)
        }
    }

    fn tier(&self, hwnd: HWND) -> Check<u8> {
        let focused_popup = self
            .plan
            .as_ref()
            .and_then(|ctx| ctx.menu_focus.get())
            .is_some_and(|(_, extra)| extra.as_ref().is_some_and(|p| p.hwnd == hwnd));
        if self.related(hwnd)?
            || focused_popup
            || (class(hwnd) == "#32768" && menu(&self.gui()?) && belongs(hwnd, &self.pin)?)
        {
            Ok(1)
        } else {
            Ok(2)
        }
    }

    fn other(&self, hwnd: HWND) -> Check<Option<Pin>> {
        if self.plan.as_ref().is_some_and(|ctx| ctx.side)
            && !self.related(hwnd)?
            && !self.combo_list(hwnd)
        {
            return Ok(None);
        }
        if !visible(hwnd)? {
            return Ok(None);
        }
        if self.plan.as_ref().is_some_and(|ctx| ctx.fixture)
            && (pid(hwnd)? != self.frame.pid
                || class(hwnd) != "#32768" && !self.related(hwnd)? && !self.combo_list(hwnd))
        {
            return Ok(None);
        }
        pin_window(hwnd, &self.app, &self.automation, self.deadline.0)
    }

    fn select(&mut self, pin: Option<Pin>, tier: u8) -> Check<()> {
        if let Some(pin) = pin {
            self.anchor = Some(std::mem::replace(&mut self.pin, pin))
        }
        if let Some(ctx) = &mut self.plan {
            ctx.tier = tier
        }
        self.check()
    }

    pub(in crate::win) fn select_point(&mut self, p: input::Point) -> Check<()> {
        let h = root(mouse::window_at(p)?.0);
        if h != self.hwnd {
            let pin = self.other(h)?.ok_or("point outside plan app")?;
            self.select(Some(pin), self.tier(h)?)?;
        }
        Ok(())
    }

    pub(in crate::win) fn check_over(&self, hit: &Element, f: &Filter) -> Check<()> {
        // SAFETY: Walk only the verified hit's ancestors, stopping at this root.
        let walker = unsafe { self.automation.RawViewWalker() }.map_err(|_| INCOMPLETE)?;
        let mut node = hit.clone();
        for _ in 0..128 {
            self.time()?;
            if mouse::still_matches(&node, f).is_ok() {
                return Ok(());
            }
            if self.same(&node, &self.root)? {
                break;
            }
            // SAFETY: Both interfaces belong to this UIA client.
            node = unsafe { walker.GetParentElement(&node) }.map_err(|_| INCOMPLETE)?;
        }
        Err("control under point does not match over")
    }

    fn scan_tier(
        &mut self,
        tier: u8,
        filter: &Filter,
        wait: bool,
        found: &mut Option<Found>,
        scope: SearchScope,
    ) -> Check<Search> {
        let popup = scope == SearchScope::OpenList;
        self.check_set_route(popup)?;
        let mut result = Search {
            complete: true,
            count: 0,
        };
        let mut seen = Vec::new();
        let mut handles = enumerate(None, self.deadline.0)?;
        handles.retain(|h| *h != self.hwnd);
        if tier == 1 {
            handles.insert(0, self.hwnd)
        }
        for h in handles {
            self.time()?;
            let extra = if h == self.hwnd {
                None
            } else {
                // SAFETY: Discard invisible windows before any process/UIA work.
                if !unsafe { IsWindowVisible(h) }.as_bool() {
                    continue;
                }
                let matches = if scope == SearchScope::Plan {
                    (!self.plan.as_ref().is_some_and(|ctx| ctx.side) || self.related(h)?)
                        && self.tier(h)? == tier
                } else {
                    self.set_related(h)?
                };
                if !matches {
                    continue;
                }
                let Some(pin) = self.other(h)? else { continue };
                Some(pin)
            };
            let pin = extra.as_ref().unwrap_or(&self.pin);
            let mut hits = match self.scan(pin, filter, wait) {
                // A drop-down can close while it is being read.
                Err(_) if extra.is_some() && !visible(h).unwrap_or(false) => continue,
                hits => hits?,
            };
            if scope == SearchScope::Set && filter.role.is_none() {
                // On web pages the label in front of a field has its name too.
                hits.retain(|(_, d)| !matches!(d.role.as_str(), "Text" | "Image" | "Group"));
            }
            validate_window(pin)?;
            let shared = self.only_new(&mut seen, &mut hits)?;
            if let (Some(e), Some(found)) = (&shared, found.as_mut())
                && native_root(&self.automation, e)? == h
            {
                // Listed by both windows, but this is the one that shows it.
                found.extra = extra.clone();
                found.element = e.clone();
            }
            for (e, d) in &hits {
                self.time()?;
                check_content(pin, e)?;
                if self.in_background() {
                    self.element_in(pin, e)?;
                    mouse::still_matches(e, filter)?;
                    self.verify_root(pin)?;
                }
                if let Some(ctx) = &mut self.plan {
                    ctx.candidates.push(plan::Candidate {
                        window: describe(h, tier),
                        target: d.into(),
                    });
                }
            }
            result.count += hits.len();
            if let Some((element, description)) = hits.into_iter().next() {
                *found = Some(Found {
                    extra,
                    element,
                    description,
                    tier,
                });
                if wait {
                    break;
                }
            }
        }
        self.check_set_route(popup)?;
        Ok(result)
    }

    /// Paint lists its text toolbar in the main window and in the popup that
    /// shows it. That is one control, not two. Drops the repeats and returns
    /// the last one. Two different controls are ambiguous however many follow.
    pub(super) fn only_new<T>(
        &self,
        seen: &mut Vec<Element>,
        hits: &mut Vec<(Element, T)>,
    ) -> Check<Option<Element>> {
        let mut shared = None;
        let mut fresh = Vec::with_capacity(hits.len());
        for (e, d) in hits.drain(..) {
            let mut known = false;
            if seen.len() < 2 {
                for old in seen.iter() {
                    known |= self.same(old, &e)?;
                }
                if !known {
                    seen.push(e.clone());
                }
            }
            if known {
                shared = Some(e);
            } else {
                fresh.push((e, d));
            }
        }
        *hits = fresh;
        Ok(shared)
    }

    pub(super) fn search_tiers(
        &mut self,
        f: &Filter,
        wait: bool,
    ) -> Check<(Search, Option<Found>)> {
        let mut found = None;
        let result = if self.plan.as_ref().is_some_and(|c| c.side) {
            self.scan_tier(1, f, wait, &mut found, SearchScope::Plan)
        } else {
            plan::tiers(|tier| self.scan_tier(tier, f, wait, &mut found, SearchScope::Plan))
        };
        self.check()?;
        let result = match result {
            Ok(r) => r,
            Err(_) if wait => Search::default(),
            Err(_) => return Err(INCOMPLETE),
        };
        if result.count <= 1
            && let Some(ctx) = &mut self.plan
        {
            ctx.candidates.clear()
        }
        if !wait
            && result.count == 1
            && let Some(hit) = &mut found
        {
            self.select(hit.extra.take(), hit.tier)?;
            self.under(&hit.element, &self.root)?;
            mouse::still_matches(&hit.element, f)?;
        }
        Ok((result, found))
    }

    pub(in crate::win) fn plan_find(
        &mut self,
        f: &Filter,
        r: &mut input::Report,
    ) -> Check<Element> {
        let (search, hit) = self.search_tiers(f, false)?;
        input::unique(search.count, search.complete)?;
        let hit = hit.ok_or(INCOMPLETE)?;
        r.target = Some(hit.description);
        Ok(hit.element)
    }

    pub(super) fn set_find(&mut self, f: &Filter, popup: bool) -> Check<Found> {
        let mut hit = None;
        let scope = if popup {
            SearchScope::OpenList
        } else {
            SearchScope::Set
        };
        let search = self.scan_tier(1, f, false, &mut hit, scope)?;
        input::unique(search.count, search.complete)?;
        if let Some(ctx) = &mut self.plan {
            ctx.candidates.clear();
        }
        let hit = hit.ok_or(INCOMPLETE)?;
        let pin = hit.extra.as_ref().unwrap_or(&self.pin);
        if !self.set_related(pin.hwnd)? {
            return Err("control outside plan windows");
        }
        self.element_in(pin, &hit.element)?;
        mouse::still_matches(&hit.element, f)?;
        Ok(hit)
    }

    pub(super) fn check_set_route(&self, popup: bool) -> Check<()> {
        if !popup {
            return self.check();
        }
        // An open combo can capture the mouse. Only UIA list lookup, selection
        // and collapse use this check; keyboard input still uses the normal guard.
        self.time()?;
        let foreground = self.anchor.as_ref().unwrap_or(&self.pin);
        window::check_foreground(foreground.hwnd, foreground.frame.pid)
            .map_err(|_| "foreground window or PID changed")?;
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: cbSize matches the writable output, zero selects the foreground queue.
        unsafe { GetGUIThreadInfo(0, &mut info) }.map_err(|_| "drop-down capture unavailable")?;
        if info.hwndActive != foreground.hwnd
            || !info.hwndMoveSize.0.is_null()
            || (!info.hwndCapture.0.is_null()
                && (!self.set_related(root(info.hwndCapture))?
                    || !belongs(info.hwndCapture, foreground)?))
        {
            return Err("drop-down capture outside plan window");
        }
        self.verify_root(foreground)
    }

    pub(super) fn set_foreground(&mut self) -> Check<()> {
        self.time()?;
        let (front, pid) =
            window::foreground_identity().map_err(|_| "foreground window or PID changed")?;
        let old = self.anchor.as_ref().unwrap_or(&self.pin);
        if front == old.hwnd {
            return self.check();
        }
        if !self.set_related(front)? {
            return Err("foreground window or PID changed");
        }
        self.verify_root(old)?;
        let pin = self
            .other(front)?
            .ok_or("foreground window or PID changed")?;
        if pid != pin.frame.pid || !pin.frame.same(&old.frame) {
            return Err("foreground window or PID changed");
        }
        if let Some(ctx) = &mut self.plan
            && ctx.owner.is_none()
        {
            ctx.owner = Some(Rc::new(old.clone()));
        }
        self.pin = pin;
        self.anchor = None;
        self.focused = None;
        self.focus_hwnd = None;
        self.check()
    }
}

/// The top-level window that shows a control, found through its parents.
fn native_root(automation: &IUIAutomation, e: &Element) -> Check<HWND> {
    let err = "UIA ancestry unavailable";
    // SAFETY: Read-only walk with objects of this UIA client.
    unsafe {
        let walker = automation.RawViewWalker().map_err(|_| err)?;
        let mut node = e.clone();
        for _ in 0..128 {
            let h = node.CurrentNativeWindowHandle().map_err(|_| err)?;
            if !h.0.is_null() {
                return Ok(root(h));
            }
            node = walker.GetParentElement(&node).map_err(|_| err)?;
        }
    }
    Err(err)
}

fn check_content(pin: &Pin, e: &Element) -> Check<()> {
    if let Some(content) = &pin.content {
        // SAFETY: Only accept matches in the proven hosted content process.
        if unsafe { e.CurrentProcessId() }.map_err(|_| INCOMPLETE)? as u32 != content.pid {
            return Err("hosted UIA process mismatch");
        }
    }
    Ok(())
}
