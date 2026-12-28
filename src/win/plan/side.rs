use super::*;
use crate::{
    input::{Button, ClickMethod, typing::Method},
    panel::Update,
    win::{service, vault},
};
mod finish;
mod identity;
pub(super) use identity::identity;
use std::collections::HashMap;

const LOST: &str = "pinned window changed or unavailable";
const NOT_FRONT: &str = "could not activate pinned window";
/// The window itself or something it owns.
pub(super) fn within(h: HWND, root: HWND) -> bool {
    h == root || owned_dialog(h, root)
}
fn owned_dialog(mut h: HWND, root: HWND) -> bool {
    // Restoration also runs after a stop, when normal discovery is disabled.
    for _ in 0..64 {
        // SAFETY: Bounded walk of native owners, with no activation.
        let Ok(next) = (unsafe { GetWindow(h, GW_OWNER) }) else {
            return false;
        };
        if next == root {
            return true;
        }
        h = next;
    }
    false
}
struct Saved {
    hwnd: HWND,
    process: Process,
    switches: u64,
}
impl Saved {
    fn front() -> Option<Self> {
        let (hwnd, pid) = window::foreground_identity().ok()?;
        Some(Self {
            hwnd,
            process: Process::open(pid).ok()?,
            switches: stop::switches(),
        })
    }
    fn alive(&self) -> bool {
        windows::pid(self.hwnd) == Ok(self.process.pid)
            && self.process.verify().is_ok()
            && windows::visible(self.hwnd) == Ok(true)
    }
}
pub(super) struct State {
    pub roots: HashMap<String, Rc<Pin>>,
    opened: Vec<Pin>,
    pub last: Option<HWND>,
    pub foreground: Option<HWND>,
    saved: Option<Saved>,
    /// The user's window, for the end of a plan that keeps the front.
    home: Option<Saved>,
    borrowed: bool,
    /// When the front was last handed back, and corrections since then.
    handed: Option<Instant>,
    /// When the plan last sent real keys or clicks.
    pub sent: Option<Instant>,
    settled: usize,
    popped: usize,
    pub pending: Option<Route>,
    pub expected: Option<press::Expected>,
    pub route: Route,
    pub background: bool,
    pub recheck: bool,
}
impl State {
    /// Clicking the card to answer it is not a switch to another window.
    pub fn answered(&mut self) {
        if let Some(saved) = &mut self.saved {
            saved.switches = stop::switches()
        }
    }
}
impl Default for State {
    fn default() -> Self {
        Self {
            roots: Default::default(),
            opened: vec![],
            last: None,
            foreground: None,
            saved: None,
            home: None,
            borrowed: false,
            handed: None,
            sent: None,
            settled: 0,
            popped: 0,
            pending: None,
            expected: None,
            route: Route::Front,
            background: false,
            recheck: false,
        }
    }
}

