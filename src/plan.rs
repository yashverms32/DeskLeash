//! Plan policy. All time and desktop access goes through Desktop.
mod page;
mod parse;
pub(crate) use page::Page;
pub(crate) mod side;
pub(crate) use side::After;
pub(crate) mod risk;
mod sentences;
pub(crate) use parse::read_mcp;
pub use parse::{command, read, read_with_shots};
pub(crate) mod shot;
pub use shot::Mapping;
pub(crate) use shot::{Picture, Shot};
pub(crate) mod events;
#[cfg(test)]
mod tests;

use crate::input::{self, Action, Check, Filter, Request};
use serde::Serialize;

pub struct Plan {
    pub(crate) after: After,
    pub(crate) picture: bool,
    pub(crate) apps: Vec<String>,
    show_app: bool,
    pub(crate) steps: Vec<Step>,
}

pub(crate) enum Step {
    Open(Open),
    Screenshot(Shot),
    Input(Request, Option<Filter>),
    Wait(Filter, bool, u64),
    Expect(Filter, Conditions),
    /// The user signs in. Holds only the name of the site.
    SignIn(String),
}

pub(crate) struct Open {
    pub app: String,
    pub start_name: Option<String>,
    pub page: Option<Page>,
    pub timeout: u64,
}

#[derive(Default, Serialize)]
pub(crate) struct Opening {
    pub opened: bool,
    pub outcome: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub start_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<u32>,
    #[serde(skip)]
    pub launched_pid: Option<u32>,
}

pub(crate) struct Conditions {
    pub enabled: Option<bool>,
    pub text_contains: Option<String>,
    pub text_equals: Option<String>,
}

impl Conditions {
    pub fn needs_text(&self) -> bool {
        self.text_contains.is_some() || self.text_equals.is_some()
    }
    fn check(&self, enabled: Option<bool>, text: Option<String>) -> Check<()> {
        if self.enabled.is_some() && self.enabled != enabled {
            return Err("enabled condition failed");
        }
        if self.needs_text() {
            let value = text.ok_or("safe text unavailable")?;
            if self
                .text_contains
                .as_ref()
                .is_some_and(|s| !value.contains(s))
                || self.text_equals.as_ref().is_some_and(|s| *s != value)
            {
                return Err("text condition failed");
            }
        }
        Ok(())
    }
}

#[derive(Default, Serialize, Clone, Debug)]
pub(crate) struct Window {
    pub title: &'static str,
    pub class: String,
    pub hwnd: usize,
    pub tier: u8,
}

#[derive(Default, Serialize, Debug)]
pub(crate) struct Target {
    pub role: String,
    pub bounds: Option<[i32; 4]>,
    pub point: Option<input::Point>,
}

// Deliberately allow-list output fields. Titles, names and automation IDs
// can all mirror editable text, including after a successful edit.
impl From<&input::Description> for Target {
    fn from(d: &input::Description) -> Self {
        Self {
            role: d.role.clone(),
            bounds: d.bounds,
            point: None,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Candidate {
    pub window: Window,
    pub target: Target,
}

fn location(window: Option<&Window>, target: Option<&Target>) -> String {
    let mut label = String::new();
    if let Some(w) = window {
        label.push_str(&format!(
            " tier={} hwnd={:#x} class={:?} title={}",
            w.tier, w.hwnd, w.class, w.title
        ));
    }
    if let Some(t) = target {
        label.push_str(&format!(" target={}", t.role));
        if let Some(rect) = t.bounds {
            label.push_str(&format!(" bounds={rect:?}"))
        }
        if let Some(p) = t.point {
            label.push_str(&format!(" at={},{}", p.x, p.y))
        }
    }
    label
}

#[derive(Default, Serialize, Debug)]
pub(crate) struct Times {
    pub find_ms: u64,
    pub check_ms: u64,
    pub act_ms: u64,
    pub verify_ms: u64,
    pub wait_ms: u64,
    pub total_ms: u64,
}

#[derive(Default, Serialize)]
pub(crate) struct Row {
    #[serde(skip_serializing_if = "Option::is_none")]
    app: Option<String>,
    #[serde(flatten)]
    pub opening: Option<Opening>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<Picture>,
    number: usize,
    action: &'static str,
    status: &'static str,
    reason: Option<&'static str>,
    pub target: Option<Target>,
    pub window: Option<Window>,
    pub candidates: Vec<Candidate>,
    characters_requested: usize,
    characters_typed: usize,
    #[serde(skip_serializing_if = "input::is_zero")]
    resent: usize,
    #[serde(skip_serializing_if = "input::is_zero")]
    pub activation_events: usize,
    pub events_inserted: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    method: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    direct_set: Option<bool>,
    pointer_moved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(skip)]
    set_started: bool,
    pub times: Times,
}

impl Row {
    fn new(number: usize, step: &Step) -> Self {
        let (action, characters_requested) = match step {
            Step::Open(_) => ("open", 0),
            Step::Screenshot(_) => ("screenshot", 0),
            Step::Wait(..) => ("wait", 0),
            Step::Expect(..) => ("expect", 0),
            Step::SignIn(_) => ("sign_in", 0),
            Step::Input(req, _) => {
                let r = input::Report::new(req);
                (r.action, r.characters_requested)
            }
        };
        Self {
            number,
            opening: (action == "open").then(Opening::default),
            action,
            status: "not_run",
            direct_set: (action == "type").then_some(false),
            characters_requested,
            ..Self::default()
        }
    }
    fn sent(&self) -> bool {
        self.activation_events > 0
            || self.method == Some("control")
            || self.direct_set == Some(true)
            || self.action != "drag" && self.pointer_moved
            || self.set_started
            || self.events_inserted > 0
    }
}

#[derive(Serialize)]
pub struct Report {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) picture: Option<Picture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) picture_error: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<&'static str>,
    pub status: &'static str,
    stopped_at: Option<usize>,
    pub(crate) reason: Option<&'static str>,
    total_ms: u64,
    steps_done: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    opened: Option<bool>,
    input_sent: bool,
    steps: Vec<Row>,
}

