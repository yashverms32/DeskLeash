//! Resolve once for routing, then resolve again and compare immediately before use.
use super::*;
use crate::{
    input::{Point, Target},
    win::uia,
};
use ::windows::{
    Win32::Foundation::{LPARAM, WPARAM},
    core::BSTR,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::SeqCst},
    mpsc,
};

const CHANGED: &str = "control identity changed";
/// These react to where they are clicked, or take the focus. Pressing a
/// container around them instead would do something else.
fn field(role: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_EditControlTypeId,
        UIA_DocumentControlTypeId,
        UIA_SliderControlTypeId,
        UIA_SpinnerControlTypeId,
        UIA_ScrollBarControlTypeId,
        UIA_ThumbControlTypeId,
    ]
    .contains(&role)
}
/// For old-style menus and toolbars Windows answers these calls by moving the
/// real mouse and clicking. A menu item can report the handle of its menu, so
/// having a window of its own proves nothing there.
fn simulated(e: &Element, role: UIA_CONTROLTYPE_ID) -> bool {
    // SAFETY: Metadata only. Unknown counts as simulated, so the click takes
    // the guarded mouse route.
    unsafe {
        match (e.CurrentFrameworkId(), e.CurrentNativeWindowHandle()) {
            (Ok(id), Ok(h)) => {
                let native = ["", "Win32"].contains(&String::from_utf16_lossy(&id).as_str());
                native && (h.0.is_null() || menu_role(role))
                    || !h.0.is_null() && windows::class(h) == "#32768"
            }
            _ => true,
        }
    }
}
/// Selecting an item through UIA only highlights it, and the app is not told.
/// Step onto it with an arrow key and press Enter, as a person would. The keys
/// go to this one control, never to whatever window has the focus.
fn accept(combo: HWND) -> Check<bool> {
    let send = |message, value: usize, extra| {
        let mut answer = 0;
        // SAFETY: Standard messages without pointers. The answer outlives the call.
        let sent = unsafe {
            SendMessageTimeoutW(
                combo,
                message,
                WPARAM(value),
                LPARAM(extra),
                SMTO_ABORTIFHUNG,
                400,
                Some(&mut answer),
            )
        };
        (sent.0 != 0).then_some(answer).ok_or(policy::UNKNOWN)
    };
    let index = send(CB_GETCURSEL, 0, 0)?;
    if (index as isize) < 0 {
        return Err(policy::UNKNOWN);
    }
    // One above the first item is -1, no selection.
    send(CB_SETCURSEL, index.wrapping_sub(1), 0)?;
    send(WM_KEYDOWN, VK_DOWN.0.into(), 0x150_0001)?;
    if send(CB_GETCURSEL, 0, 0)? != index {
        return Err(policy::UNKNOWN);
    }
    send(WM_KEYDOWN, VK_RETURN.0.into(), 0x1C_0001)?;
    Ok(true)
}

pub(super) enum Call {
    Invoke(IUIAutomationInvokePattern),
    Toggle(IUIAutomationTogglePattern),
    Select(IUIAutomationSelectionItemPattern),
    Expand(IUIAutomationExpandCollapsePattern, bool),
    Set(IUIAutomationValuePattern, BSTR),
    Range(IUIAutomationRangeValuePattern, f64),
    Focus(Element),
    /// Confirms the item that is selected in this open classic drop-down.
    Accept(HWND),
}
// SAFETY: Private transfer between two threads of the SAME COM MTA.
// The receiver initializes COM before accepting a call and drops all interfaces
// before uninitializing. No Session, UIA client or thread-local guard is moved.
unsafe impl Send for Call {}
impl Call {
    fn choose(e: &Element, role: UIA_CONTROLTYPE_ID) -> Option<Self> {
        // SAFETY: Each pattern ID matches the requested interface.
        unsafe {
            if role == UIA_CheckBoxControlTypeId
                && let Ok(p) = e.GetCurrentPatternAs(UIA_TogglePatternId)
            {
                return Some(Self::Toggle(p));
            }
            if [
                UIA_TabItemControlTypeId,
                UIA_ListItemControlTypeId,
                UIA_RadioButtonControlTypeId,
            ]
            .contains(&role)
                && let Ok(p) = e.GetCurrentPatternAs(UIA_SelectionItemPatternId)
            {
                return Some(Self::Select(p));
            }
            if [
                UIA_MenuControlTypeId,
                UIA_MenuItemControlTypeId,
                UIA_ComboBoxControlTypeId,
            ]
            .contains(&role)
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                    UIA_ExpandCollapsePatternId,
                )
                && let Ok(state) = p.CurrentExpandCollapseState()
                && state != ExpandCollapseState_LeafNode
                && !simulated(e, role)
            {
                return Some(Self::Expand(p, state == ExpandCollapseState_Expanded));
            }
            if simulated(e, role) {
                return None;
            }
            e.GetCurrentPatternAs(UIA_InvokePatternId)
                .ok()
                .map(Self::Invoke)
        }
    }
    fn invoke(self) -> Check<bool> {
        // SAFETY: The worker owns these interfaces and makes exactly one call.
        unsafe {
            let result = match self {
                Self::Invoke(p) => p.Invoke(),
                Self::Toggle(p) => p.Toggle(),
                Self::Select(p) => p.Select(),
                Self::Expand(p, true) => p.Collapse(),
                Self::Expand(p, false) => p.Expand(),
                Self::Set(p, value) => p.SetValue(&value),
                Self::Focus(e) => e.SetFocus(),
                Self::Accept(h) => return accept(h),
                Self::Range(p, value) => {
                    return match p.SetValue(value) {
                        Ok(()) => Ok(true),
                        Err(e)
                            if e.code() == ::windows::Win32::Foundation::E_NOTIMPL
                                || e.code().0 as u32 == UIA_E_NOTSUPPORTED =>
                        {
                            Ok(false)
                        }
                        Err(_) => Err(policy::UNKNOWN),
                    };
                }
            };
            Ok(result.is_ok())
        }
    }
}
#[derive(Clone)]
pub(super) struct Expected {
    pub element: Element,
    leaf: Element,
}
impl Expected {
    pub fn direct(element: Element) -> Self {
        Self {
            leaf: element.clone(),
            element,
        }
    }
}
pub(super) struct Control {
    pub expected: Expected,
    call: Call,
    point: Point,
}