impl Windows {
    pub(super) fn probe(&mut self, app: &str, step: &Step, row: &mut Row) -> Check<Route> {
        self.side.expected = None;
        let cli = self.control.is_none();
        self.side.background = !cli;
        // Choose even a keyboard-only target before the idle wait. Z order
        // can change while the user finishes working in another window.
        if !cli && !matches!(step, Step::Open(_)) && self.pinned(app).is_none() {
            self.chosen(app)?;
        }
        let mut available = false;
        match step {
            Step::Open(o) if !cli && o.page.is_none() => {
                if let Some(pin) = self.candidate(o)? {
                    available = !self.side.borrowed
                        && window::foreground_identity().ok() == Some((pin.hwnd, pin.frame.pid));
                    self.remember(app, &pin)?;
                }
            }
            Step::Input(req, _) => {
                let click = matches!(req.action, Action::Click(_, Button::Left, 1))
                    && req.click != ClickMethod::Mouse;
                let set = !cli
                    && matches!(&req.action,Action::Type(t,m) if *m==Method::Set || (*m==Method::Auto && t.chars().count()>=100));
                if click || set {
                    self.pin(app, step, row)?;
                    let session = self.current()?;
                    self.side.expected = if click {
                        session
                            .control(req, &mut input::Report::new(req))?
                            .map(|p| p.expected)
                    } else {
                        session.can_set(req).ok().map(press::Expected::direct)
                    };
                    available = self.side.expected.is_some();
                }
            }
            _ => {}
        }
        policy::classify(step, available)
    }
    fn activity(&self, foreground: bool, waiting: bool, keyboard: bool) {
        if let Some(link) = self.control.as_ref().and_then(|c| c.panel.get()) {
            link.send(Update::Activity {
                foreground,
                waiting,
                keyboard,
            });
        }
    }
}
fn same_app(app: &str, pin: Option<&Pin>) -> bool {
    let Ok((h, pid)) = window::foreground_identity() else {
        return true;
    };
    if pin.is_some_and(|p| p.hwnd == h || p.frame.pid == pid) {
        return true;
    }
    let Ok(process) = Process::open(pid) else {
        return false;
    };
    if process.matches(HOST) {
        return windows::enumerate(Some(h), Instant::now() + Duration::from_millis(100)).is_ok_and(
            |children| {
                children.into_iter().any(|h| {
                    windows::pid(h)
                        .and_then(Process::open)
                        .is_ok_and(|p| p.matches(app))
                })
            },
        );
    }
    process.matches(app)
}
impl Windows {
    fn gate(&mut self, app: &str, front: bool, changing: bool, keyboard: bool) -> Check<()> {
        let began = Instant::now();
        let mut waiting = false;
        let mut serial = stop::activity();
        let result = (|| {
            loop {
                stop::check()?;
                self.hold();
                let idle = service::idle()?.is_some_and(|age| age >= self.settings.idle_ms);
                if !policy::wait(front, changing, same_app(app, self.pinned(app)), idle) {
                    break;
                }
                if !waiting {
                    self.activity(front, true, keyboard);
                    waiting = true
                }
                if began.elapsed().as_millis() >= self.settings.idle_wait_ms.into() {
                    return Err(policy::BUSY);
                }
                thread::sleep(Duration::from_millis(15));
                serial = stop::activity();
            }
            Ok(())
        })();
        if waiting {
            self.start += began.elapsed();
        }
        result?;
        if front {
            stop::arm(serial)?;
            self.checkpoint()?;
            if service::idle()?.is_none_or(|age| age < self.settings.idle_ms) {
                return Err(policy::RACED);
            }
        }
        Ok(())
    }
    pub(super) fn enter(&mut self, app: &str, step: &Step, row: &mut Row) -> Check<()> {
        let route = match self.side.pending.take() {
            Some(route) => route,
            None => self.probe(app, step, row)?,
        };
        self.side.route = route;
        if self.control.is_none() {
            if !self.side.borrowed {
                self.side.saved = Saved::front();
                self.side.borrowed = true;
            }
            return Ok(());
        }
        let front = route.front(false);
        self.side.background = !front;
        let recheck = std::mem::take(&mut self.side.recheck);
        match policy::transition(self.side.borrowed, front) {
            policy::Transition::Return if self.settings.in_front => {
                self.let_arrive();
                self.keep_front();
            }
            policy::Transition::Return => {
                self.release();
            }
            policy::Transition::Borrow => {
                self.gate(app, true, true, step.keyboard())?;
                // Unless the plan's own window is there, this is the user's.
                let ours = window::foreground_identity().is_ok_and(|(h, pid)| self.ours(h, pid));
                if !ours || self.side.saved.is_none() {
                    self.side.saved = Saved::front();
                }
                self.side.borrowed = true;
            }
            policy::Transition::Join if recheck => self.gate(app, true, true, step.keyboard())?,
            _ => {}
        }
        if !front {
            self.hold();
            if matches!(route, Route::Control | Route::Set) {
                self.gate(app, false, true, step.keyboard())?;
            }
        }
        self.activity(front, false, step.keyboard());
        if !matches!(step, Step::Open(_)) {
            let h = self.chosen(app)?;
            if front {
                self.activate(h, row)?;
            } else if self.settings.in_front {
                self.show(app, h, step, row)?;
            }
            self.side.last = Some(h);
        }
        self.checkpoint()
    }
    /// Brings the plan's window forward for a step that could also work behind
    /// the user's window. Waits for a pause first, like every front step.
    fn show(&mut self, app: &str, h: HWND, step: &Step, row: &mut Row) -> Check<()> {
        let there = |(f, pid)| windows::pid(h) == Ok(pid) && (within(f, h) || within(h, f));
        if window::foreground_identity().is_ok_and(there) {
            return Ok(());
        }
        self.gate(app, true, true, step.keyboard())?;
        self.side.saved = Saved::front();
        self.side.borrowed = true;
        let shown = self.activate(h, row);
        self.keep_front();
        match shown {
            // The step does not need the front, so it can still work.
            Err(NOT_FRONT) => Ok(()),
            result => result,
        }
    }
    fn activate(&mut self, h: HWND, row: &mut Row) -> Check<()> {
        let pid = windows::pid(h)?;
        self.side.foreground = Some(h);
        if window::foreground_identity().ok() != Some((h, pid)) {
            self.checkpoint()?;
            // SAFETY: Only a foreground route can restore this pinned window.
            if unsafe { IsIconic(h) }.as_bool() {
                let _ = unsafe { ShowWindowAsync(h, SW_RESTORE) };
                self.checkpoint()?;
            }
            if windows::pid(h)? != pid {
                return Err(LOST);
            }
            row.activation_events += keyboard::bring_forward(h, stop::tag());
            let start = Instant::now();
            // Paint, for one, hands the front straight on to its open toolbar.
            while !window::foreground_identity().is_ok_and(|(f, id)| id == pid && within(f, h)) {
                self.checkpoint()?;
                if start.elapsed().as_millis() >= 500 {
                    return Err(NOT_FRONT);
                }
                self.sleep(10)
            }
        }
        Ok(())
    }
    fn ours(&self, h: HWND, pid: u32) -> bool {
        self.side
            .roots
            .values()
            .any(|p| within(h, p.hwnd) && p.frame.pid == pid && p.frame.running())
    }
    /// Ends the foreground part of a plan.
    fn give_back(&mut self) {
        let (Some(saved), Ok((h, pid))) = (&self.side.saved, window::foreground_identity()) else {
            return;
        };
        let used = self.side.foreground.is_some_and(|target| within(h, target));
        if h != saved.hwnd
            && policy::restore(
                saved.alive(),
                used && self.ours(h, pid),
                saved.switches != stop::switches(),
            )
        {
            // The user is idle here, so this may press the unassigned key
            // Windows wants to see. It sends nothing after a stop.
            keyboard::bring_forward(saved.hwnd, stop::tag());
        }
    }
    /// Chrome hides a page from other programs while another window covers it.
    /// So a page the plan opened, or the user just signed in to, stays in
    /// front, and their earlier window comes back when the plan ends.
    pub(super) fn keep_front(&mut self) {
        if let Some(h) = self.side.foreground
            && !window::foreground_identity().is_ok_and(|(h, pid)| self.ours(h, pid))
        {
            keyboard::bring_forward(h, stop::tag());
        }
        // The second time, the plan's own window was in front already.
        let saved = self.side.saved.take();
        let theirs = saved.filter(|s| !self.ours(s.hwnd, s.process.pid));
        self.side.home = theirs.or(self.side.home.take());
        self.side.saved = Saved::front();
        // Reading and mouse-free clicks go on while the user moves the mouse.
        stop::background(true);
        if let Some(home) = &mut self.side.home {
            home.switches = stop::switches()
        }
        self.side.borrowed = false;
    }
    /// Only if the page is still in front and the user did not click anything
    /// since. Never adds a key while they may be typing.
    fn go_home(&mut self) {
        let Some(home) = self.side.home.take() else {
            return;
        };
        let ours = window::foreground_identity().is_ok_and(|(h, pid)| self.ours(h, pid));
        if policy::restore(home.alive(), ours, home.switches != stop::switches())
            && service::idle().is_ok_and(|age| age.is_some_and(|ms| ms >= 300))
        {
            keyboard::bring_forward(home.hwnd, stop::tag());
        }
    }
    /// An app handles keys a moment after they were sent. Chrome drops a
    /// shortcut like F5 if its window has lost the front by then.
    fn let_arrive(&mut self) {
        let Some(sent) = self.side.sent.take() else {
            return;
        };
        while sent.elapsed() < Duration::from_millis(300)
            && stop::check().is_ok()
            && window::foreground_identity().is_ok_and(|(h, pid)| self.ours(h, pid))
        {
            thread::sleep(Duration::from_millis(15));
        }
    }
    pub(super) fn release(&mut self) {
        self.let_arrive();
        self.give_back();
        self.side.borrowed = false;
        self.side.handed = Some(Instant::now());
        self.side.settled = 0;
        stop::background(true);
    }
    /// Keeps the user's window in front while the plan works behind it. An app
    /// that is still starting can come forward long after its window was ready.
    pub(super) fn hold(&mut self) {
        if self.control.is_none() || self.side.borrowed {
            return;
        }
        let Ok((h, pid)) = window::foreground_identity() else {
            return;
        };
        let switches = stop::switches();
        if !self.ours(h, pid) {
            let known = self.side.saved.as_ref().is_some_and(|s| {
                s.hwnd == h && s.switches == switches
                    // Another window of the plan's app that came up by itself,
                    // like the inner window of a packaged app, is not the user's.
                    || s.hwnd != h
                        && s.switches == switches
                        && self
                            .side
                            .roots
                            .iter()
                            .any(|(app, pin)| same_app(app, Some(pin)))
            });
            if !known {
                self.side.saved = Saved::front()
            }
            return;
        }
        let settling = self
            .side
            .handed
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        let earlier = if settling {
            self.side.settled
        } else {
            self.side.popped
        };
        let Some(saved) = &self.side.saved else {
            return;
        };
        if !policy::again(settling, earlier)
            || !policy::restore(saved.alive(), true, saved.switches != switches)
        {
            return;
        }
        if settling {
            keyboard::bring_forward(saved.hwnd, stop::tag());
            self.side.settled += 1;
        } else {
            // SAFETY: Best effort. The user may be typing, so never add a key.
            let _ = unsafe { SetForegroundWindow(saved.hwnd) };
            self.side.popped += 1;
        }
    }
    /// A plan that ends right after starting an app waits for it to settle. An
    /// old-style control can also come forward just after it was pressed, when
    /// the user's window belongs to the same program.
    pub(super) fn settle(&mut self) {
        let start = Instant::now();
        let pressed = matches!(self.side.route, Route::Control | Route::Set);
        let handed = |t: Instant| t.elapsed() < Duration::from_secs(1);
        while (!self.side.opened.is_empty() && self.side.handed.is_some_and(handed)
            || pressed && start.elapsed() < Duration::from_millis(150))
            && stop::check().is_ok()
        {
            self.hold();
            thread::sleep(Duration::from_millis(15));
        }
    }
}
