use super::{
    guard::{Element, Pin, Session},
    stop, uia,
};
use crate::input::{Backend, Check, Description, Filter, Point, Report, Target, unique};
use std::collections::VecDeque;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint},
    UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const INCOMPLETE: &str = "target search incomplete";
const INVALID: &str = "target unavailable, disabled or off-screen";
const HIT: &str = "point outside target or covered";
const DRAG_PATH: &str = "drag path leaves the window or is covered";

fn absolute(pixel: i32, origin: i32, size: i32) -> Check<i32> {
    let offset = i64::from(pixel) - i64::from(origin);
    let size = i64::from(size);
    if !(0..size).contains(&offset) {
        return Err(DRAG_PATH);
    }
    Ok(((2 * offset + 1) * 65536 / (2 * size)) as i32)
}

#[derive(Default)]
pub(super) struct State {
    target: Option<Element>,
    named: Option<Filter>,
    native: Option<(Point, HWND, u32)>,
    moved: bool,
}

fn screen(p: Point) -> POINT {
    POINT { x: p.x, y: p.y }
}

pub(super) fn position() -> Check<Point> {
    let mut point = POINT::default();
    // SAFETY: The output POINT is writable.
    unsafe { GetPhysicalCursorPos(&mut point) }
        .map_err(|_| "cannot read physical pointer position")?;
    Ok(Point {
        x: point.x,
        y: point.y,
    })
}

pub(super) fn window_at(p: Point) -> Check<(HWND, u32)> {
    let mut pid = 0;
    // SAFETY: Screen coordinates are signed physical pixels on our PMv2 thread.
    unsafe {
        if MonitorFromPoint(screen(p), MONITOR_DEFAULTTONULL)
            .0
            .is_null()
        {
            return Err("point is on no monitor");
        }
        let hwnd = WindowFromPoint(screen(p));
        if hwnd.0.is_null()
            || !IsWindowVisible(hwnd).as_bool()
            || !IsWindowEnabled(hwnd).as_bool()
            || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0
        {
            return Err(HIT);
        }
        Ok((hwnd, pid))
    }
}

impl State {
    pub fn window(&self) -> Option<HWND> {
        self.native.map(|(_, hwnd, _)| hwnd)
    }

    pub fn check(&self) -> Check<()> {
        if let Some((point, hwnd, pid)) = self.native {
            if self.moved && position()? != point {
                return Err("pointer moved after validation");
            }
            if window_at(point)? != (hwnd, pid) {
                return Err(HIT);
            }
        }
        Ok(())
    }
}

pub(super) fn center(rect: RECT) -> Check<Point> {
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return Err(INVALID);
    }
    Ok(Point {
        x: rect.left.midpoint(rect.right),
        y: rect.top.midpoint(rect.bottom),
    })
}

pub(super) fn inside(p: Point, rect: RECT) -> bool {
    (rect.left..rect.right).contains(&p.x) && (rect.top..rect.bottom).contains(&p.y)
}

pub(super) fn usable(e: &Element) -> Check<RECT> {
    // SAFETY: All getters refer to this live element. Unknown flags fail closed.
    unsafe {
        if !e.CurrentIsEnabled().is_ok_and(|v| v.as_bool())
            || !e.CurrentIsOffscreen().is_ok_and(|v| !v.as_bool())
        {
            return Err(INVALID);
        }
        let rect = e.CurrentBoundingRectangle().map_err(|_| INVALID)?;
        center(rect)?;
        Ok(rect)
    }
}

fn description(role: UIA_CONTROLTYPE_ID, name: &str, id: &str, rect: RECT) -> Description {
    // Text providers can expose field contents through Name as well.
    let label = if [
        UIA_EditControlTypeId,
        UIA_DocumentControlTypeId,
        UIA_ComboBoxControlTypeId,
    ]
    .contains(&role)
    {
        ""
    } else {
        name
    };
    Description::new(
        uia::role_name(role),
        label,
        id,
        Some([rect.left, rect.top, rect.right, rect.bottom]),
    )
}

fn matching(e: &Element, f: &Filter) -> Check<Option<Description>> {
    // SAFETY: These properties were all requested by create_request.
    let (role, name, id) = unsafe {
        (
            e.CachedControlType(),
            e.CachedName(),
            e.CachedAutomationId(),
        )
    };
    let role = role.map_err(|_| INCOMPLETE)?;
    let name = String::from_utf16(&name.map_err(|_| INCOMPLETE)?).map_err(|_| INCOMPLETE)?;
    let id = String::from_utf16(&id.map_err(|_| INCOMPLETE)?).map_err(|_| INCOMPLETE)?;
    if !f.matches(&uia::role_name(role), &name, &id) {
        return Ok(None);
    }
    // SAFETY: Bounds were cached with the selector properties.
    let rect = unsafe { e.CachedBoundingRectangle() }.map_err(|_| INCOMPLETE)?;
    let label = if uia::cached_password(e) == Some(true) {
        ""
    } else {
        &name
    };
    Ok(Some(description(role, label, &id, rect)))
}

