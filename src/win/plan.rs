use super::{
    guard::{Client, Element, HOST, Pin, Process, Session},
    initialize, keyboard, mouse, stop,
    uia::Deadline,
    window,
};
use crate::{
    input::{self, Action, Backend, Check, Filter, Phase, Request},
    plan::{self, Conditions, Desktop, Plan, Report, Row, Search, Step, Window},
};
use ::windows::Win32::{
    Foundation::{HWND, RECT},
    UI::{Accessibility::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};
use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

mod approve;
mod press;
mod set;
mod side;
use plan::side::{self as policy, After, Route};
mod look;
mod open;
pub(super) use look::{allowed_frame, observe};
pub(super) use open::Cache;
pub(super) use open::policy::sensitive;
pub(super) use windows::validate_read;
mod shot;
mod windows;
pub(super) use windows::validate_window;
pub(super) use windows::{class, root};
use windows::{describe, pin_window};

pub(super) fn menu_role(role: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_MenuControlTypeId,
        UIA_MenuItemControlTypeId,
        UIA_MenuBarControlTypeId,
    ]
    .contains(&role)
}

struct Found {
    extra: Option<Pin>,
    element: Element,
    description: input::Description,
    tier: u8,
}

pub(super) struct Context {
    pub background: bool,
    side: bool,
    idle_ms: u32,
    owner: Option<Rc<Pin>>,
    pub end: Instant,
    /// Time spent only so that people can follow the pointer.
    pub watched: Duration,
    pub over: Option<Filter>,
    pub typing: bool,
    pub label: crate::panel::Label,
    pub approval: Option<approve::Approval>,
    menu_focus: OnceCell<(Element, Option<Pin>)>,
    fixture: bool,
    navigation_owner: Cell<Option<HWND>>,
    tier: u8,
    candidates: Vec<plan::Candidate>,
    since: Instant,
    current: Phase,
    find: Duration,
    act: Duration,
    verify: Duration,
}

impl Context {
    pub fn phase(&mut self, phase: Phase) {
        let now = Instant::now();
        let elapsed = now - self.since;
        match self.current {
            Phase::Check => {}
            Phase::Find => self.find += elapsed,
            Phase::Act => self.act += elapsed,
            Phase::Verify => self.verify += elapsed,
        }
        self.current = phase;
        self.since = now;
    }
}

struct Windows {
    side: side::State,
    budget: crate::mcp::ImageBudget,
    settings: crate::data::Settings,
    cache: Option<Rc<std::cell::RefCell<Cache>>>,
    control: Option<std::sync::Arc<crate::mcp::Control>>,
    step: Cell<usize>,
    risk: Option<plan::risk::Risk>,
    launch: open::State,
    session: Option<Session>,
    hit: Option<Element>,
    client: Rc<Client>,
    start: Instant,
    required: Option<HWND>,
}

impl Windows {
    fn current(&mut self) -> Check<&mut Session> {
        self.session.as_mut().ok_or("step not pinned")
    }
}