impl Report {
    pub(crate) fn new(plan: &Plan) -> Self {
        let mut app = &plan.apps[0];
        Self {
            picture: None,
            picture_error: None,
            status: "done",
            after: None,
            stopped_at: None,
            reason: None,
            total_ms: 0,
            steps_done: 0,
            opened: plan
                .steps
                .iter()
                .any(|s| matches!(s, Step::Open(_)))
                .then_some(false),
            input_sent: false,
            steps: plan
                .steps
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    if let Step::Open(o) = s {
                        app = &o.app
                    }
                    let mut row = Row::new(i + 1, s);
                    row.app = plan.show_app.then(|| app.clone());
                    row
                })
                .collect(),
        }
    }
    pub(crate) fn refuse(plan: &Plan, why: &'static str) -> Self {
        Self {
            status: "refused",
            reason: Some(why),
            ..Self::new(plan)
        }
    }
    #[cfg(test)]
    pub(crate) fn opened_window(&self) -> Option<usize> {
        Some(self.steps.first()?.window.as_ref()?.hwnd)
    }
    /// Mapping for a successfully encoded one-based screenshot step.
    pub fn mapping(&self, number: usize) -> Option<Mapping> {
        let shot = self
            .steps
            .get(number.checked_sub(1)?)?
            .screenshot
            .as_ref()?;
        (shot.png_bytes > 0).then_some(shot.mapping)
    }

    /// Step numbers start at one. PNGs are never serialized.
    pub fn png(&self, number: usize) -> Option<&[u8]> {
        self.steps
            .get(number.checked_sub(1)?)?
            .screenshot
            .as_ref()?
            .png
            .as_deref()
    }

    pub(crate) fn pictures(&self) -> impl Iterator<Item = (usize, &Picture)> {
        self.steps
            .iter()
            .filter_map(|row| Some((row.number, row.screenshot.as_ref()?)))
    }
    #[cfg(test)]
    pub(crate) fn fake_image(&mut self, i: usize, png: Vec<u8>) {
        self.steps[i].screenshot = Some(Picture {
            png_bytes: png.len(),
            png: Some(png),
            ..Default::default()
        })
    }
    pub(crate) fn compact(&self) -> Check<String> {
        let mut s = format!(
            "{} total_ms={} steps_done={} input_sent={}",
            self.status, self.total_ms, self.steps_done, self.input_sent
        );
        if let Some(reason) = self.reason {
            s.push_str(&format!(" reason={reason}"))
        }
        if let Some(after) = self.after {
            s.push_str(&format!(" after={after}"))
        }
        for row in &self.steps {
            if row.status == "not_run" {
                break;
            }
            s.push_str(&format!(
                "\n{} {} {} {}ms",
                row.number, row.action, row.status, row.times.total_ms
            ));
            if let Some(reason) = row.reason {
                s.push_str(&format!(" {reason}"))
            }
            if let Some(method) = row.method {
                s.push_str(&format!(" method={method}"))
            }
            if let Some(value) = &row.value {
                s.push_str(&format!(" value={value:?}"));
            }
            if row.action == "type" {
                s.push_str(&format!(
                    " {}/{} chars",
                    row.characters_typed, row.characters_requested
                ))
            }
            if let Some(o) = &row.opening {
                s.push_str(&format!(" opened={}", o.opened));
                if let Some(outcome) = o.outcome {
                    s.push_str(&format!(" {outcome}"))
                }
                if !o.start_names.is_empty() {
                    s.push_str(&format!(" choices={:?}", o.start_names))
                }
                if let Some(e) = &o.error {
                    s.push_str(&format!(" {e}"))
                }
            }
            if let Some(p) = &row.screenshot
                && p.png_bytes > 0
            {
                let mapping =
                    serde_json::to_string(&p.mapping).map_err(|_| "cannot render mapping")?;
                s.push_str(&format!(" mapping={mapping} unchecked={}", p.unchecked));
                if p.popups_missing != 0 {
                    s.push_str(&format!(" popups_missing={}", p.popups_missing))
                }
            }
        }
        if let Some(p) = &self.picture {
            let mapping = serde_json::to_string(&p.mapping).map_err(|_| "cannot render mapping")?;
            s.push_str(&format!(
                "\npicture mapping={mapping} unchecked={}",
                p.unchecked
            ));
            if p.popups_missing != 0 {
                s.push_str(&format!(" popups_missing={}", p.popups_missing));
            }
            s.push_str(&format!(" ms={}", p.ms));
        }
        if let Some(why) = self.picture_error {
            s.push_str(&format!("\npicture=unavailable: {why}"));
        }
        Ok(s)
    }
    pub fn render(&self, json: bool) -> Check<String> {
        if json {
            return serde_json::to_string(self).map_err(|_| "cannot serialize plan report");
        }
        let mut s = format!(
            "{} stopped_at={} reason={} total_ms={} steps_done={} input_sent={}",
            self.status,
            self.stopped_at
                .map_or_else(|| "-".into(), |n| n.to_string()),
            self.reason.unwrap_or("-"),
            self.total_ms,
            self.steps_done,
            self.input_sent
        );
        if let Some(opened) = self.opened {
            s.push_str(&format!(" opened={opened}"))
        }
        if let Some(after) = self.after {
            s.push_str(&format!(" after={after}"))
        }
        for r in &self.steps {
            let t = &r.times;
            s.push_str(&format!(
                "\n{} {} {} reason={} characters={}/{} events_inserted={} pointer_moved={}",
                r.number,
                r.action,
                r.status,
                r.reason.unwrap_or("-"),
                r.characters_typed,
                r.characters_requested,
                r.events_inserted,
                r.pointer_moved
            ));
            if let Some(app) = &r.app {
                s.push_str(&format!(" app={app:?}"))
            }
            if let Some(value) = &r.value {
                s.push_str(&format!(" value={value:?}"));
            }
            if let Some(o) = &r.opening {
                s.push_str(&format!(
                    " opened={} outcome={}",
                    o.opened,
                    o.outcome.unwrap_or("-")
                ));
                if let Some(error) = &o.error {
                    s.push_str(&format!(" error={error:?}"))
                }
                if let Some(code) = o.exit_code {
                    s.push_str(&format!(" (exit code {code})"))
                }
                if !o.start_names.is_empty() {
                    s.push_str(&format!(" start_names={:?}", o.start_names))
                }
            }
            if let Some(p) = &r.screenshot {
                s.push_str(&format!(
                    " screenshot={}",
                    serde_json::to_string(p).map_err(|_| "cannot render screenshot")?
                ))
            }
            if r.action == "click"
                && let Some(method) = r.method
            {
                s.push_str(&format!(" method={method}"))
            }
            if let Some(direct_set) = r.direct_set {
                s.push_str(&format!(
                    " method={} direct_set={}",
                    r.method.unwrap_or("-"),
                    direct_set
                ))
            }
            if r.resent > 0 {
                s.push_str(&format!(" resent={}", r.resent))
            }
            s.push_str(&location(r.window.as_ref(), r.target.as_ref()));
            s.push_str(&format!(
                "\n  find_ms={} check_ms={} act_ms={} verify_ms={} wait_ms={} total_ms={}",
                t.find_ms, t.check_ms, t.act_ms, t.verify_ms, t.wait_ms, t.total_ms
            ));
            for c in &r.candidates {
                s.push_str("\n  candidate");
                s.push_str(&location(Some(&c.window), Some(&c.target)));
            }
        }
        Ok(s)
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Search {
    pub count: usize,
    pub complete: bool,
}

pub(crate) fn tiers(mut scan: impl FnMut(u8) -> Check<Search>) -> Check<Search> {
    let first = scan(1)?;
    if first.count == 0 && first.complete {
        scan(2)
    } else {
        Ok(first)
    }
}

pub(crate) fn menu_allowed(typing: bool, active: bool, safe_capture: bool) -> Check<()> {
    if typing && active {
        return Err("cannot type while a menu is active");
    }
    if !safe_capture {
        return Err("unrelated mouse capture active");
    }
    Ok(())
}

pub(crate) const LIMIT: u64 = 60_000;
pub(crate) const TIMEOUT: &str = "plan deadline exceeded";
pub(crate) const WRONG_APP: &str = "foreground process does not match plan app";

pub(crate) enum Progress {
    Ready(Window),
    Background,
    Pending(Option<u32>),
}
pub(crate) trait Desktop {
    fn prepare(&mut self, _app: &str, _step: &Step, _row: &mut Row) -> Check<()> {
        Ok(())
    }
    fn after_step(&mut self) {}
    fn picture(&mut self, _app: &str, _apps: &[String], _sent: bool) -> Check<Option<Picture>> {
        Ok(None)
    }
    fn finish(&mut self, _after: After, _done: bool) -> Check<Option<&'static str>> {
        Ok(None)
    }
    fn progress(&self, _number: usize, _step: &Step, _finished: bool) {}
    /// Puts the refused part of the current step to the user.
    fn ask(&mut self) -> Check<()> {
        Err(risk::NEEDED)
    }
    /// Hands the window to the user until they have signed in.
    fn sign_in(&mut self, _site: &str) -> Check<()> {
        Err(risk::UNAVAILABLE)
    }
    fn begin(&mut self, open: &Open, row: &mut Row) -> Check<()>;
    fn poll(&mut self, open: &Open, row: &mut Row) -> Check<Progress>;
    fn screenshot(&mut self, apps: &[String], shot: &Shot, row: &mut Row) -> Check<()>;
    fn now(&self) -> u64;
    fn stop(&self) -> Check<()>;
    fn sleep(&mut self, ms: u64);
    fn pin(&mut self, app: &str, step: &Step, row: &mut Row) -> Check<()>;
    fn input(&mut self, req: &Request, r: &mut input::Report, row: &mut Row) -> Check<()>;
    fn search(&mut self, f: &Filter, wait: Option<u64>, row: &mut Row) -> Check<Search>;
    fn inspect(&mut self, c: &Conditions) -> Check<(Option<bool>, Option<String>)>;

    fn checkpoint(&self) -> Check<()> {
        self.stop()?;
        if self.now() >= LIMIT {
            Err(TIMEOUT)
        } else {
            Ok(())
        }
    }
}

