use super::*;
use ::windows::Win32::Foundation::{LPARAM, WPARAM};
impl Windows {
    pub(in crate::win::plan) fn end_plan(
        &mut self,
        after: After,
        done: bool,
    ) -> Check<Option<&'static str>> {
        // Once a page is closed, its program can put another of its own windows
        // in front, so the user's window has to be back before that.
        if done && after.destructive() && self.side.home.is_some() {
            self.let_arrive();
            self.go_home();
        }
        let result = self.apply_after(after, done);
        if !done || after != After::Stay || result.is_err() {
            if self.side.borrowed {
                self.release()
            }
            // The end may correct the front once more, whatever happened before.
            self.side.popped = 0;
            self.hold();
            // Minimized and closed windows cannot come forward again.
            if done && !after.destructive() && self.control.is_some() {
                self.settle()
            }
            self.go_home();
        }
        result
    }
    fn apply_after(&mut self, after: After, done: bool) -> Check<Option<&'static str>> {
        let Some(h) = self.side.last else {
            return Ok(None);
        };
        let opened = self.side.opened.iter().position(|pin| pin.hwnd == h);
        let action = policy::ending(after, done, opened.is_some());
        if action == After::Back {
            return Ok(
                (done && after.destructive()).then_some("skipped, plan did not open this window")
            );
        }
        // A toolbar of the same window can hold the front instead.
        if action == After::Stay
            && window::foreground_identity()
                .is_ok_and(|(f, pid)| f != h && (within(f, h) || within(h, f)) && self.ours(f, pid))
        {
            return Ok(Some("stayed"));
        }
        let app = if let Some((app, _)) = self.side.roots.iter().find(|(_, p)| p.hwnd == h) {
            app.clone()
        } else if let Some(s) = self.session.as_ref().filter(|s| s.hwnd == h) {
            s.app.clone()
        } else {
            return Ok(Some("skipped, last window changed"));
        };
        let pid = windows::pid(h)?;
        if self.control.is_some()
            && !self.side.borrowed
            && (action != After::Stay || window::foreground_identity().ok() != Some((h, pid)))
        {
            if let Err(why) = self.gate(&app, action == After::Stay, true, true) {
                return policy::unfinished(why).map(Some).ok_or(why);
            }
            self.activity(action == After::Stay, false, true);
        }
        self.checkpoint()?;
        let pin = pin_window(
            h,
            &app,
            &self.client.automation,
            self.start + Duration::from_millis(plan::LIMIT),
        )?
        .ok_or(LOST)?;
        let root = self.pinned(&app).ok_or(LOST)?;
        let original = if root.hwnd == h {
            root
        } else {
            if !windows::owned(h, root.hwnd)? {
                return Err(LOST);
            }
            windows::validate_read(root)?;
            &self.session.as_ref().ok_or(LOST)?.pin
        };
        identity(original, &pin, &self.client.automation)?;
        if action.destructive() {
            let original = self.side.opened.get(opened.ok_or(LOST)?).ok_or(LOST)?;
            identity(original, &pin, &self.client.automation)?;
        }
        self.checkpoint()?;
        if action.destructive()
            && self.control.is_some()
            && !self.side.borrowed
            && same_app(&app, Some(&pin))
            && service::idle()?.is_none_or(|age| age < self.settings.idle_ms)
        {
            return Ok(Some("skipped, user resumed work in the target app"));
        }
        match action {
            After::Stay => {
                // Otherwise hold() takes this for a window that came up by
                // itself and puts the user's window back in front.
                self.side.borrowed = true;
                match self.activate(h, &mut Row::default()) {
                    // Every step is done. Losing the front afterwards is no failure.
                    Err(NOT_FRONT) => Ok(Some("another window is in front")),
                    result => result.map(|_| Some("stayed")),
                }
            }
            After::Minimize => {
                // SAFETY: Exact newly opened window, never its owner or process.
                unsafe { ShowWindowAsync(h, SW_MINIMIZE) }
                    .ok()
                    .map_err(|_| "minimize request failed")?;
                Ok(Some("minimize requested"))
            }
            After::Close => {
                // SAFETY: One asynchronous request, with no borrowed memory.
                unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0)) }
                    .map_err(|_| "close request failed")?;
                let start = Instant::now();
                while windows::pid(h) == Ok(pid) && start.elapsed().as_millis() < 2000 {
                    self.checkpoint()?;
                    self.sleep(
                        2000u64
                            .saturating_sub(start.elapsed().as_millis() as u64)
                            .min(15),
                    )
                }
                Ok(Some(policy::close_result(windows::pid(h) != Ok(pid))))
            }
            After::Back => Ok(None),
        }
    }
}
