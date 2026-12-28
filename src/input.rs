//! Input policy and sequencing. Only the Windows backend can touch the desktop.
pub(crate) mod confirm;
pub(crate) mod parse;
pub(crate) mod typing;
use confirm::{Edit, Source, Trim};
pub use parse::parse;
use serde::Serialize;
use typing::{Kind, Layout, MISMATCH, Method, Verification};
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_RETURN, VK_TAB};

pub(crate) type Check<T> = Result<T, &'static str>;
#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ClickMethod {
    #[default]
    Auto,
    Mouse,
    Control,
}

pub struct Request {
    pub(crate) click: ClickMethod,
    pub json: bool,
    pub delay: u64,
    pub(crate) app: String,
    pub(crate) action: Action,
}

pub(crate) enum Action {
    Move(Target),
    Click(Target, Button, usize),
    Drag(Vec<Point>),
    Set(Filter, String),
    Scroll(Target, i32),
    Type(String, Method),
    Key(Chord),
}

pub(crate) struct Chord {
    pub(crate) keys: Vec<VIRTUAL_KEY>,
    password_check: bool,
    pub(crate) refused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub(crate) fn distance(self, other: Self) -> f64 {
        f64::from(self.x.abs_diff(other.x)).hypot(f64::from(self.y.abs_diff(other.y)))
    }

    pub(crate) fn near(self, other: Self) -> bool {
        self.x.abs_diff(other.x) <= 1 && self.y.abs_diff(other.y) <= 1
    }
}

pub(crate) enum Target {
    At(Point),
    Named(Filter),
    Center,
}

#[derive(Default, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Filter {
    pub name: Option<String>,
    pub role: Option<String>,
    pub id: Option<String>,
}

pub(crate) const MANAGER: &str = "password manager, only the user may use it";
pub(crate) const SET_MISMATCH: &str = "control shows a different value";
pub(crate) const RELEASE_FAILED: &str = "partial input, key or button release failed";
/// Password managers that put their own buttons, menus and pages in a browser.
/// The names are long enough that ordinary controls do not contain them.
const MANAGERS: &[&str] = &[
    "bitwarden",
    "1password",
    "onepassword",
    "lastpass",
    "dashlane",
    "keepass",
    "proton pass",
    "protonpass",
    "nordpass",
    "roboform",
    "keeper security",
    "keeper password",
    "keeper vault",
    "keeperfill",
    "icloud passwords",
];
pub(crate) fn manager(label: &str) -> bool {
    let label = label.to_lowercase();
    MANAGERS.iter().any(|name| label.contains(name))
        // "openPassword" is an ordinary ID, so this one has to start a word.
        || label
            .split(|c: char| !c.is_alphanumeric())
            .any(|word| word == "enpass")
}
/// Window titles also give away the browsers' own password pages. A page that
/// only writes about password managers is refused too, which is the safe side.
pub(crate) fn private_title(title: &str) -> bool {
    let lower = title.to_lowercase();
    let page = lower.strip_prefix("passwords").is_some_and(|rest| {
        rest.is_empty()
            || [" - ", " \u{2013} ", " \u{2014} "]
                .iter()
                .any(|dash| rest.starts_with(dash))
            || rest
                .strip_prefix(" and ")
                .is_some_and(|more| more.starts_with(|c: char| c.is_ascii_digit()))
    });
    page || manager(title)
        || ["password manager", "logins & passwords"]
            .iter()
            .any(|name| lower.contains(name))
}

impl Filter {
    pub fn names_manager(&self) -> bool {
        [&self.name, &self.id]
            .into_iter()
            .flatten()
            .any(|s| manager(s))
    }
    pub fn matches(&self, role: &str, name: &str, id: &str) -> bool {
        self.name.as_ref().is_none_or(|v| v == name)
            && self
                .role
                .as_ref()
                .is_none_or(|v| v.eq_ignore_ascii_case(role))
            && self.id.as_ref().is_none_or(|v| v == id)
    }
}

#[derive(Debug, Serialize, Default)]
pub(crate) struct Description {
    pub role: String,
    pub name: String,
    pub id: String,
    pub bounds: Option<[i32; 4]>,
}

pub(crate) fn clean(text: &str) -> String {
    text.chars()
        .take(100)
        .map(|c| match c {
            '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{e0000}'..='\u{e007f}' => '�',
            c if c.is_control() => '�',
            c => c,
        })
        .collect()
}

impl Description {
    pub fn new(role: String, name: &str, id: &str, bounds: Option<[i32; 4]>) -> Self {
        Self {
            role,
            name: clean(name),
            id: clean(id),
            bounds,
        }
    }
}

pub(crate) fn unique(count: usize, complete: bool) -> Check<()> {
    if !complete {
        return Err("target search incomplete");
    }
    match count {
        0 => Err("no matching control"),
        1 => Ok(()),
        _ => Err("ambiguous target"),
    }
}