// The previous step may still be opening a dialog when a wait begins. A wait
// sends no input, so it can safely follow the app to its new front window.
// Another app in front still ends the plan.
fn follow(d: &mut impl Desktop, app: &str, step: &Step, row: &mut Row) -> Check<bool> {
    match d.pin(app, step, row) {
        Ok(()) => Ok(true),
        Err(WRONG_APP) => Err(WRONG_APP),
        // The window may be half open or closing. Try again on the next poll.
        Err(_) => Ok(false),
    }
}

fn wait(d: &mut impl Desktop, app: &str, step: &Step, row: &mut Row) -> Check<()> {
    let Step::Wait(f, gone, timeout) = step else {
        return Err("not a wait step");
    };
    let (gone, timeout) = (*gone, *timeout);
    let end = d.now() + timeout;
    let mut pinned = true;
    let mut searched = false;
    loop {
        d.checkpoint()?;
        if !pinned {
            pinned = follow(d, app, step, row)?;
            d.checkpoint()?;
        }
        let start = d.now();
        let search = if pinned {
            d.search(f, Some(if timeout == 0 { LIMIT } else { end }), row)
        } else {
            Ok(Search::default())
        };
        let cost = d.now() - start;
        row.times.find_ms += cost;
        d.checkpoint()?;
        let result = search?;
        // A complete search proves the front window did not change.
        pinned = result.complete;
        // The last search is often cut short by the timeout itself.
        searched |= result.complete;
        let ready = if gone {
            result.complete && result.count == 0
        } else {
            result.count > 0
        };
        if ready && (timeout == 0 || d.now() <= end) {
            return Ok(());
        }
        // Give slow providers breathing room. Sleep in short cancellable slices.
        let next = (d.now() + cost.clamp(70, 500)).min(end).min(LIMIT);
        while d.now() < next {
            d.checkpoint()?;
            let before = d.now();
            d.sleep(next.saturating_sub(before).min(15));
            row.times.wait_ms += d.now() - before;
        }
        d.checkpoint()?;
        if d.now() >= end {
            return Err(if searched {
                "wait timed out"
            } else {
                "wait timed out, search incomplete"
            });
        }
    }
}