pub(super) fn still_matches(e: &Element, filter: &Filter) -> Check<()> {
    // A virtualized list may reuse an element for another row during hover.
    // SAFETY: Read current selector metadata from the retained target.
    let (role, name, id) = unsafe {
        (
            e.CurrentControlType(),
            e.CurrentName(),
            e.CurrentAutomationId(),
        )
    };
    let role = uia::role_name(role.map_err(|_| INVALID)?);
    let name = String::from_utf16(&name.map_err(|_| INVALID)?).map_err(|_| INVALID)?;
    let id = String::from_utf16(&id.map_err(|_| INVALID)?).map_err(|_| INVALID)?;
    if filter.matches(&role, &name, &id) {
        Ok(())
    } else {
        Err("target selector changed")
    }
}

fn enqueue(
    e: &Element,
    depth: u32,
    seen: usize,
    queue: &mut VecDeque<(Element, u32)>,
    session: &Session,
) -> Check<()> {
    // SAFETY: The cache request includes direct children. Null on success means a leaf.
    let list = match unsafe { e.GetCachedChildren() } {
        Ok(list) => list,
        Err(e) if e.code().is_ok() => return Ok(()),
        Err(_) => return Err(INCOMPLETE),
    };
    // SAFETY: The list is a live UIA array.
    let n = unsafe { list.Length() }.map_err(|_| INCOMPLETE)?;
    // Never visit password descendants. A hidden branch could contain a
    // second match, so it cannot prove uniqueness for an input command.
    if n < 0
        || (n > 0 && (depth >= 50 || uia::cached_password(e) == Some(true)))
        || seen + queue.len() + n as usize > 5000
    {
        return Err(INCOMPLETE);
    }
    for i in 0..n {
        if session.time().is_err() {
            return Err(INCOMPLETE);
        }
        // SAFETY: The index is within the reported length.
        let child = unsafe { list.GetElement(i) }.map_err(|_| INCOMPLETE)?;
        queue.push_back((child, depth + 1));
    }
    Ok(())
}

impl Session {
    fn drag_window(&self, point: Point) -> Check<()> {
        self.time()?;
        let (h, _) = window_at(point).map_err(|_| DRAG_PATH)?;
        if super::plan::root(h) != self.hwnd {
            return Err(DRAG_PATH);
        }
        Ok(())
    }

    pub fn check_drag_path(&self, path: &[Point]) -> Check<()> {
        for &point in path {
            self.drag_window(point)?;
        }
        let end = path[path.len() - 1];
        let hit = self.element_at(end)?;
        self.check_element(&hit)?;
        if !inside(end, usable(&hit)?) {
            return Err(HIT);
        }
        self.approve_click(&hit)
    }