pub(crate) fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Serialize)]
pub struct Report {
    pub(crate) action: &'static str,
    app: String,
    pub(crate) target: Option<Description>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) candidates: Vec<Description>,
    pub(crate) pointer: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) value: Option<String>,
    #[serde(skip)]
    pub(crate) set_started: bool,
    pub(crate) characters_requested: usize,
    pub(crate) characters_typed: usize,
    /// Characters sent a second time because the app lost them.
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) resent: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) method: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) direct_set: Option<bool>,
    pub(crate) events_inserted: usize,
    pub(crate) pointer_moved: bool,
    pub(crate) status: &'static str,
    pub(crate) reason: Option<&'static str>,
    pub(crate) elapsed_ms: u128,
}

impl Report {
    pub(crate) fn new(req: &Request) -> Self {
        let (action, n) = match &req.action {
            Action::Type(s, _) => ("type", s.chars().count()),
            Action::Key(_) => ("key", 0),
            Action::Move(_) => ("move", 0),
            Action::Click(..) => ("click", 0),
            Action::Drag(_) => ("drag", 0),
            Action::Set(..) => ("set", 0),
            Action::Scroll(..) => ("scroll", 0),
        };
        Self {
            action,
            app: req.app.clone(),
            target: None,
            candidates: vec![],
            pointer: None,
            value: None,
            set_started: false,
            characters_requested: n,
            characters_typed: 0,
            resent: 0,
            status: "ok",
            reason: None,
            elapsed_ms: 0,
            events_inserted: 0,
            method: None,
            direct_set: (action == "type").then_some(false),
            pointer_moved: false,
        }
    }

    pub(crate) fn fail(&mut self, why: &'static str) {
        self.status = if matches!(why, MISMATCH | SET_MISMATCH) {
            "mismatch"
        } else if self.direct_set == Some(true)
            || self.action != "drag" && self.pointer_moved
            || self.events_inserted > 0
            || self.set_started
        {
            "partial"
        } else {
            "refused"
        };
        self.reason = Some(why);
    }

    pub fn success(&self) -> bool {
        matches!(self.status, "ok" | "verified" | "not_verified")
    }