// Dispatch exactly once. Even an exited launcher can hand off to another PID.
fn open(d: &mut impl Desktop, o: &Open, row: &mut Row) -> Check<()> {
    d.begin(o, row)?;
    let start = d.now();
    let end = (start + o.timeout).min(LIMIT);
    loop {
        d.checkpoint()?;
        let result = d.poll(o, row);
        let info = row.opening.as_mut().ok_or("missing open report")?;
        row.times.wait_ms = d.now() - start;
        d.checkpoint()?;
        let state = result?;
        if let Progress::Ready(window) = state {
            row.window = Some(window);
            info.outcome = Some(if info.opened { "launched" } else { "activated" });
            return Ok(());
        }
        if d.now() >= end {
            if !info.opened {
                return Err("could not activate foreground window");
            }
            return Err(match state {
                Progress::Background => "started but another app is in front",
                Progress::Pending(Some(code)) => {
                    info.exit_code = Some(code);
                    "exited immediately"
                }
                _ => "started but no window appeared",
            });
        }
        let next = (d.now() + 80).min(end);
        while d.now() < next {
            d.checkpoint()?;
            d.sleep(next.saturating_sub(d.now()).min(15));
            row.times.wait_ms = d.now() - start;
        }
    }
}

fn execute(
    d: &mut impl Desktop,
    plan: &Plan,
    app: &str,
    step: &Step,
    row: &mut Row,
    sign_in: &mut bool,
) -> Check<()> {
    d.checkpoint()?;
    d.prepare(app, step, row)?;
    if !matches!(step, Step::Open(_)) {
        d.pin(app, step, row)?;
    }
    d.checkpoint()?;
    match step {
        Step::Open(o) => open(d, o, row),
        Step::Screenshot(shot) => d.screenshot(&plan.apps, shot, row),
        Step::Wait(..) => wait(d, app, step, row),
        Step::SignIn(site) => {
            *sign_in = true;
            d.sign_in(site)
        }
        Step::Expect(f, c) => {
            let start = d.now();
            let result = d.search(f, None, row);
            row.times.find_ms += d.now() - start;
            let search = result?;
            input::unique(search.count, search.complete)?;
            d.checkpoint()?;
            let (enabled, text) = d.inspect(c)?;
            c.check(enabled, text)
        }
        Step::Input(req, _) => {
            let mut r = input::Report::new(req);
            let result = d.input(req, &mut r, row);
            row.method = r.method;
            row.direct_set = r.direct_set;
            row.events_inserted += r.events_inserted;
            row.pointer_moved = r.pointer_moved;
            row.characters_typed = r.characters_typed;
            row.resent = r.resent;
            row.value = r.value;
            row.set_started |= r.set_started;
            if let Some(t) = r.target.as_ref() {
                row.target = Some(Target {
                    point: r.pointer,
                    ..Target::from(t)
                })
            }
            if matches!(r.status, "verified" | "not_verified") {
                row.status = r.status;
                row.reason = r.reason
            }
            result
        }
    }
}

