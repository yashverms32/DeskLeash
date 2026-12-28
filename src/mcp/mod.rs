//! Stdio transport, tool contracts and replay policy. The desktop is
//! constructed inside the worker, so no COM object ever crosses threads.
mod decode;
pub(crate) mod display;
mod history;
mod schema;
#[cfg(test)]
mod tests;
mod transport;

use crate::{
    data::{Data, Settings},
    input::{Check, Filter},
    plan::{self, Plan, Shot, shot::Area},
    win::{Slot, service},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
};

fn quiet_panics() {
    // The default hook prints payloads even for caught panics.
    std::panic::set_hook(Box::new(|_| {}));
}

pub fn command(command: &str) -> Check<()> {
    match command {
        "mcp" => {
            quiet_panics();
            transport::serve(
                io::stdin().lock(),
                io::stdout(),
                Data::server()?,
                service::Worker::default,
                service::active,
            )
        }
        "pause" => Data::local()?.pause(),
        "resume" => {
            if !io::stdin().is_terminal() || !service::console() {
                return Err("resume requires an interactive console");
            }
            eprintln!("Type resume to enable desktop input.");
            let mut s = String::new();
            io::stdin()
                .read_line(&mut s)
                .map_err(|_| "cannot read confirmation")?;
            if s.trim_end_matches(['\r', '\n']) != "resume" {
                return Err("resume cancelled");
            }
            Data::local()?.resume()
        }
        _ => Err("unknown command"),
    }
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
pub(crate) struct Control {
    pub since: std::sync::OnceLock<std::time::Instant>,
    pub(crate) panel: std::sync::OnceLock<Arc<display::Link>>,
    allowed: Mutex<Vec<(usize, plan::risk::Risk)>>,
    pub cancel: AtomicBool,
    pub step: AtomicUsize,
}
impl Control {
    pub fn allowed(&self) -> Vec<(usize, plan::risk::Risk)> {
        lock(&self.allowed).clone()
    }
    pub fn allow(&self, item: (usize, plan::risk::Risk)) {
        lock(&self.allowed).push(item)
    }
    pub fn check(&self) -> Check<()> {
        if self
            .since
            .get()
            .is_some_and(|s| s.elapsed().as_millis() >= plan::side::WALL.into())
        {
            return Err(plan::TIMEOUT);
        }
        if self.cancel.load(SeqCst) {
            Err("cancelled")
        } else if let Some(link) = self.panel.get() {
            link.check()
        } else {
            Ok(())
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Look {
    pub list: bool,
    pub app: Option<String>,
    window: Option<String>,
    #[serde(skip)]
    pub handle: Option<usize>,
    what: Option<String>,
    pub under: Option<Filter>,
    pub depth: Option<usize>,
    pub max_items: Option<usize>,
    max_side: Option<u32>,
    area: Area,
    monitor: Option<usize>,
    allow_unchecked: bool,
}
impl Look {
    fn parse(args: Value) -> Check<Self> {
        let bad = "invalid look arguments";
        let map = args.as_object().ok_or(bad)?;
        if map.values().any(Value::is_null)
            || map.get("list").is_some_and(|v| v != true || map.len() != 1)
        {
            return Err(bad);
        }
        if let Some(u) = map.get("under")
            && u.as_object().is_none_or(|m| {
                m.is_empty() || m.values().any(|v| v.as_str().is_none_or(str::is_empty))
            })
        {
            return Err("under needs a name, role or id");
        }
        let mut l: Self = serde_json::from_value(args).map_err(|_| bad)?;
        if let Some(a) = &l.app {
            crate::input::parse::Options::default().option("", "--app", a)?
        }
        if let Some(h) = &l.window {
            l.handle = Some(
                h.strip_prefix("0x")
                    .filter(|s| s.len() <= 16 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                    .and_then(|s| usize::from_str_radix(s, 16).ok())
                    .filter(|n| *n != 0)
                    .ok_or("invalid window handle")?,
            );
        }
        if !matches!(l.what.as_deref(), None | Some("text" | "picture" | "both"))
            || (!l.text() && l.under.is_some())
            || !(1..=50).contains(&l.depth.unwrap_or(30))
            || !(1..=5000).contains(&l.max_items.unwrap_or(500))
            || !(200..=4096).contains(&l.max_side.unwrap_or(1568))
            || l.monitor.is_some() && l.area != Area::Screen
        {
            return Err(bad);
        }
        if l.area == Area::Screen && l.allow_unchecked {
            return Err("screen requires a complete password search");
        }
        Ok(l)
    }
    pub fn text(&self) -> bool {
        self.what.as_deref() != Some("picture")
    }
    pub fn shot(&self) -> Option<Shot> {
        matches!(self.what.as_deref(), Some("picture" | "both")).then(|| Shot {
            area: self.area,
            monitor: self.monitor,
            max_side: self.max_side.unwrap_or(1568),
            allow_unchecked: self.allow_unchecked,
            path: None,
        })
    }
}

pub(crate) fn text(s: &str) -> Value {
    json!({"type":"text","text":s})
}
pub(crate) fn result(s: &str, error: bool) -> Value {
    json!({"content":[text(s)],"isError":error})
}
fn failure(s: &str) -> Value {
    result(s, true)
}
fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let mut padded = [0u8; 4];
        padded[1..=group.len()].copy_from_slice(group);
        let bits = u32::from_be_bytes(padded);
        for i in 0..4 {
            s.push(if i > group.len() {
                '='
            } else {
                TABLE[((bits >> (18 - i * 6)) & 63) as usize] as char
            })
        }
    }
    s
}
pub(crate) fn image(png: &[u8]) -> Value {
    let mut item = json!({"type":"image","mimeType":"image/png"});
    item["data"] = Value::String(base64(png));
    item
}
#[derive(Default)]
pub(crate) struct ImageBudget {
    count: usize,
    bytes: usize,
}
impl ImageBudget {
    pub fn keep(&mut self, size: usize) -> bool {
        if self.count >= 4 || size > plan::shot::IMAGE_BYTES - self.bytes {
            return false;
        }
        self.count += 1;
        self.bytes += size;
        true
    }
}
fn report(r: &plan::Report, wait: u64) -> Check<Value> {
    let mut summary = format!("idle_wait_ms={wait} {}", r.compact()?);
    let mut parts = vec![];
    let mut budget = ImageBudget::default();
    let result_png = r
        .picture
        .as_ref()
        .and_then(|p| p.png.as_deref())
        .filter(|png| budget.keep(png.len()));
    for (i, picture) in r.pictures() {
        if picture.png_bytes > 0 {
            if picture.png.is_none() || !budget.keep(picture.png_bytes) {
                summary.push_str(&format!(
                    "\ndropped screenshot step {i} (4 images / 8 MiB limit)"
                ));
            } else {
                parts.push(image(picture.png.as_deref().ok_or("missing image")?))
            }
        }
    }
    if let Some(png) = result_png {
        parts.push(image(png));
    }
    parts.insert(0, text(&summary));
    // Claude's apps leave the pictures out of an error result, and after a
    // failure the picture matters most. The summary starts with the status.
    let mut answer = json!({"isError":r.status!="done" && parts.len() == 1});
    answer["content"] = Value::Array(parts);
    Ok(answer)
}

pub(crate) trait Backend {
    type Ready;
    fn prepare(&mut self, p: &Plan, d: &Data, c: Arc<Control>) -> Check<Self::Ready>;
    fn first(ready: &mut Self::Ready, p: &Plan) -> Check<bool>;
    fn activity(&self) -> u64 {
        0
    }
    fn arm(&self, _before: u64) -> Check<()> {
        Ok(())
    }
    fn monitored(&self) -> Check<()> {
        Ok(())
    }
    fn panel(_data: &Data) -> Option<display::Supervisor> {
        None
    }
    fn warm(&mut self) {}
    fn look(&mut self, request: Look, settings: &Settings) -> Check<Value>;
    fn run(
        &mut self,
        plan: &Plan,
        data: &Data,
        control: Arc<Control>,
        ready: Self::Ready,
    ) -> Check<plan::Report>;
    fn idle(&self) -> Check<Option<u32>>;
    fn sleep(&mut self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms))
    }
    fn now(&self) -> u64;
}
fn idle(b: &mut impl Backend, settings: &Settings, control: &Control, data: &Data) -> Check<u64> {
    let start = b.now();
    loop {
        control.check()?;
        data.ready()?;
        b.monitored()?;
        let elapsed = b.now().saturating_sub(start);
        let before = b.activity();
        if b.idle()?.is_some_and(|n| n >= settings.idle_ms) {
            // Arm while the successful idle sample is still current. The
            // monitor remains installed across the journal write and dispatch.
            b.arm(before)?;
            return Ok(elapsed);
        }
        let remaining = u64::from(settings.idle_wait_ms).saturating_sub(elapsed);
        if remaining == 0 {
            return Err("user is busy, nothing was sent");
        }
        b.sleep(remaining.min(50));
    }
}

struct Job {
    rpc: Value,
    args: Value,
    id: Option<String>,
    control: Arc<Control>,
}
struct Worker<B> {
    backend: B,
    panel: Option<display::Supervisor>,
    data: Data,
    history: history::History,
    last: Option<&'static str>,
}
impl<B: Backend> Worker<B> {
    fn execute(&mut self, job: &Job) -> Result<Value, String> {
        let data = &self.data;
        let settings = data.settings()?;
        let Some(id) = &job.id else {
            job.control.check()?;
            let request = Look::parse(job.args.clone())?;
            if let Some(app) = &request.app {
                settings.allow(app)?
            }
            return self.backend.look(request, &settings).map_err(String::from);
        };
        if self.panel.as_ref().is_some_and(display::Supervisor::closed) {
            return Err(display::CLOSED.into());
        }
        data.ready()?;
        let raw = &job.args["plan"];
        if let Some(steps) = raw["steps"].as_array()
            && let Some(i) = steps
                .iter()
                .position(|s| s["do"] == "screenshot" && s.get("file").is_some())
        {
            return Err(format!(
                "step {}: screenshot file is forbidden through MCP",
                i + 1
            ));
        }
        let p = plan::read_mcp(raw.to_string().as_bytes())?;
        settings.apps(&p.apps)?;
        for (i, step) in p.steps.iter().enumerate() {
            if let plan::Step::Screenshot(s) = step
                && s.area == Area::Screen
                && s.allow_unchecked
            {
                return Err(format!(
                    "step {}: screen requires a complete password search",
                    i + 1
                ));
            }
        }
        if self.panel.is_none() && p.steps.iter().any(|s| matches!(s, plan::Step::SignIn(_))) {
            return Err(plan::risk::UNAVAILABLE.into());
        }
        let hash = history::hash(raw)?;
        if let Some(answer) = self.history.lookup(data, id, &hash)? {
            return Ok(answer);
        }
        let _slot = Slot::take()?;
        // Another server may have completed this id between lookup and taking the slot.
        if let Some(answer) = self.history.lookup(data, id, &hash)? {
            return Ok(answer);
        }
        use crate::panel::Outcome;
        let mut card = display::Display::new(&job.control);
        job.control.since.get_or_init(std::time::Instant::now);
        let risks = p.risks();
        if let Some(panel) = &mut self.panel {
            panel
                .open(&job.control, &p, data, false)
                .inspect_err(|why| card.fail(why))?;
        }
        let mut ready = self
            .backend
            .prepare(&p, data, job.control.clone())
            .inspect_err(|e| card.fail(e))?;
        if !risks.is_empty() {
            // Asked before the id is recorded, so a refused plan can be
            // changed or sent again.
            job.control
                .panel
                .get()
                .ok_or(plan::risk::UNAVAILABLE)
                .and_then(|link| {
                    link.ask(&risks, || {
                        self.backend.monitored()?;
                        job.control.check()?;
                        data.ready()
                    })
                })
                .inspect_err(|why| card.fail(why))?;
            for item in risks {
                job.control.allow(item)
            }
        }
        let front = B::first(&mut ready, &p).inspect_err(|e| card.fail(e))?;
        if !front && let Some(link) = job.control.panel.get() {
            link.send(crate::panel::Update::Activity {
                foreground: false,
                waiting: false,
                keyboard: false,
            });
        }
        let start = self.backend.now();
        let wait = if front {
            if let Some(link) = job.control.panel.get()
                && self.backend.idle()?.is_none_or(|ms| ms < settings.idle_ms)
            {
                link.send(crate::panel::Update::Activity {
                    foreground: true,
                    waiting: true,
                    keyboard: p.steps[0].keyboard(),
                });
            }
            idle(&mut self.backend, &settings, &job.control, data).map_err(|e| {
                card.fail(e);
                format!(
                    "{e} (idle_wait_ms={})",
                    self.backend.now().saturating_sub(start)
                )
            })?
        } else {
            0
        };
        job.control
            .check()
            .and_then(|_| data.ready())
            .and_then(|_| data.settings()?.apps(&p.apps))
            .and_then(|_| job.control.check())
            .inspect_err(|why| card.fail(why))?;
        self.backend.monitored().inspect_err(|why| card.fail(why))?;
        self.history
            .start(data, id, hash)
            .inspect_err(|why| card.fail(why))?;
        let execution = self.backend.run(&p, data, job.control.clone(), ready);
        let (outcome, mut answer) = match execution {
            Ok(r) => {
                card.outcome = match r.status {
                    "done" => Outcome::Done,
                    "stopped" => Outcome::Stopped,
                    _ => Outcome::Refused,
                };
                card.reason = r.reason.unwrap_or("Plan completed");
                (r.status, report(&r, wait)?)
            }
            Err(e) => {
                card.fail(e);
                let outcome = if card.outcome == Outcome::Stopped {
                    "stopped"
                } else {
                    "error"
                };
                (outcome, failure(&format!("idle_wait_ms={wait} {e}")))
            }
        };
        self.last = Some(outcome);
        if self.history.finish(data, id, outcome, &answer).is_err() {
            answer["isError"] = json!(true);
            if let Some(parts) = answer["content"].as_array_mut() {
                parts.push(text(
                    "could not persist outcome; look before doing anything else",
                ))
            }
        }
        Ok(answer)
    }
}
