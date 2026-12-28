use super::*;
pub(in crate::win::plan) fn identity(old: &Pin, new: &Pin, client: &IUIAutomation) -> Check<()> {
    // SAFETY: Both roots belong to the same MTA client.
    if old.hwnd != new.hwnd
        || !old.frame.same(&new.frame)
        || old.host_child != new.host_child
        || !match (&old.content, &new.content) {
            (None, None) => true,
            (Some(a), Some(b)) => a.same(b),
            _ => false,
        }
        || !unsafe { client.CompareElements(&old.root, &new.root) }.is_ok_and(|b| b.as_bool())
    {
        return Err(LOST);
    }
    Ok(())
}
impl Session {
    pub(in crate::win::plan) fn verify_root(&self, pin: &Pin) -> Check<()> {
        windows::validate_window(pin)?;
        pin.frame.verify()?;
        if let Some(p) = &pin.content {
            p.verify()?;
        }
        vault::check(pin.hwnd, &pin.frame.path)?;
        // SAFETY: Resolve the current root from the original top-level handle.
        let current = unsafe { self.automation.ElementFromHandle(pin.hwnd) }.map_err(|_| LOST)?;
        if !self.same(&current, &pin.root)? {
            return Err(LOST);
        }
        windows::validate_window(pin)
    }
    pub(in crate::win) fn check_background(&self) -> Check<()> {
        if let Some(owner) = self.plan.as_ref().and_then(|c| c.owner.as_ref()) {
            windows::validate_read(owner)?;
            owner.frame.verify()?;
            if !windows::owned(self.hwnd, owner.hwnd)? {
                return Err(LOST);
            }
        }
        if let Some(owner) = &self.anchor {
            self.verify_root(owner)?;
            if !self.related(self.hwnd)? {
                return Err(LOST);
            }
        }
        self.verify_root(&self.pin)
    }
    pub(in crate::win::plan) fn before_change(&self) -> Check<()> {
        if let Some(ctx) = &self.plan
            && ctx.background
            && same_app(&self.app, Some(&self.pin))
            && service::idle()?.is_none_or(|age| age < ctx.idle_ms)
        {
            return Err(policy::ACTIVE);
        }
        self.time()
    }
    pub(in crate::win) fn check_element(&self, e: &Element) -> Check<()> {
        self.element_in(&self.pin, e)?;
        self.check()
    }
    pub(in crate::win::plan) fn element_in(&self, pin: &Pin, e: &Element) -> Check<()> {
        self.under(e, &pin.root)?;
        // SAFETY: Current metadata from this session, including virtual controls.
        let (pid, h) = unsafe { (e.CurrentProcessId(), e.CurrentNativeWindowHandle()) };
        let expected = pin.content.as_ref().unwrap_or(&pin.frame).pid;
        let h = h.map_err(|_| LOST)?;
        if pid.map_err(|_| LOST)? as u32 != expected
            || (!h.0.is_null() && (windows::root(h) != pin.hwnd || windows::pid(h)? != expected))
        {
            return Err(LOST);
        }
        Ok(())
    }
}

impl Windows {
    pub(in crate::win::plan) fn pinned(&self, app: &str) -> Option<&Pin> {
        self.side.roots.get(app).map(Rc::as_ref)
    }
    pub(in crate::win::plan) fn remember(&mut self, app: &str, pin: &Pin) -> Check<()> {
        if let Some(old) = self.pinned(app)
            && self.control.is_some()
        {
            if old.hwnd == pin.hwnd {
                identity(old, pin, &self.client.automation)?
            } else if !windows::owned(pin.hwnd, old.hwnd)? {
                return Err(LOST);
            }
        } else {
            let end = self.start + Duration::from_millis(plan::LIMIT);
            let new = self.main_pin(pin.hwnd, app, end)?.ok_or(LOST)?;
            if new.hwnd == pin.hwnd {
                identity(pin, &new, &self.client.automation)?;
            }
            self.side.roots.insert(app.to_owned(), Rc::new(new));
        }
        self.side.last = Some(pin.hwnd);
        Ok(())
    }
    /// Pins the app's main window, also when one of its popups was found first.
    fn main_pin(&self, h: HWND, app: &str, end: Instant) -> Check<Option<Pin>> {
        let main = windows::main_window(h)?;
        if main != h
            && let Some(pin) = windows::match_window(main, app, &self.client.automation, end)?
        {
            return Ok(Some(pin));
        }
        windows::match_window(h, app, &self.client.automation, end)
    }
    /// Where the plan works now: the main window, a dialog that blocks it, or
    /// a toolbar or drop-down of it that is in front.
    pub(in crate::win::plan) fn working(&self, app: &str, main: HWND, end: Instant) -> Check<HWND> {
        let ours = |h: HWND| -> Check<bool> {
            Ok(h != main
                && windows::owned(h, main)?
                && windows::visible(h)?
                && pin_window(h, app, &self.client.automation, end)?.is_some())
        };
        if windows::enabled(main) {
            return Ok(match window::foreground_identity() {
                Ok((front, _)) if ours(front).unwrap_or(false) => front,
                _ => main,
            });
        }
        // A disabled owner can have a modal dialog. Never guess between dialogs.
        let mut dialog = None;
        for h in windows::enumerate(None, end)? {
            if ours(h)? && dialog.replace(h).is_some() {
                return Err("ambiguous owned windows");
            }
        }
        dialog.ok_or(LOST)
    }
    pub(in crate::win::plan) fn opened(&mut self, pin: Pin) {
        self.side.opened.push(pin)
    }
    pub(in crate::win::plan) fn chosen(&mut self, app: &str) -> Check<HWND> {
        let end = self.start + Duration::from_millis(plan::LIMIT);
        if let Some(old) = self.pinned(app) {
            let pin =
                windows::match_window(old.hwnd, app, &self.client.automation, end)?.ok_or(LOST)?;
            identity(old, &pin, &self.client.automation)?;
            if !windows::shown(old.hwnd, true)? {
                return Err(LOST);
            }
            return self.working(app, old.hwnd, end);
        }
        for h in windows::enumerate(None, end)? {
            if self.required.is_some_and(|r| r != h) || !windows::shown(h, true).unwrap_or(false) {
                continue;
            }
            let Ok(process) = windows::pid(h).and_then(Process::open) else {
                continue;
            };
            if !process.matches(app) && !process.matches(HOST) {
                continue;
            }
            if windows::match_window(h, app, &self.client.automation, end)?.is_some()
                && let Some(pin) = self.main_pin(h, app, end)?
            {
                let main = pin.hwnd;
                self.side.roots.insert(app.to_owned(), Rc::new(pin));
                return self.working(app, main, end);
            }
        }
        Err("no window for plan app")
    }
}