pub(crate) fn run(plan: &Plan, d: &mut impl Desktop) -> Report {
    let mut report = Report::new(plan);
    let mut app = &plan.apps[0];
    let mut sign_in = false;
    for (step, row) in plan.steps.iter().zip(&mut report.steps) {
        d.progress(row.number, step, false);
        let start = d.now();
        row.status = "done";
        if let Step::Open(o) = step {
            app = &o.app
        }
        let mut attempt = |d: &mut _, row: &mut Row| {
            loop {
                let result = execute(d, plan, app, step, row, &mut sign_in);
                if result != Err(side::ACTIVE) || row.sent() {
                    break result;
                }
                // No call was issued. Wait again and revalidate the same selection.
            }
        };
        let mut result = attempt(d, row);
        // Checked before the first event, so the step can start over. After
        // any real input it cannot, because that input would be repeated.
        for _ in 0..3 {
            if result != Err(risk::NEEDED)
                || row.method == Some("control")
                || row.events_inserted > 0
                || row.set_started
                || row.direct_set == Some(true)
                || row.opening.as_ref().is_some_and(|o| o.opened)
            {
                break;
            }
            result = d.ask().and_then(|_| attempt(d, row));
        }
        let launched = row.opening.as_ref().is_some_and(|o| o.opened);
        if launched {
            report.opened = Some(true)
        }
        let result = if matches!(
            (row.action, result),
            ("drag", Err(input::RELEASE_FAILED)) | ("set", Err(side::UNKNOWN))
        ) {
            result
        } else {
            d.checkpoint().and(result)
        };
        let t = &mut row.times;
        t.total_ms = d.now() - start;
        let screenshot_ms = row.screenshot.as_ref().map_or(0, |p| {
            p.capture_ms + p.redact_ms + p.scale_ms + p.encode_ms + p.save_ms
        });
        t.check_ms = t
            .total_ms
            .saturating_sub(t.find_ms + t.act_ms + t.verify_ms + t.wait_ms + screenshot_ms);
        report.input_sent |= row.sent();
        if let Err(reason) = result {
            let stopped = launched
                || report.input_sent
                || report.steps_done > 0
                || events::is_stop(reason)
                || reason == TIMEOUT;
            report.status = if stopped { "stopped" } else { "refused" };
            row.status = if matches!(reason, input::typing::MISMATCH | input::SET_MISMATCH) {
                "mismatch"
            } else if launched || row.sent() {
                "partial"
            } else {
                report.status
            };
            row.reason = Some(if row.method == Some("control") {
                side::UNKNOWN
            } else {
                reason
            });
            report.reason = Some(reason);
            report.stopped_at = Some(row.number);
            break;
        }
        if row.number < plan.steps.len() {
            d.after_step();
        }
        report.steps_done += 1;
        d.progress(row.number, step, true);
    }
    result_picture(plan, d, &mut report, app, sign_in);
    match d.finish(plan.after, report.status == "done") {
        Ok(note) => report.after = note,
        Err(why) if report.status == "done" => {
            report.status = "stopped";
            report.reason = Some(why);
        }
        Err(_) => {}
    }
    if sign_in && report.status != "done" || report.reason.is_some_and(events::is_stop) {
        report.picture = None;
        report.picture_error = None;
    }
    report.total_ms = d.now();
    report
}