pub(super) struct Worker {
    send: mpsc::SyncSender<Call>,
    result: mpsc::Receiver<Check<bool>>,
    pending: Arc<AtomicBool>,
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.pending.store(false, SeqCst)
    }
}
impl Worker {
    pub(super) fn start(s: &Session) -> Check<Self> {
        let err = "control worker unavailable";
        let (send, rx) = mpsc::sync_channel::<Call>(1);
        let (tx, result) = mpsc::channel();
        let pending = Arc::new(AtomicBool::new(true));
        let allowed = pending.clone();
        thread::Builder::new()
            .spawn(move || {
                let Ok(_com) = uia::Com::start() else { return };
                if tx.send(Ok(true)).is_ok()
                    && let Ok(call) = rx.recv()
                    && allowed.swap(false, SeqCst)
                {
                    let _ = tx.send(call.invoke());
                }
            })
            .map_err(|_| err)?;
        let worker = Self {
            send,
            result,
            pending,
        };
        worker.wait(s).map_err(|_| err)?;
        Ok(worker)
    }
    fn wait(&self, s: &Session) -> Check<bool> {
        let start = Instant::now();
        loop {
            s.time()?;
            if start.elapsed() >= Duration::from_secs(2) {
                return Err(policy::UNKNOWN);
            }
            match self.result.recv_timeout(Duration::from_millis(10)) {
                Ok(v) => {
                    s.time()?;
                    return if start.elapsed() >= Duration::from_secs(2) {
                        Err(policy::UNKNOWN)
                    } else {
                        v
                    };
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(policy::UNKNOWN),
                Err(_) => {}
            }
        }
    }
    pub(super) fn run(self, s: &Session, call: Call) -> Check<bool> {
        s.time()?;
        self.send.send(call).map_err(|_| policy::UNKNOWN)?;
        self.wait(s)
    }
}
impl Session {
    pub(in crate::win) fn set_async(
        &self,
        p: IUIAutomationValuePattern,
        value: BSTR,
    ) -> Check<bool> {
        let worker = Worker::start(self)?;
        self.check()?;
        if self.focused_password()? != Some(false) || !self.value_empty()? {
            return Err("cannot confirm empty field");
        }
        self.check()?;
        self.before_change()?;
        worker
            .run(self, Call::Set(p, value))
            .map_err(|_| policy::UNKNOWN)
    }
    pub(super) fn can_set(&mut self, req: &Request) -> Check<Element> {
        let Action::Type(t, _) = &req.action else {
            return Err(CHANGED);
        };
        if self.acquire(true, true)? != Some(false) {
            return Err("cannot confirm non-password field");
        }
        let role = self.checked_text_role()?;
        if t.contains('\t') || (t.contains('\n') && role != "Document") || !self.value_empty()? {
            return Err("direct set unavailable");
        }
        self.confirm_focus().cloned()
    }
    pub(super) fn direct(
        &mut self,
        req: &Request,
        r: &mut input::Report,
        expected: Option<&Element>,
    ) -> Check<()> {
        let e = self.can_set(req)?;
        if !self.same(&e, expected.ok_or("direct set unavailable")?)? {
            return Err(CHANGED);
        }
        input::execute(self, req, r)
    }
    pub(super) fn control(
        &mut self,
        req: &Request,
        r: &mut input::Report,
    ) -> Check<Option<Control>> {
        let Action::Click(target, ..) = &req.action else {
            return Ok(None);
        };
        let mut node = match target {
            Target::Named(f) => self.plan_find(f, r)?,
            Target::At(p) => {
                let Ok((h, _)) = mouse::window_at(*p) else {
                    return Ok(None);
                };
                if !self.related(windows::root(h))? {
                    return Ok(None);
                }
                self.select_point(*p)?;
                self.native(h)?;
                let e = self.element_at(*p)?;
                self.check_element(&e)?;
                if !mouse::inside(*p, mouse::usable(&e)?) {
                    return Err(CHANGED);
                }
                if let Some(f) = self.plan.as_ref().and_then(|ctx| ctx.over.as_ref()) {
                    self.check_over(&e, f)?
                }
                e
            }
            Target::Center => return Ok(None),
        };
        mouse::usable(&node)?;
        let leaf = node.clone();
        // SAFETY: The raw walker belongs to this session.
        let walker = unsafe { self.automation.RawViewWalker() }.map_err(|_| CHANGED)?;
        for _ in 0..5 {
            self.time()?;
            // SAFETY: Metadata only on a descendant of this pinned root.
            let role = unsafe { node.CurrentControlType() }.map_err(|_| CHANGED)?;
            if field(role) {
                break;
            }
            if uia::current_password(&node) == Some(true) {
                return Err("password field");
            }
            if let Some(call) = Call::choose(&node, role) {
                let rect = mouse::usable(&node)?;
                self.check_element(&node)?;
                let point = mouse::center(rect)?;
                r.target = Some(input::Description {
                    role: uia::role_name(role),
                    bounds: Some([rect.left, rect.top, rect.right, rect.bottom]),
                    ..Default::default()
                });
                return Ok(Some(Control {
                    expected: Expected {
                        leaf,
                        element: node,
                    },
                    point,
                    call,
                }));
            }
            // Something that takes the focus itself is not a label inside a button.
            // SAFETY: Metadata only, as above.
            if self.same(&node, &self.root)?
                || super::approve::pressable(role)
                || unsafe { node.CurrentIsKeyboardFocusable() }.is_ok_and(|v| v.as_bool())
            {
                break;
            }
            // SAFETY: Bounded walk stopping at the pinned root.
            let Ok(parent) = (unsafe { walker.GetParentElement(&node) }) else {
                break;
            };
            node = parent;
        }
        Ok(None)
    }
    pub(super) fn press(
        &mut self,
        req: &Request,
        r: &mut input::Report,
        expected: Option<&Expected>,
    ) -> Check<()> {
        let worker = Worker::start(self)?;
        self.phase(Phase::Find);
        let control = self.control(req, r)?.ok_or(CHANGED)?;
        self.phase(Phase::Check);
        let expected = expected.ok_or(CHANGED)?;
        if !self.same(&control.expected.element, &expected.element)?
            || !self.same(&control.expected.leaf, &expected.leaf)?
        {
            return Err(CHANGED);
        }
        stop::glide(control.point);
        self.let_people_see()?;
        if let Action::Click(Target::Named(ref filter), ..) = req.action {
            mouse::still_matches(&control.expected.leaf, filter)?;
        }
        self.check_element(&control.expected.leaf)?;
        self.under(&control.expected.leaf, &control.expected.element)?;
        if let Action::Click(Target::At(p), ..) = req.action {
            let (h, _) = mouse::window_at(p)?;
            self.native(h)?;
            let leaf = self.element_at(p)?;
            if !self.same(&leaf, &control.expected.leaf)? {
                return Err(CHANGED);
            }
            self.under(&leaf, &control.expected.element)?;
            if let Some(f) = self.plan.as_ref().and_then(|ctx| ctx.over.as_ref()) {
                self.check_over(&leaf, f)?
            }
        }
        mouse::usable(&control.expected.element)?;
        if uia::current_password(&control.expected.element) == Some(true) {
            return Err("password field");
        }
        self.check_element(&control.expected.element)?;
        // The words can be on a label inside a control that has no name.
        self.approve_click(&control.expected.leaf)?;
        self.approve_click(&control.expected.element)?;
        if let Action::Click(Target::At(p), ..) = req.action {
            let (h, _) = mouse::window_at(p)?;
            self.native(h)?;
        }
        self.before_change()?;
        self.phase(Phase::Act);
        self.time()?;
        r.method = Some("control");
        if !worker.run(self, control.call)? {
            return Err(policy::UNKNOWN);
        }
        r.status = "not_verified";
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_boxes_are_never_pressed_through_their_container() {
        for role in [UIA_EditControlTypeId, UIA_DocumentControlTypeId] {
            assert!(field(role))
        }
        for role in [
            UIA_ButtonControlTypeId,
            UIA_TextControlTypeId,
            UIA_ImageControlTypeId,
        ] {
            assert!(!field(role))
        }
    }
}