    pub fn drag_sample(&self, previous: Point, next: Point) -> Check<()> {
        self.time()?;
        let foreground = self.anchor.as_ref().unwrap_or(&self.pin);
        super::window::check_foreground(foreground.hwnd, foreground.frame.pid)
            .map_err(|_| "foreground window or PID changed")?;
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: cbSize matches the writable output; zero is the foreground queue.
        unsafe { GetGUIThreadInfo(0, &mut info) }.map_err(|_| "drag capture unavailable")?;
        if info.hwndActive != foreground.hwnd
            || !info.hwndCapture.0.is_null()
                && !self.related(super::plan::root(info.hwndCapture))?
        {
            return Err("drag capture outside plan window");
        }
        if !position()?.near(previous) {
            return Err("pointer moved after validation");
        }
        self.drag_window(next)?;
        // SAFETY: These system queries return virtual desktop bounds in physical pixels.
        let (x, y, width, height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        let movement = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: absolute(next.x, x, width)?,
                    dy: absolute(next.y, y, height)?,
                    dwFlags: MOUSEEVENTF_MOVE
                        | MOUSEEVENTF_ABSOLUTE
                        | MOUSEEVENTF_VIRTUALDESK
                        | MOUSEEVENTF_MOVE_NOCOALESCE,
                    dwExtraInfo: stop::tag(),
                    ..Default::default()
                },
            },
        };
        // SAFETY: The tagged mouse input is initialized and has the correct structure size.
        if unsafe { SendInput(&[movement], std::mem::size_of::<INPUT>() as i32) } != 1 {
            return Err("SendInput blocked or failed (possible UIPI)");
        }
        Ok(())
    }

    pub fn scan(
        &self,
        pin: &Pin,
        filter: &Filter,
        first: bool,
    ) -> Check<Vec<(Element, Description)>> {
        let request =
            uia::create_request(&self.automation, self.deadline).map_err(|_| INCOMPLETE)?;
        let one_window = self.plan.is_some() || self.passive;
        if one_window {
            // SAFETY: Native handle is a standard cache property.
            unsafe { request.AddProperty(UIA_NativeWindowHandlePropertyId) }
                .map_err(|_| INCOMPLETE)?;
        }
        let mut queue = VecDeque::from([(pin.root.clone(), 0)]);
        let mut seen = 0;
        let mut found = Vec::new();
        while let Some((node, depth)) = queue.pop_front() {
            self.time().map_err(|_| INCOMPLETE)?;
            if one_window && depth > 0 {
                // Some UIA providers include owned popup HWNDs in the owner
                // tree too. Search each such window once, under its own pin.
                // SAFETY: NativeWindowHandle was cached together with the parent.
                let h = unsafe { node.CachedNativeWindowHandle() }.map_err(|_| INCOMPLETE)?;
                if !h.0.is_null() {
                    // SAFETY: GetAncestor validates the cached handle.
                    let root = unsafe { GetAncestor(h, GA_ROOT) };
                    if root.0.is_null() && !self.passive {
                        return Err(INCOMPLETE);
                    }
                    // Windows also lists every other window, this one included,
                    // under an open classic drop-down. Never go around in circles.
                    if root != pin.hwnd || h == pin.hwnd && self.same(&node, &pin.root)? {
                        continue;
                    }
                }
            }
            // SAFETY: Only the pinned root and cached descendants enter the queue.
            let fresh = unsafe { node.BuildUpdatedCache(&request) }.map_err(|_| INCOMPLETE)?;
            seen += 1;
            if let Some(desc) = matching(&fresh, filter)? {
                found.push((fresh.clone(), desc));
                if first {
                    break;
                }
            }
            enqueue(&fresh, depth, seen, &mut queue, self)?;
        }
        Ok(found)
    }

    fn find(&mut self, filter: &Filter, r: &mut Report) -> Check<Element> {
        if self.plan.is_some() {
            return self.plan_find(filter, r);
        }
        let hits = self.scan(&self.pin, filter, false)?;
        let matches = hits.len();
        let found = hits.first().map(|(e, _)| e.clone());
        let mut candidates = hits
            .into_iter()
            .take(10)
            .map(|(_, d)| d)
            .collect::<Vec<_>>();
        self.check()?;
        if matches > 1 {
            // There is no unique hit point to prove a hosted app yet.
            // Only release candidates if the focused HWND proves ownership.
            if self.hosted_frame() {
                self.native(self.gui()?.hwndFocus)?;
            }
            r.candidates = std::mem::take(&mut candidates);
        }
        unique(matches, !self.deadline.expired())?;
        r.target = candidates.pop();
        found.ok_or(INCOMPLETE)
    }

    pub fn resolve_point(&mut self, target: &Target, r: &mut Report) -> Check<Point> {
        let point = match target {
            Target::At(p) => Ok(*p),
            Target::Center => {
                let mut rect = RECT::default();
                // SAFETY: Output lives through the synchronous query.
                unsafe { GetWindowRect(self.hwnd, &mut rect) }.map_err(|_| INVALID)?;
                center(rect)
            }
            Target::Named(filter) => {
                let e = self.find(filter, r)?;
                let rect = usable(&e)?;
                let mut p = POINT::default();
                // SAFETY: The provider writes into a valid POINT.
                let clickable = unsafe { e.GetClickablePoint(&mut p) }.is_ok_and(|v| v.as_bool());
                let p = if clickable {
                    Point { x: p.x, y: p.y }
                } else {
                    center(rect)?
                };
                if !inside(p, rect) {
                    return Err(HIT);
                }
                self.mouse.named = Some(filter.clone());
                self.mouse.target = Some(e);
                Ok(p)
            }
        }?;
        if let Some(ctx) = &self.plan {
            stop::aim(point, ctx.label)?;
            self.let_people_see()?;
            if matches!(target, Target::At(_)) {
                self.select_point(point)?
            }
        }
        Ok(point)
    }

    /// Chrome and apps built on it answer a hit test from memory first and
    /// look at the page afterwards. Ask until the answer fits and repeats.
    pub(super) fn element_at(&self, p: Point) -> Check<Element> {
        // SAFETY: Callers verified the window under these physical coordinates.
        let ask = || unsafe { self.automation.ElementFromPoint(screen(p)) }.map_err(|_| HIT);
        let mut hit = ask()?;
        if super::plan::class(super::plan::root(window_at(p)?.0)).starts_with("Chrome_WidgetWin") {
            for _ in 0..5 {
                self.sleep_checked(std::time::Duration::from_millis(25))?;
                let next = ask()?;
                let repeats = self.same(&hit, &next)?;
                hit = next;
                if repeats && usable(&hit).is_ok_and(|r| inside(p, r)) {
                    break;
                }
            }
        }
        Ok(hit)
    }

    pub fn check_hit(&mut self, p: Point, r: &mut Report) -> Check<()> {
        self.time()?;
        if self.plan.is_some()
            && self.mouse.moved
            && self.mouse.native.is_some_and(|(wanted, _, _)| wanted != p)
        {
            return Err("pointer moved after validation");
        }
        let (hwnd, pid) = window_at(p)?;
        self.native(hwnd)?;
        let hit = self.element_at(p)?;
        self.under(&hit, &self.root)?;
        if let Some(filter) = self.plan.as_ref().and_then(|ctx| ctx.over.as_ref()) {
            self.check_over(&hit, filter)?;
        }
        let under = hit.clone();
        if let Some(target) = &self.mouse.target {
            if let Some(filter) = &self.mouse.named {
                self.under(&hit, target)?;
                still_matches(target, filter)?;
            } else if !self.same(&hit, target)? {
                return Err("hit element changed");
            }
            if !inside(p, usable(target)?) {
                return Err(HIT);
            }
        } else {
            let rect = usable(&hit)?;
            if !inside(p, rect) {
                return Err(HIT);
            }
            // SAFETY: All properties refer to the hit element in the pinned root.
            let (role, name, id) = unsafe {
                (
                    hit.CurrentControlType(),
                    hit.CurrentName(),
                    hit.CurrentAutomationId(),
                )
            };
            let label = if uia::current_password(&hit) == Some(true) {
                String::new()
            } else {
                String::from_utf16_lossy(&name.unwrap_or_default())
            };
            r.target = Some(description(
                role.map_err(|_| INVALID)?,
                &label,
                &String::from_utf16_lossy(&id.unwrap_or_default()),
                rect,
            ));
            self.mouse.target = Some(hit);
        }
        self.approve_click(&under)?;
        self.mouse.native = Some((p, hwnd, pid));
        Ok(())
    }

    pub fn place(&mut self, p: Point) -> Check<()> {
        if self.in_background() || self.passive {
            return Err("background pointer move refused");
        }
        if self.plan.is_some() {
            stop::moving(p);
            self.time()?;
        }
        // SAFETY: Both ownership checks passed for this signed screen position.
        unsafe { SetCursorPos(p.x, p.y) }.map_err(|_| "SetCursorPos failed")?;
        if self.plan.is_some() {
            stop::placed(p)
        }
        self.mouse.moved = true;
        Ok(())
    }

    pub fn check_routing(&mut self) -> Check<()> {
        let mut route = u32::MAX;
        // SAFETY: SPI_GETMOUSEWHEELROUTING writes a DWORD and changes no settings.
        unsafe {
            SystemParametersInfoW(
                SPI_GETMOUSEWHEELROUTING,
                0,
                Some((&mut route as *mut u32).cast()),
                Default::default(),
            )
        }
        .map_err(|_| "wheel routing unavailable")?;
        match route {
            MOUSEWHEEL_ROUTING_MOUSE_POS => Ok(()),
            // Hybrid may use either destination. The pointer is already checked.
            MOUSEWHEEL_ROUTING_HYBRID | MOUSEWHEEL_ROUTING_FOCUS => {
                let focus = self.gui()?.hwndFocus;
                self.native(focus)?;
                self.focus_hwnd = Some(focus);
                Ok(())
            }
            _ => Err("unknown wheel routing"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_drag_coordinates_round_trip_through_windows_pixel_mapping() {
        for size in 800..=7680 {
            let origin = -size / 2;
            for offset in 0..size {
                let value = absolute(origin + offset, origin, size).unwrap();
                assert!((0..=65535).contains(&value));
                assert_eq!(value * size / 65536, offset);
            }
        }
        assert_eq!(absolute(-101, -100, 800), Err(DRAG_PATH));
        assert_eq!(absolute(700, -100, 800), Err(DRAG_PATH));
    }
}