impl Desktop for Windows {
    fn prepare(&mut self, app: &str, step: &Step, row: &mut Row) -> Check<()> {
        self.enter(app, step, row)
    }
    fn after_step(&mut self) {
        self.hold()
    }
    fn finish(&mut self, after: After, done: bool) -> Check<Option<&'static str>> {
        self.end_plan(after, done)
    }
    fn picture(&mut self, app: &str, apps: &[String], sent: bool) -> Check<Option<plan::Picture>> {
        shot::result(self, app, apps, sent)
    }
    fn ask(&mut self) -> Check<()> {
        self.ask_user()
    }
    fn sign_in(&mut self, site: &str) -> Check<()> {
        self.ask_sign_in(site)
    }
    fn progress(&self, n: usize, step: &Step, finished: bool) {
        use crate::panel::Update;
        self.step.set(n);
        if let Some(control) = &self.control {
            control.step.store(n, std::sync::atomic::Ordering::SeqCst);
            if let Some(panel) = control.panel.get() {
                if finished {
                    panel.send(Update::Completed { number: n })
                } else {
                    panel.send(Update::Started { number: n });
                    panel.send(Update::Pointer {
                        label: step.label(),
                    });
                }
            }
        }
    }
    fn begin(&mut self, o: &plan::Open, row: &mut Row) -> Check<()> {
        self.session = None;
        self.hit = None;
        self.begin_open(o, row)
    }
    fn poll(&mut self, o: &plan::Open, row: &mut Row) -> Check<plan::Progress> {
        let progress = self.poll_open(o, row)?;
        if matches!(progress, plan::Progress::Ready(_))
            && o.page.is_some()
            && self.control.is_some()
        {
            self.keep_front()
        }
        Ok(progress)
    }
    fn screenshot(&mut self, apps: &[String], shot: &plan::Shot, row: &mut Row) -> Check<()> {
        let s = self.session.as_ref().ok_or("step not pinned")?;
        let owner;
        let s = if shot.area == plan::shot::Area::Window {
            s.check()?;
            let main = windows::main_window(s.hwnd)?;
            if main == s.hwnd {
                s
            } else {
                owner = shot::for_window(s, main, &self.settings)?;
                &owner
            }
        } else {
            s
        };
        let picture = row.screenshot.insert(plan::Picture {
            area: shot.area,
            ..Default::default()
        });
        shot::fill(
            s,
            apps,
            shot,
            &self.settings,
            self.control.is_some(),
            true,
            picture,
        )?;
        // Bound retained PNGs during execution, not only at serialization.
        if self.control.is_some() && !self.budget.keep(picture.png_bytes) {
            picture.png = None
        }
        Ok(())
    }
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    fn stop(&self) -> Check<()> {
        stop::check()?;
        if policy::expired(
            self.now(),
            self.control
                .as_ref()
                .and_then(|c| c.since.get())
                .map_or(0, |t| t.elapsed().as_millis() as u64),
        ) {
            return Err(plan::TIMEOUT);
        }
        Ok(())
    }
    fn sleep(&mut self, ms: u64) {
        thread::sleep(Duration::from_millis(ms));
        self.hold()
    }
    fn pin(&mut self, app: &str, step: &Step, row: &mut Row) -> Check<()> {
        self.hit = None;
        self.session = None;
        let start = Instant::now();
        let end = self.start + Duration::from_millis(plan::LIMIT);
        let typing = matches!(
            step,
            Step::Input(
                Request {
                    action: Action::Type(..),
                    ..
                },
                _
            )
        );
        let over = if let Step::Input(_, over) = step {
            over.clone()
        } else {
            None
        };
        let deadline = Deadline((start + Duration::from_secs(10)).min(end));
        let background = self.side.background;
        let (hwnd, pid) = if self.control.is_some() {
            let h = self.chosen(app)?;
            (h, windows::pid(h)?)
        } else {
            loop {
                self.checkpoint()?;
                if let Ok(identity) = window::foreground_identity() {
                    break identity;
                }
                if start.elapsed() >= Duration::from_millis(500) {
                    return Err("no foreground window");
                }
                thread::sleep(Duration::from_millis(15))
            }
        };
        if self.required.is_some_and(|h| !side::within(hwnd, h)) {
            return Err("test window lost foreground");
        }
        if !background && keyboard::busy(&[]) {
            return Err("user holds a modifier or mouse button");
        }
        let pin =
            pin_window(hwnd, app, &self.client.automation, deadline.0)?.ok_or(plan::WRONG_APP)?;
        if pin.frame.pid != pid {
            return Err("foreground process changed");
        }
        self.remember(app, &pin)?;
        let ctx = Context {
            background,
            side: self.control.is_some(),
            owner: self.side.roots.get(app).filter(|p| p.hwnd != hwnd).cloned(),
            idle_ms: self.settings.idle_ms,
            end,
            watched: Duration::ZERO,
            over,
            typing,
            label: step.label(),
            approval: self.approval(step),
            fixture: self.required.is_some(),
            navigation_owner: Cell::new(None),
            menu_focus: OnceCell::new(),
            tier: 1,
            candidates: Vec::new(),
            since: start,
            current: Phase::Check,
            find: Duration::ZERO,
            act: Duration::ZERO,
            verify: Duration::ZERO,
        };
        row.window = Some(describe(hwnd, 1));
        self.session = Some(Session::bind(
            pin,
            app,
            self.client.clone(),
            deadline,
            typing.then_some(end),
            Some(ctx),
            false,
        )?);
        Ok(())
    }

    fn input(&mut self, req: &Request, r: &mut input::Report, row: &mut Row) -> Check<()> {
        let route = self.side.route;
        let expected = self.side.expected.clone();
        let session = self.current()?;
        let result = match (&req.action, route) {
            (Action::Set(target, value), _) => session.set_control(target, value, r),
            (_, Route::Control) => session.press(req, r, expected.as_ref()),
            (_, Route::Set) if session.in_background() => {
                session.direct(req, r, expected.as_ref().map(|p| &p.element))
            }
            _ => {
                if matches!(req.action, Action::Click(..) | Action::Drag(_)) {
                    r.method = Some("mouse")
                }
                input::execute(session, req, r)
            }
        };
        session.phase(Phase::Check);
        let mut risk = None;
        if let Some(ctx) = &mut session.plan {
            risk = ctx.approval.as_ref().and_then(|a| a.refused.take());
            row.times.find_ms = ctx.find.as_millis() as u64;
            row.times.act_ms = ctx.act.as_millis() as u64;
            row.times.verify_ms = ctx.verify.as_millis() as u64;
            row.candidates = std::mem::take(&mut ctx.candidates);
            row.window = Some(describe(session.pin.hwnd, ctx.tier));
        }
        if !matches!(
            (&req.action, result),
            (Action::Drag(_), Err(input::RELEASE_FAILED)) | (Action::Set(..), Err(policy::UNKNOWN))
        ) {
            session.time()?;
        }
        let watched = session.plan.as_ref().map(|ctx| ctx.watched);
        self.start += watched.unwrap_or_default();
        let session = self.current()?;
        let target = session.pin.hwnd;
        if matches!(req.action, Action::Set(..))
            && window::foreground_identity().ok() == Some((target, session.pin.frame.pid))
        {
            self.side.foreground = Some(target);
        }
        self.side.last = Some(target);
        if r.events_inserted > 0 {
            self.side.sent = Some(Instant::now());
        }
        if result == Err(policy::ACTIVE) || result == Err(plan::risk::NEEDED) {
            self.side.pending = Some(route);
        }
        self.risk = risk;
        result
    }

    fn search(&mut self, f: &Filter, wait: Option<u64>, row: &mut Row) -> Check<Search> {
        let start = self.start;
        let s = self.current()?;
        if let Some(limit) = wait {
            // Each poll retains the original window pin. Only its search
            // budget is refreshed, bounded by the wait and plan deadlines.
            let ctx = s.plan.as_ref().ok_or("missing plan guard")?;
            s.deadline = Deadline(
                (Instant::now() + Duration::from_secs(10))
                    .min(ctx.end)
                    .min(start + Duration::from_millis(limit)),
            );
        }
        let result = s.search_tiers(f, wait.is_some());
        if wait.is_some() && s.deadline.expired() {
            return Ok(Search::default());
        }
        if let Some(ctx) = &mut s.plan {
            row.candidates = std::mem::take(&mut ctx.candidates)
        }
        let (search, hit) = result?;
        if let Some(hit) = hit {
            row.window = Some(describe(
                hit.extra.as_ref().unwrap_or(&s.pin).hwnd,
                hit.tier,
            ));
            row.target = Some((&hit.description).into());
            self.side.last = row.window.as_ref().map(|w| HWND(w.hwnd as *mut _));
            self.hit = Some(hit.element);
        } else {
            row.target = None
        }
        Ok(search)
    }

    fn inspect(&mut self, c: &Conditions) -> Check<(Option<bool>, Option<String>)> {
        let e = self.hit.take().ok_or("missing target")?;
        let s = self.current()?;
        s.check()?;
        if s.in_background() {
            s.check_element(&e)?;
        }
        let enabled = if c.enabled.is_some() {
            // SAFETY: Live element selected in this pinned session.
            Some(
                unsafe { e.CurrentIsEnabled() }
                    .map_err(|_| "enabled state unavailable")?
                    .as_bool(),
            )
        } else {
            None
        };
        let text = if c.needs_text() {
            Some(s.read_for_expect(&e)?)
        } else {
            None
        };
        s.check()?;
        if s.in_background() {
            s.check_element(&e)?;
        }
        Ok((enabled, text))
    }
}