fn result_picture(plan: &Plan, d: &mut impl Desktop, r: &mut Report, app: &str, sign_in: bool) {
    if !plan.picture
        || sign_in && r.status != "done"
        || r.reason.is_some_and(|why| {
            events::is_stop(why)
                || matches!(
                    why,
                    risk::DENIED | risk::SILENT | risk::NEEDED | risk::UNAVAILABLE
                )
                || sensitive_picture_reason(why)
                || why == "password search incomplete"
        })
        || r.steps_done.checked_sub(1).is_some_and(
            |i| matches!(&plan.steps[i], Step::Screenshot(s) if s.area == shot::Area::Window),
        )
    {
        return;
    }
    let start = d.now();
    if let Err(why) = d.stop() {
        picture_stop(r, why);
        return;
    }
    let sent = r.input_sent || r.opened == Some(true);
    let picture = d.picture(app, &plan.apps, sent);
    if let Err(why) = d.stop()
        && events::is_stop(why)
    {
        picture_stop(r, why);
        return;
    }
    match picture {
        Ok(Some(picture)) if picture.png_bytes > shot::IMAGE_BYTES => {
            r.picture_error = Some("result picture exceeds image budget");
        }
        Ok(Some(mut picture)) => {
            picture.ms = d.now() - start;
            r.picture = Some(picture);
        }
        Err(why) if events::is_stop(why) => picture_stop(r, why),
        Err(why) if !sensitive_picture_reason(why) => r.picture_error = Some(why),
        _ => {}
    }
}

fn picture_stop(r: &mut Report, why: &'static str) {
    if events::is_stop(why) {
        r.status = "stopped";
        r.reason = Some(why);
    }
}

fn sensitive_picture_reason(why: &str) -> bool {
    why.contains("password") && why != "password search incomplete" || why == shot::SECURE_DESKTOP
}