    pub fn render(&self, json: bool) -> Result<String, String> {
        if json {
            return serde_json::to_string(self)
                .map_err(|_| "could not serialize input report".into());
        }
        let mut line = format!(
            "{} app={:?} status={} {}/{} characters events_inserted={} pointer_moved={} {} ms",
            self.action,
            self.app,
            self.status,
            self.characters_typed,
            self.characters_requested,
            self.events_inserted,
            self.pointer_moved,
            self.elapsed_ms
        );
        if let Some(direct_set) = self.direct_set {
            line.push_str(&format!(
                " method={} direct_set={}",
                self.method.unwrap_or("-"),
                direct_set
            ));
        }
        if self.resent > 0 {
            line.push_str(&format!(" resent={}", self.resent));
        }
        if let Some(why) = self.reason {
            line.push_str(&format!(" ({why})"));
        }
        if let Some(p) = self.pointer {
            line.push_str(&format!(" pointer={},{}", p.x, p.y));
        }
        if let Some(value) = &self.value {
            line.push_str(&format!(" value={value:?}"));
        }
        for t in self.target.iter().chain(self.candidates.iter()) {
            line.push_str(&format!(
                "\n{} {:?} id={:?} bounds={:?}",
                t.role, t.name, t.id, t.bounds
            ));
        }
        Ok(line)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Press {
    Key(VIRTUAL_KEY),
    Scan(VIRTUAL_KEY, u16),
    Unicode(u16),
    Mouse(Button),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Down(Press),
    Up(Press),
    Wheel(i32),
}

pub(crate) fn balanced(keys: &[Press]) -> Vec<Event> {
    keys.iter()
        .copied()
        .map(Event::Down)
        .chain(keys.iter().rev().copied().map(Event::Up))
        .collect()
}

pub(crate) trait Injector {
    fn send(&mut self, events: &[Event]) -> usize;
}

// Only key-downs accepted in this batch can create a release obligation.
// Cleanup deliberately does not consult UIA or require the original foreground.
struct Release<'a, B: Injector> {
    backend: &'a mut B,
    held: Vec<Press>,
}

impl<B: Injector> Release<'_, B> {
    fn release(&mut self) -> bool {
        while let Some(&key) = self.held.last() {
            if self.backend.send(&[Event::Up(key)]) != 1 {
                return false;
            }
            self.held.pop();
        }
        true
    }
}
impl<B: Injector> Drop for Release<'_, B> {
    fn drop(&mut self) {
        while let Some(key) = self.held.pop() {
            self.backend.send(&[Event::Up(key)]);
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) enum Phase {
    #[default]
    Check,
    Find,
    Act,
    Verify,
}
pub(crate) trait Backend: Injector {
    fn phase(&mut self, _phase: Phase) {}
    fn menu_navigation(&self, _keys: &[VIRTUAL_KEY]) -> Check<bool> {
        Ok(false)
    }
    fn busy(&self, events: &[Event]) -> bool;
    fn check(&self) -> Check<()>;
    fn focus(&mut self, renew: bool, protect: bool) -> Check<Option<bool>>;
    fn describe_focus(&self) -> Description;
    fn checked_text_role(&self) -> Check<String>;
    fn layout(&self) -> Check<impl Layout>;
    fn settle(&mut self, kind: Kind) -> Check<()>;
    fn baseline(&mut self) -> Option<Edit>;
    fn changed_focus(&self) -> bool {
        false
    }
    fn now_ms(&self) -> u64;
    fn wait_ms(&mut self, ms: u64) -> Check<()>;
    fn read_piece(&mut self, source: Source, trim: Trim) -> Option<String>;
    fn verify(&mut self, source: Source, wanted: &str, multiline: bool) -> Check<Verification>;
    fn empty_value(&self) -> Check<bool> {
        Err("ValuePattern unavailable")
    }
    fn set_value(&mut self, _text: &str) -> Check<bool> {
        Err("ValuePattern unavailable")
    }
    fn background(&self) -> bool {
        false
    }
    fn selection_collapsed(&self) -> bool {
        false
    }
    fn select_end(&mut self) -> bool {
        false
    }
    fn caret_at_end(&self) -> bool {
        false
    }
    fn resolve(&mut self, target: &Target, report: &mut Report) -> Check<Point>;
    fn hit(&mut self, point: Point, report: &mut Report) -> Check<()>;
    fn move_to(&mut self, point: Point) -> Check<()>;
    fn position(&self) -> Check<Point>;
    fn routing(&mut self) -> Check<()>;
    fn drag_aim(&mut self, _corners: &[Point]) -> Check<()> {
        Ok(())
    }
    fn drag_preflight(&mut self, _samples: &[Point]) -> Check<()> {
        Err("drag unavailable")
    }
    fn drag_move(&mut self, _previous: Point, _next: Point) -> Check<()> {
        Err("drag unavailable")
    }
}

fn ready(b: &impl Backend, events: &[Event]) -> Check<()> {
    if b.busy(events) {
        return Err("user holds a modifier, mouse button or requested key");
    }
    b.check()
}

pub(crate) fn send(b: &mut impl Backend, events: &[Event], r: &mut Report) -> Check<()> {
    let mut releases = Release {
        backend: b,
        held: Vec::with_capacity(events.len()),
    };
    ready(releases.backend, events)?;
    releases.backend.phase(Phase::Act);
    let sent = releases.backend.send(events);

    if sent == 0 {
        return Err("SendInput blocked or failed (possible UIPI)");
    }
    r.events_inserted += sent;
    for event in events.iter().take(sent) {
        match *event {
            Event::Down(key) => {
                releases.held.push(key);
                // Only the character's down event counts. A modifier and
                // the leading half of a surrogate pair contribute nothing.
                if r.action == "type"
                    && matches!(key, Press::Scan(..) | Press::Unicode(0..=0xd7ff | 0xdc00..=0xffff) | Press::Key(VK_RETURN | VK_TAB))
                {
                    r.characters_typed += 1;
                }
            }
            Event::Up(_) => {
                releases.held.pop();
            }
            Event::Wheel(_) => {}
        }
    }
    // Arm cleanup before any backend callback that might unwind.
    releases.backend.phase(Phase::Check);
    if !releases.release() {
        return Err(RELEASE_FAILED);
    }
    if sent != events.len() {
        return Err("partial SendInput batch, stopped without replay");
    }
    Ok(())
}

fn focus(b: &mut impl Backend, renew: bool, protect: bool) -> Check<()> {
    ready(b, &[])?;
    let password = b.focus(renew, protect)?;
    if protect {
        match password {
            Some(true) => return Err("password field"),
            None => return Err("unknown password state"),
            Some(false) => {}
        }
    }
    Ok(())
}

fn acquire_text(b: &mut impl Backend, r: &mut Report) -> Check<()> {
    focus(b, true, true)?;
    // Even metadata such as an automation ID can mirror a field's contents.
    r.target = Some(Description {
        role: b.checked_text_role()?,
        ..Default::default()
    });
    Ok(())
}

fn pause(b: &mut impl Backend, kind: Kind) -> Check<()> {
    b.phase(Phase::Act);
    let result = b.settle(kind);
    b.phase(Phase::Check);
    result
}

fn pointer(b: &mut impl Backend, target: &Target, action: &Action, r: &mut Report) -> Check<()> {
    b.phase(Phase::Find);
    let wanted = b.resolve(target, r)?;
    b.phase(Phase::Check);
    b.hit(wanted, r)?;
    ready(b, &[])?;
    b.phase(Phase::Act);
    b.move_to(wanted)?;
    b.phase(Phase::Check);
    r.pointer_moved = true;
    let actual = b.position()?;
    r.pointer = Some(actual);
    if !actual.near(wanted) {
        return Err("pointer missed by more than one pixel");
    }
    b.hit(actual, r)?;
    match action {
        Action::Click(_, button, count) => {
            let events = balanced(&[Press::Mouse(*button)]).repeat(*count);
            send(b, &events, r)
        }
        Action::Scroll(_, amount) => {
            b.routing()?;
            send(b, &[Event::Wheel(*amount)], r)
        }
        _ => ready(b, &[]),
    }
}

fn samples(corners: &[Point]) -> Vec<Point> {
    let mut path = vec![corners[0]];
    for pair in corners.windows(2) {
        let (a, z) = (pair[0], pair[1]);
        let length = a.distance(z);
        // Rounding each endpoint can add almost sqrt(2) to a hop.
        let hops = if length <= 6.0 {
            1
        } else {
            (length / (6.0 - 2.0_f64.sqrt())).ceil() as u32
        };
        for i in 1..=hops {
            let t = f64::from(i) / f64::from(hops);
            let coordinate =
                |a: i32, z: i32| (f64::from(a) + (f64::from(z) - f64::from(a)) * t).round() as i32;
            let p = Point {
                x: coordinate(a.x, z.x),
                y: coordinate(a.y, z.y),
            };
            if path.last() != Some(&p) {
                path.push(p);
            }
        }
    }
    path
}

fn drag(b: &mut impl Backend, corners: &[Point], r: &mut Report) -> Check<()> {
    b.phase(Phase::Find);
    b.drag_aim(corners)?;
    let start = b.resolve(&Target::At(corners[0]), r)?;
    b.phase(Phase::Check);
    b.hit(start, r)?;
    let path = samples(corners);
    b.drag_preflight(&path)?;
    ready(b, &[])?;
    b.phase(Phase::Act);
    b.move_to(start)?;
    r.pointer_moved = true;
    let actual = b.position()?;
    r.pointer = Some(actual);
    if !actual.near(start) {
        return Err("pointer missed by more than one pixel");
    }
    b.hit(actual, r)?;
    let left = Press::Mouse(Button::Left);
    let down = [Event::Down(left)];
    ready(b, &down)?;
    let mut release = Release {
        backend: b,
        held: Vec::with_capacity(1),
    };
    if release.backend.send(&down) != 1 {
        return Err("SendInput blocked or failed (possible UIPI)");
    }
    release.held.push(left);
    r.events_inserted += 1;
    let result = drag_held(release.backend, &path, actual, r);
    if !release.release() {
        return Err(RELEASE_FAILED);
    }
    r.events_inserted += 1;
    result
}

fn drag_held(
    b: &mut impl Backend,
    path: &[Point],
    mut previous: Point,
    r: &mut Report,
) -> Check<()> {
    b.wait_ms(40)?;
    for &next in &path[1..] {
        b.wait_ms(8)?;
        confirm_drag_position(b, previous, r)?;
        b.drag_move(previous, next)?;
        previous = next;
    }
    b.wait_ms(40)?;
    confirm_drag_position(b, previous, r)
}

fn confirm_drag_position(b: &impl Backend, expected: Point, r: &mut Report) -> Check<()> {
    let actual = b.position()?;
    if !actual.near(expected) {
        return Err("pointer moved after validation");
    }
    r.pointer = Some(actual);
    Ok(())
}

pub(crate) fn execute(b: &mut impl Backend, req: &Request, r: &mut Report) -> Check<()> {
    ready(b, &[])?;
    match &req.action {
        Action::Type(s, method) => confirm::type_text(b, s, *method, r),
        Action::Drag(corners) => drag(b, corners, r),
        Action::Set(..) => Err("set needs a plan session"),
        Action::Key(chord) => {
            if chord.refused {
                return Err("system chord refused");
            }
            let keys: Vec<_> = chord.keys.iter().copied().map(Press::Key).collect();
            if !b.menu_navigation(&chord.keys)? {
                focus(b, true, chord.password_check)?;
                r.target = Some(b.describe_focus());
                focus(b, false, chord.password_check)?;
            }
            send(b, &balanced(&keys), r)
        }
        Action::Move(t) | Action::Click(t, ..) | Action::Scroll(t, _) => {
            pointer(b, t, &req.action, r)
        }
    }
}

#[cfg(test)]
mod tests;