pub fn run_plan(plan: &Plan, delay: u64) -> Report {
    run_for(plan, delay, None)
}

pub(super) fn run_for(plan: &Plan, delay: u64, required: Option<HWND>) -> Report {
    let run = || -> Check<Report> {
        if plan.steps.iter().any(|s| matches!(s, Step::SignIn(_))) {
            return Err(plan::risk::UNAVAILABLE);
        }
        let _slot = stop::Slot::take()?;
        if plan.apps.iter().any(|a| a.eq_ignore_ascii_case(HOST)) {
            return Err("specify the hosted app, not ApplicationFrameHost.exe");
        }
        if delay > 60 {
            return Err("invalid delay");
        }
        initialize().map_err(|_| "physical pixel DPI awareness unavailable")?;
        thread::sleep(Duration::from_secs(delay));
        let data = if required.is_none() {
            Some(crate::data::Data::local()?)
        } else {
            None
        };
        prepare(plan, required, data.as_ref(), None, None, None)?.run(plan, data.as_ref())
    };
    run().unwrap_or_else(|why| Report::refuse(plan, why))
}

// The caller holds the named plan slot through monitor teardown.
pub(crate) struct Prepared {
    desktop: Windows,
    _monitor: stop::Monitor,
    probe_time: Duration,
}
pub(super) fn prepare(
    plan: &Plan,
    required: Option<HWND>,
    data: Option<&crate::data::Data>,
    control: Option<std::sync::Arc<crate::mcp::Control>>,
    client: Option<Rc<Client>>,
    cache: Option<Rc<std::cell::RefCell<Cache>>>,
) -> Check<Prepared> {
    let settings = if let Some(data) = data {
        data.ready()?;
        data.settings()?
    } else {
        Default::default()
    };
    settings.apps(&plan.apps)?;
    if plan.apps.iter().any(|a| a.eq_ignore_ascii_case(HOST)) {
        return Err("specify the hosted app, not ApplicationFrameHost.exe");
    }
    let _monitor = stop::Monitor::start_for(data.cloned(), control.clone())?;
    stop::check()?;
    let client = match client {
        Some(client) => client,
        None => Client::start(Deadline(Instant::now() + Duration::from_secs(10)))?,
    };
    let desktop = Windows {
        side: side::State::default(),
        budget: Default::default(),
        settings,
        cache,
        control,
        step: Cell::new(0),
        risk: None,
        launch: Default::default(),
        session: None,
        hit: None,
        client,
        start: Instant::now(),
        required,
    };
    Ok(Prepared {
        desktop,
        _monitor,
        probe_time: Duration::ZERO,
    })
}
impl Prepared {
    #[cfg(test)]
    pub(super) fn choose(&mut self, on: &[crate::data::Switch]) {
        use crate::data::Switch;
        self.desktop.settings.in_front = on.contains(&Switch::InFront);
        self.desktop.settings.slow_pointer = on.contains(&Switch::SlowPointer);
    }
    #[cfg(test)]
    pub(super) fn fixture_opened(&mut self, app: &str, h: HWND) -> Check<()> {
        let d = &mut self.desktop;
        if d.required != Some(h) || windows::pid(h)? != std::process::id() {
            return Err("wrong fixture");
        }
        let pin = pin_window(
            h,
            app,
            &d.client.automation,
            d.start + Duration::from_secs(10),
        )?
        .ok_or("fixture missing")?;
        d.remember(app, &pin)?;
        d.opened(pin);
        Ok(())
    }
    pub(super) fn first(&mut self, p: &Plan) -> Check<bool> {
        let d = &mut self.desktop;
        d.start = Instant::now();
        let step = &p.steps[0];
        let app = match step {
            Step::Open(o) => &o.app,
            _ => &p.apps[0],
        };
        d.step.set(1);
        let route = d.probe(app, step, &mut Row::default())?;
        self.probe_time = d.start.elapsed();
        d.side.pending = Some(route);
        Ok(route.front(false))
    }
    pub(super) fn run(mut self, plan: &Plan, data: Option<&crate::data::Data>) -> Check<Report> {
        let d = &mut self.desktop;
        if let Some(data) = data {
            data.ready()?;
            d.settings = data.settings()?;
            d.settings.apps(&plan.apps)?;
        }
        stop::slow_pointer(d.settings.slow_pointer);
        d.start = Instant::now() - self.probe_time;
        d.checkpoint()?;
        Ok(plan::run(plan, d))
    }
}
