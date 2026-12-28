use super::*;
use crate::input::{
    Backend, Description, Event, Injector, Point,
    confirm::{Edit, Source, Trim},
    typing::{FakeLayout, Kind, Layout, Verification},
};
use events::{ESC, Signals, USER_BUTTON, USER_KEY, USER_MOVE};
use std::{cell::Cell, collections::VecDeque};

fn parse(s: &str) -> Result<Plan, String> {
    read(format!(r#"{{"app":"demo.exe","steps":[{s}]}}"#).as_bytes())
}

#[test]
fn drag_and_set_validation() {
    use serde_json::json;
    let step = |step| parse(&serde_json::to_string(&step).unwrap()).map(|_| ());
    for (path, reason) in [
        (vec![[0, 0]], "drag requires 2 to 200 points"),
        (
            (0..201).map(|x| [x, 0]).collect(),
            "drag requires 2 to 200 points",
        ),
        (vec![[1, 2], [1, 2]], "drag has equal neighboring points"),
        (
            vec![[0, 0], [4000, 0], [0, 0]],
            "drag path exceeds 7500 pixels",
        ),
        (
            vec![[i32::MIN, i32::MAX], [i32::MAX, i32::MIN]],
            "drag path exceeds 7500 pixels",
        ),
    ] {
        assert_eq!(
            step(json!({"do":"drag","path":path})),
            Err(format!("step 1: {reason}"))
        );
    }
    assert!(step(json!({"do":"drag","path":[[-7500,10],[0,10]],"over":{"role":"Pane"}})).is_ok());
    assert!(step(json!({"do":"drag","path":(0..200).map(|x| [x,0]).collect::<Vec<_>>()})).is_ok());
    assert!(step(json!({"do":"drag","path":[[0,0],[1,1]],"button":"left"})).is_err());
    for (value, reason) in [
        (String::new(), "set requires 1 to 200 characters"),
        ("x".repeat(201), "set requires 1 to 200 characters"),
        ("24\t".into(), "unsupported control character"),
        ("24\u{0085}".into(), "unsupported control character"),
    ] {
        assert_eq!(
            step(json!({"do":"set","target":{"id":"size"},"value":value})),
            Err(format!("step 1: {reason}"))
        );
    }
    assert!(step(json!({"do":"set","target":{"id":"size"},"value":"é".repeat(200)})).is_ok());
    assert!(step(json!({"do":"set","target":{"role":"Edit"},"value":"24"})).is_err());
    assert!(step(json!({"do":"set","target":{"id":"size"},"value":"24","method":"keys"})).is_err());
}
const KEY: &str = r#"{"do":"key","chord":"ctrl+n"}"#;
const TYPE: &str = r#"{"do":"type","text":"private-data-123456789"}"#;
const CLICK: &str = r#"{"do":"click","target":{"at":[2,3],"over":{"role":"Button"}}}"#;
const WAIT: &str = r#"{"do":"wait","for":{"role":"Edit"},"timeout_ms":200}"#;
const GONE: &str = r#"{"do":"wait","for":{"role":"Edit"},"gone":true,"timeout_ms":200}"#;
const EXPECT: &str = r#"{"do":"expect","for":{"role":"Edit"},"enabled":true,"text_contains":"private","text_equals":"private-value"}"#;

#[test]
fn format_limits_defaults_and_bom() {
    read(include_bytes!("../../examples/long-text.json").as_slice()).unwrap();
    read(include_bytes!("../../examples/notepad-plan.json").as_slice()).unwrap();
    read("\u{feff}{\"app\":\"a.EXE\",\"steps\":[{\"do\":\"scroll\",\"amount\":-50}]}".as_bytes())
        .unwrap();
    for raw in [
        "",
        "[]",
        "{}",
        r#"{"app":"app","steps":[]}"#,
        r#"{"app":"a.exe","steps":[]}"#,
        r#"{"app":"a.exe","steps":[],"unknown":true}"#,
    ] {
        assert!(read(raw.as_bytes()).is_err())
    }
    for app in ["demo", "foo/demo.exe", "x:y.exe", "*.exe", ".exe"] {
        assert!(read(format!(r#"{{"app":"{app}","steps":[{KEY}]}}"#).as_bytes()).is_err());
    }
    assert!(read(&[0xff][..]).is_err());
    let mut full = format!(r#"{{"app":"a.exe","steps":[{KEY}]}}"#).into_bytes();
    full.resize(256 * 1024, b' ');
    read(full.as_slice()).unwrap();
    full.push(b' ');
    assert!(read(full.as_slice()).is_err());
    parse(&[KEY; 50].join(",")).unwrap();
    assert!(
        parse(&[KEY; 51].join(","))
            .err()
            .unwrap()
            .contains("step 51")
    );
    let p = parse(&format!(
        r#"{KEY},{TYPE},{CLICK},{WAIT},{EXPECT},
       {{"do":"move","target":{{"id":"abc"}}}},
       {{"do":"click","target":{{"name":"ok"}},"count":2,"button":"right"}},
       {{"do":"scroll","amount":50,"target":{{"at":[-1,0]}}}},
       {{"do":"wait","timeout_ms":30000,"for":{{"role":"Button"}}}},
       {{"do":"wait","for":{{"role":"Button"}}}}"#
    ))
    .unwrap();
    assert!(matches!(p.steps.last(), Some(Step::Wait(_, false, 5000))));
}

#[test]
fn invalid_fifth_step_sends_nothing_and_errors_do_not_echo_strings() {
    let mut d = Fake::default();
    for bad in [
        r#"{"do":"private"}"#,
        r#"["key","a"]"#,
        r#"{"do":"move","target":["a"]}"#,
        r#"{"do":"wait","for":["private"]}"#,
        r#"{"do":"move","target":{"at":[0,0],"over":["x"]}}"#,
        r#"{"do":"key"}"#,
        r#"{"do":"key","chord":"ctrl"}"#,
        r#"{"do":"key","chord":"alt+tab"}"#,
        r#"{"do":"key","chord":"win+a"}"#,
        r#"{"do":"key","chord":"ctrl+alt+del"}"#,
        r#"{"do":"key","chord":"f25"}"#,
        r#"{"do":"type","text":""}"#,
        r#"{"do":"type","text":"x","method":"private"}"#,
        r#"{"do":"type","text":"x","method":null}"#,
        r#"{"do":"type","text":"private\u0000"}"#,
        r#"{"do":"type","text":"private","private":1}"#,
        r#"{"do":"type","text":"private","text":"other"}"#,
        r#"{"do":"type","text":"private"#,
        r#"{"do":"move","target":{}}"#,
        r#"{"do":"click","target":{"name":""}}"#,
        r#"{"do":"click","target":{"role":"Button"}}"#,
        r#"{"do":"click","target":{"id":"x"},"button":"private"}"#,
        r#"{"do":"click","target":{"id":"x"},"count":3}"#,
        r#"{"do":"click","target":{"id":"x"},"count":null}"#,
        r#"{"do":"move","target":{"at":[1,2],"name":"x"}}"#,
        r#"{"do":"move","target":{"at":[1,2,3]}}"#,
        r#"{"do":"move","target":{"at":[2147483648,0]}}"#,
        r#"{"do":"move","target":{"id":"x","over":{"name":"a"}}}"#,
        r#"{"do":"move","target":{"at":[0,0],"over":{}}}"#,
        r#"{"do":"move","target":{"at":[0,0],"over":{"foo":"private"}}}"#,
        r#"{"do":"scroll","amount":0}"#,
        r#"{"do":"scroll","amount":-51}"#,
        r#"{"do":"scroll","amount":51}"#,
        r#"{"do":"scroll","amount":1,"target":{}}"#,
        r#"{"do":"wait","for":{},"timeout_ms":0}"#,
        r#"{"do":"wait","for":{"role":""}}"#,
        r#"{"do":"wait","for":{"role":"x"},"timeout_ms":30001}"#,
        r#"{"do":"wait","for":{"role":"x"},"timeout_ms":-1}"#,
        r#"{"do":"expect","for":{"role":"x","private":0}}"#,
        r#"{"do":"expect","for":{"role":"x"},"enabled":"private"}"#,
        r#"{"do":"expect","for":{"role":"x"},"text_equals":null}"#,
        &format!(r#"{{"do":"type","text":"{}"}}"#, "x".repeat(10001)),
    ] {
        match parse(&format!("{KEY},{KEY},{KEY},{KEY},{bad}")) {
            Ok(plan) => {
                run(&plan, &mut d);
                panic!("accepted {bad}")
            }
            Err(err) => assert!(
                err.contains("step 5") && !err.contains("private"),
                "{err} for {bad}"
            ),
        }
    }
    assert!(d.sent.is_empty());
    for s in [
        r#"{"private":"private"}"#,
        r#"{"app":"private","steps":"private"}"#,
    ] {
        assert!(!read(s.as_bytes()).err().unwrap().contains("private"))
    }
}

const SIGN_IN: &str = r#"{"do":"sign_in","site":"GitHub.com"}"#;
#[test]
fn a_plan_goes_on_only_after_the_user_signed_in() {
    let steps = format!("{SIGN_IN},{WAIT},{KEY}");
    let mut d = Fake::polling(&[0, 1]);
    d.answers.push_back(Ok(()));
    let r = d.go(&steps);
    assert_eq!((r.status, r.steps_done, d.sent.len()), ("done", 3, 1));
    // Continue is not proof. The step after it is.
    let mut d = Fake::default();
    d.answers.push_back(Ok(()));
    let r = d.go(&steps);
    assert_eq!((r.status, r.stopped_at), ("stopped", Some(2)));
    assert!(d.sent.is_empty());
    for why in [risk::DECLINED, risk::UNSIGNED, ESC] {
        let mut d = Fake::default();
        d.answers.push_back(Err(why));
        let r = d.go(&steps);
        assert_eq!(
            (r.status, r.reason, r.stopped_at),
            ("stopped", Some(why), Some(1))
        );
        assert!(d.sent.is_empty() && d.asked == 1);
    }
}
#[test]
fn sign_in_takes_one_address_and_needs_a_check() {
    let p = parse(&format!("{SIGN_IN},{WAIT}")).unwrap();
    assert_eq!(
        p.steps[0].sentence(false),
        "Wait for you to sign in to github.com"
    );
    for ok in ["localhost:8123", "accounts.google.com", "a-b.example"] {
        parse(&format!(r#"{{"do":"sign_in","site":"{ok}"}},{WAIT}"#)).unwrap();
    }
    for bad in [
        "",
        ".",
        "github.com.",
        "github.com and click Allow",
        "https://github.com",
        "github.com/login",
        "user@github.com",
        "g\u{0456}thub.com",
        "github.com:",
        "github.com:x",
        "github.com:123456",
    ] {
        assert!(
            parse(&format!(r#"{{"do":"sign_in","site":"{bad}"}},{WAIT}"#)).is_err(),
            "{bad}"
        );
    }
    for steps in [
        SIGN_IN.to_owned(),
        format!("{SIGN_IN},{KEY}"),
        format!("{SIGN_IN},{WAIT},{SIGN_IN},{WAIT}"),
    ] {
        assert!(parse(&steps).is_err(), "{steps}")
    }
}
#[test]
fn the_password_manager_is_left_to_the_user() {
    let key = |app: &str, chord: &str| {
        read(format!(r#"{{"app":"{app}","steps":[{{"do":"key","chord":"{chord}"}}]}}"#).as_bytes())
    };
    for app in ["msedge.exe", "Chrome.exe", "firefox.exe"] {
        for chord in [
            "ctrl+shift+l",
            "Shift+Ctrl+L",
            "ctrl+shift+y",
            "l+shift+ctrl",
            "ctrl+shift+x",
            "alt+shift+u",
            "alt+pagedown",
        ] {
            assert!(
                key(app, chord).err().unwrap().contains(input::MANAGER),
                "{app} {chord}"
            );
        }
        for chord in ["ctrl+l", "ctrl+shift+t", "ctrl+shift+alt+l"] {
            assert!(key(app, chord).is_ok(), "{app} {chord}");
        }
    }
    assert!(key("code.exe", "ctrl+shift+l").is_ok());
    for target in [
        r#"{"name":"Fill with Bitwarden"}"#,
        r#"{"id":"bitwarden-menu"}"#,
        r#"{"id":"com-1password-button"}"#,
        r#"{"name":"Fill with LastPass"}"#,
        r#"{"at":[1,2],"over":{"name":"Bitwarden"}}"#,
    ] {
        let plan = |action| parse(&format!(r#"{{"do":"{action}","target":{target}}}"#));
        assert!(
            plan("click").err().unwrap().contains(input::MANAGER),
            "{target}"
        );
        assert!(plan("move").is_ok());
    }
}

#[derive(Default)]
struct Fake {
    control: Option<Check<()>>,
    calls: usize,
    delay_open: usize,
    launch_count: usize,
    guards: Vec<String>,
    now: u64,
    typed: String,
    polls: VecDeque<Search>,
    cost: u64,
    enabled: Option<bool>,
    content: CheckText,
    sent: Vec<Vec<Event>>,
    partial: bool,
    verification: Option<Verification>,
    moved: bool,
    checkpoints: Cell<usize>,
    stop_at: usize,
    stopped: Cell<bool>,
    late: bool,
    pins: VecDeque<Check<()>>,
    pinned: usize,
    hits: VecDeque<Check<()>>,
    asked: usize,
    answers: VecDeque<Check<()>>,
    picture: Option<Check<Picture>>,
    picture_stop: Option<&'static str>,
    picture_calls: Vec<bool>,
    finish_status: Option<bool>,
    finish_error: Option<&'static str>,
    has_pin: bool,
}
#[derive(Default)]
struct CheckText(Option<String>, Option<&'static str>);

impl Fake {
    fn go(&mut self, s: &str) -> Report {
        run(&parse(s).unwrap(), self)
    }
    fn tick(&self) -> Check<()> {
        let n = self.checkpoints.get() + 1;
        self.checkpoints.set(n);
        if n == self.stop_at {
            self.stopped.set(true)
        }
        if self.stopped.get() {
            Err(USER_KEY)
        } else {
            Ok(())
        }
    }
    fn polling(counts: &[i32]) -> Self {
        Self {
            polls: counts
                .iter()
                .map(|n| Search {
                    count: (*n).max(0) as usize,
                    complete: *n >= 0,
                })
                .collect(),
            ..Self::default()
        }
    }
}

impl Desktop for Fake {
    fn picture(&mut self, _: &str, _: &[String], sent: bool) -> Check<Option<Picture>> {
        assert!(self.finish_status.is_none());
        self.picture_calls.push(sent);
        if !self.has_pin {
            return Ok(None);
        }
        self.now += 12;
        if let Some(why) = self.picture_stop {
            return Err(why);
        }
        self.picture.take().transpose()
    }
    fn finish(&mut self, _: After, done: bool) -> Check<Option<&'static str>> {
        self.finish_status = Some(done);
        self.finish_error.map_or(Ok(None), Err)
    }
    fn sign_in(&mut self, _: &str) -> Check<()> {
        self.ask()
    }
    fn ask(&mut self) -> Check<()> {
        self.asked += 1;
        self.answers.pop_front().unwrap_or(Err(risk::DENIED))
    }
    fn begin(&mut self, _: &Open, row: &mut Row) -> Check<()> {
        self.launch_count += 1;
        row.opening.as_mut().unwrap().opened = true;
        Ok(())
    }
    fn poll(&mut self, _: &Open, _: &mut Row) -> Check<Progress> {
        Ok(match self.delay_open {
            0 => Progress::Ready(Window::default()),
            4 if self.now < 80 => Progress::Pending(Some(0)),
            4 => Progress::Ready(Window::default()),
            1 => Progress::Background,
            2 => Progress::Pending(None),
            _ => Progress::Pending(Some(13)),
        })
    }
    fn screenshot(&mut self, _: &[String], _: &Shot, row: &mut Row) -> Check<()> {
        row.screenshot = Some(Picture {
            png: Some(vec![137, 80, 78, 71]),
            png_bytes: 4,
            ..Default::default()
        });
        Ok(())
    }
    fn now(&self) -> u64 {
        self.now
    }
    fn stop(&self) -> Check<()> {
        self.tick()
    }
    fn sleep(&mut self, ms: u64) {
        self.now += ms
    }
    fn pin(&mut self, app: &str, _: &Step, _: &mut Row) -> Check<()> {
        self.guards.push(app.into());
        self.now += 1;
        self.pinned += 1;
        let result = self.pins.pop_front().unwrap_or(Ok(()));
        self.has_pin |= result.is_ok();
        result
    }
    fn input(&mut self, req: &Request, r: &mut input::Report, row: &mut Row) -> Check<()> {
        let start = self.now;
        if let Some(result) = self.control
            && matches!(req.action, Action::Click(..))
        {
            self.hit(Point { x: 1, y: 1 }, r)?;
            self.calls += 1;
            r.method = Some("control");
            r.status = "not_verified";
            return result;
        }
        let result = input::execute(self, req, r);
        row.times.act_ms = self.now - start;
        result
    }
    fn search(&mut self, _: &Filter, _: Option<u64>, row: &mut Row) -> Check<Search> {
        self.now += self.cost;
        self.checkpoint()?;
        let result = self.polls.pop_front().unwrap_or_default();
        if result.count > 1 {
            row.candidates = (1..=result.count)
                .map(|hwnd| Candidate {
                    window: Window {
                        hwnd,
                        tier: 1,
                        ..Window::default()
                    },
                    target: Target::default(),
                })
                .collect();
        }
        Ok(result)
    }
    fn inspect(&mut self, _: &Conditions) -> Check<(Option<bool>, Option<String>)> {
        if let Some(err) = self.content.1 {
            return Err(err);
        }
        Ok((self.enabled, self.content.0.clone()))
    }
}

fn picture_plan(steps: &str) -> Plan {
    read_mcp(format!(r#"{{"app":"demo.exe","steps":[{steps}]}}"#).as_bytes()).unwrap()
}

#[test]
fn picture_option_is_boolean_and_defaults_by_caller() {
    assert!(!parse(KEY).unwrap().picture);
    assert!(picture_plan(KEY).picture);
    let raw = |value| format!(r#"{{"app":"demo.exe","picture":{value},"steps":[{KEY}]}}"#);
    assert!(!read(raw("false").as_bytes()).unwrap().picture);
    assert!(!read_mcp(raw("false").as_bytes()).unwrap().picture);
    assert!(read_mcp(raw("true").as_bytes()).unwrap().picture);
    assert_eq!(
        read(raw("true").as_bytes()).err().unwrap(),
        "result picture unavailable through CLI"
    );
    for value in ["null", "0", r#""true""#, "true,\"unexpected\":true"] {
        assert!(read_mcp(raw(value).as_bytes()).is_err());
    }
}

#[test]
fn result_picture_follows_steps_and_precedes_finish() {
    for (steps, sent) in [(KEY, true), (EXPECT, false)] {
        let mut d = Fake::polling(&[1]);
        d.enabled = Some(true);
        d.content.0 = Some("private-value".into());
        d.picture = Some(Ok(Picture {
            popups_missing: 2,
            ..Picture::default()
        }));
        let r = run(&picture_plan(steps), &mut d);
        assert_eq!(d.picture_calls, [sent]);
        assert_eq!(d.finish_status, Some(true));
        assert_eq!(r.status, "done");
        let summary = r.compact().unwrap();
        assert!(summary.contains("\npicture mapping={"));
        assert!(summary.contains("unchecked=false popups_missing=2 ms=12"));
    }
    let mut d = Fake::default();
    assert!(d.go(KEY).picture.is_none());
    assert!(d.picture_calls.is_empty());
}

#[test]
fn failed_picture_is_only_a_note() {
    for failure in [None, Some("control unavailable")] {
        let run_with = |picture| {
            let mut d = Fake::polling(&[1]);
            d.content = CheckText(Some("private-value".into()), failure);
            d.enabled = Some(true);
            d.picture = picture;
            run(&picture_plan(EXPECT), &mut d)
        };
        let base = run_with(None);
        let r = run_with(Some(Err("window capture timed out")));
        assert_eq!(
            (r.status, r.reason, r.after),
            (base.status, base.reason, base.after)
        );
        let json = |r: &Report| serde_json::to_value(r).unwrap();
        assert_eq!(json(&r)["steps"], json(&base)["steps"]);
        assert!(
            r.compact()
                .unwrap()
                .ends_with("\npicture=unavailable: window capture timed out")
        );
    }
}

#[test]
fn result_picture_skips_stops_approvals_and_private_failures() {
    for why in [
        ESC,
        USER_KEY,
        USER_BUTTON,
        USER_MOVE,
        "cancelled",
        crate::data::PAUSED,
        crate::mcp::display::CLOSED,
        risk::DENIED,
        risk::SILENT,
        input::MANAGER,
        "password manager window, never read or used",
        "password field",
        "unknown password state",
        "secure or non-default desktop",
    ] {
        let mut d = Fake::polling(&[1]);
        d.content.1 = Some(why);
        let r = run(&picture_plan(EXPECT), &mut d);
        assert_eq!(r.reason, Some(why));
        assert!(d.picture_calls.is_empty(), "{why}");
        assert!(r.picture_error.is_none());
    }
    for why in [risk::DENIED, risk::SILENT] {
        let mut d = Fake {
            control: Some(Err(risk::NEEDED)),
            ..Fake::default()
        };
        d.answers.push_back(Err(why));
        // Runtime approval happens before input is dispatched.
        d.hits.push_back(Err(risk::NEEDED));
        let r = run(&picture_plan(CLICK), &mut d);
        assert_eq!(r.reason, Some(why));
        assert!(d.picture_calls.is_empty());
    }
    for why in ["secure or non-default desktop", input::MANAGER] {
        let mut d = Fake {
            picture: Some(Err(why)),
            ..Fake::default()
        };
        let r = run(&picture_plan(KEY), &mut d);
        assert_eq!(r.status, "done");
        assert!(r.picture.is_none() && r.picture_error.is_none());
    }
}

#[test]
fn result_picture_skips_no_pin_and_redundant_shots() {
    let mut d = Fake::default();
    d.pins.push_back(Err(WRONG_APP));
    d.picture = Some(Ok(Picture::default()));
    let r = run(&picture_plan(KEY), &mut d);
    assert_eq!(r.reason, Some(WRONG_APP));
    assert!(r.picture.is_none() && r.picture_error.is_none());
    let mut d = Fake::default();
    run(&picture_plan(r#"{"do":"screenshot"}"#), &mut d);
    assert!(d.picture_calls.is_empty());
    let mut d = Fake::default();
    run(
        &picture_plan(r#"{"do":"screenshot","area":"screen"}"#),
        &mut d,
    );
    assert_eq!(d.picture_calls, [false]);
}

#[test]
fn result_picture_stops_on_esc_and_hides_failed_sign_in() {
    let mut d = Fake {
        picture_stop: Some(ESC),
        ..Fake::default()
    };
    let r = run(&picture_plan(KEY), &mut d);
    assert_eq!(
        (r.status, r.reason, r.steps_done),
        ("stopped", Some(ESC), 1)
    );
    assert_eq!(d.finish_status, Some(false));
    assert!(r.picture.is_none() && r.picture_error.is_none());

    let mut d = Fake {
        picture: Some(Ok(Picture::default())),
        finish_error: Some(ESC),
        ..Fake::default()
    };
    let r = run(&picture_plan(KEY), &mut d);
    assert_eq!((r.status, r.reason), ("stopped", Some(ESC)));
    assert!(r.picture.is_none());

    for (matches, finish_error, captures) in
        [(0, None, false), (1, None, true), (1, Some(ESC), true)]
    {
        let mut d = Fake::polling(&[matches]);
        d.answers.push_back(Ok(()));
        d.finish_error = finish_error;
        d.picture = Some(Ok(Picture::default()));
        let r = run(&picture_plan(&format!("{SIGN_IN},{WAIT}")), &mut d);
        assert_eq!(!d.picture_calls.is_empty(), captures);
        assert_eq!(r.picture.is_some(), captures && finish_error.is_none());
    }

    let mut d = Fake {
        picture: Some(Ok(Picture::default())),
        ..Fake::default()
    };
    d.pins.extend([Ok(()), Err("target changed")]);
    let r = run(&picture_plan(&format!("{KEY},{SIGN_IN},{WAIT}")), &mut d);
    assert_eq!(d.asked, 0);
    assert!(r.picture.is_some());
}
impl Injector for Fake {
    fn send(&mut self, events: &[Event]) -> usize {
        if !matches!(events, [Event::Up(_)]) && (self.stopped.get() || self.now >= LIMIT) {
            self.late = true
        }
        let partial = std::mem::take(&mut self.partial);
        let n = if partial {
            self.stopped.set(true);
            1
        } else {
            events.len()
        };
        self.typed
            .push_str(&input::typing::delivered(&events[..n], false));
        self.sent.push(events[..n].to_vec());
        self.now += 10;
        n
    }
}
impl Backend for Fake {
    fn busy(&self, _: &[Event]) -> bool {
        false
    }
    fn check(&self) -> Check<()> {
        self.checkpoint()
    }
    fn focus(&mut self, _: bool, _: bool) -> Check<Option<bool>> {
        Ok(Some(false))
    }
    fn describe_focus(&self) -> Description {
        Description::new("Edit".into(), "private-field", "private-id", None)
    }
    fn checked_text_role(&self) -> Check<String> {
        Ok("Edit".into())
    }
    fn layout(&self) -> Check<impl Layout> {
        Ok(FakeLayout::default())
    }
    fn settle(&mut self, _: Kind) -> Check<()> {
        self.checkpoint()
    }
    fn baseline(&mut self) -> Option<Edit> {
        Some(Edit::new(Source::Document, &self.typed, "", ""))
    }
    fn now_ms(&self) -> u64 {
        self.now
    }
    fn wait_ms(&mut self, ms: u64) -> Check<()> {
        self.now += ms;
        self.checkpoint()
    }
    fn read_piece(&mut self, _: Source, trim: Trim) -> Option<String> {
        Some(self.typed[trim.left as usize..].into())
    }
    fn empty_value(&self) -> Check<bool> {
        Ok(self.typed.is_empty())
    }
    fn set_value(&mut self, text: &str) -> Check<bool> {
        self.checkpoint()?;
        self.typed = text.into();
        Ok(true)
    }
    fn select_end(&mut self) -> bool {
        true
    }
    fn caret_at_end(&self) -> bool {
        true
    }
    fn verify(&mut self, _: Source, _: &str, _: bool) -> Check<Verification> {
        Ok(self.verification.unwrap_or(Verification::Verified))
    }
    fn resolve(&mut self, _: &input::Target, _: &mut input::Report) -> Check<Point> {
        self.checkpoint()?;
        Ok(Point { x: 2, y: 3 })
    }
    fn hit(&mut self, _: Point, _: &mut input::Report) -> Check<()> {
        self.checkpoint()?;
        self.hits.pop_front().unwrap_or(Ok(()))
    }
    fn move_to(&mut self, _: Point) -> Check<()> {
        self.checkpoint()?;
        self.moved = true;
        Ok(())
    }
    fn position(&self) -> Check<Point> {
        Ok(Point { x: 2, y: 3 })
    }
    fn routing(&mut self) -> Check<()> {
        Ok(())
    }
}

#[test]
fn waits_require_proof_and_account_for_time() {
    // An incomplete search checks the front window again, one more fake ms.
    for (s, counts, check) in [(WAIT, [0, 2], 1), (GONE, [1, 0], 1), (GONE, [-1, 0], 2)] {
        let mut d = Fake::polling(&counts);
        d.cost = 5;
        let r = d.go(s);
        assert_eq!(r.status, "done");
        let t = &r.steps[0].times;
        assert_eq!(
            (t.check_ms, t.find_ms, t.wait_ms, t.total_ms),
            (check, 10, 70, 80 + check)
        );
        assert_eq!(r.total_ms, 80 + check)
    }
    let r = Fake::polling(&[0, 0, 0]).go(WAIT);
    assert_eq!(r.total_ms, 201);
    assert_eq!(r.reason, Some("wait timed out"));
    assert!(
        Fake::default()
            .go(GONE)
            .reason
            .unwrap()
            .contains("incomplete")
    );
    assert_eq!(
        Fake::polling(&[1]).go(&WAIT.replace("200", "0")).status,
        "done"
    );
    assert_eq!(
        Fake::polling(&[0, 1])
            .go(&WAIT.replace("200", "0"))
            .steps_done,
        0
    );
}

#[test]
fn wait_follows_the_app_to_a_new_window_but_not_to_another_app() {
    let mut d = Fake::polling(&[-1, 1]);
    d.pins = [Ok(()), Err("window still opening"), Ok(())].into();
    assert_eq!(d.go(WAIT).status, "done");
    assert_eq!(d.pinned, 3);

    let mut d = Fake::polling(&[-1, 1]);
    d.pins = [Ok(()), Err(WRONG_APP)].into();
    let r = d.go(&format!("{WAIT},{KEY}"));
    assert_eq!(r.reason, Some(WRONG_APP));
    assert!(d.sent.is_empty());
    assert_eq!(d.polls.len(), 1);
}

#[test]
fn conditions_and_first_failure_are_private() {
    for (enabled, content, reason) in [
        (true, CheckText(Some("private-value".into()), None), None),
        (
            true,
            CheckText(Some("private-other".into()), None),
            Some("text condition failed"),
        ),
        (
            true,
            CheckText(Some("actual-secret".into()), None),
            Some("text condition failed"),
        ),
        (
            false,
            CheckText(Some("private-value".into()), None),
            Some("enabled condition failed"),
        ),
        (
            true,
            CheckText(None, Some("password field")),
            Some("password field"),
        ),
        (
            true,
            CheckText(None, Some("unknown password state")),
            Some("unknown password state"),
        ),
    ] {
        let mut d = Fake::polling(&[1]);
        d.enabled = Some(enabled);
        d.content = content;
        d.verification = Some(Verification::Unavailable("unavailable"));
        let r = d.go(&format!("{TYPE},{EXPECT},{KEY}"));
        assert_eq!(r.reason, reason);
        assert_eq!(r.steps[0].status, "not_verified");
        if reason.is_some() {
            assert_eq!(r.stopped_at, Some(2));
            assert_eq!(r.steps[2].status, "not_run");
            // priv, ate-, d, ata-, 1, 2345, 6789
            assert_eq!(d.sent.len(), 7);
        }
        for json in [true, false] {
            let out = r.render(json).unwrap();
            assert!(!out.contains("private") && !out.contains("actual-secret"));
        }
    }
    for n in [-1, 0, 2] {
        assert_eq!(Fake::polling(&[n]).go(EXPECT).steps_done, 0)
    }
}

#[test]
fn stop_example_uses_keys_and_skips_menu_on_mismatch() {
    let plan = read(include_bytes!("../../examples/stop-test.json").as_slice()).unwrap();
    let mut d = Fake::polling(&[1, 1]);
    d.enabled = Some(true);
    d.content = CheckText(Some(String::new()), None);
    d.verification = Some(Verification::Mismatch);
    let r = run(&plan, &mut d);
    assert_eq!(r.stopped_at, Some(4));
    assert_eq!(r.steps[3].characters_typed, 2200);
    assert_eq!(r.steps[3].status, "mismatch");
    assert_eq!(r.steps[4].status, "not_run");
    assert_eq!(r.steps[3].method, Some("keys"));
    assert!(d.sent.len() > 550);
    assert!(d.sent[1..].iter().all(|batch| batch.len() <= 8));
    assert!(
        d.sent
            .iter()
            .flatten()
            .any(|e| matches!(e, Event::Down(input::Press::Unicode(_))))
    );
}

#[test]
fn mismatch_stops_without_replay_but_unavailable_continues() {
    let script = format!("{TYPE},{KEY}");
    let mut d = Fake {
        verification: Some(Verification::Mismatch),
        ..Default::default()
    };
    let r = d.go(&script);
    assert_eq!(r.status, "stopped");
    assert_eq!(r.reason, Some("typed text does not match"));
    assert_eq!(r.stopped_at, Some(1));
    assert_eq!(r.steps_done, 0);
    assert!(r.input_sent);
    assert_eq!(r.steps[0].status, "mismatch");
    assert_eq!(r.steps[0].reason, r.reason);
    assert_eq!(r.steps[1].status, "not_run");
    assert_eq!(d.sent.len(), 7);
    for json in [true, false] {
        assert!(!r.render(json).unwrap().contains("private"))
    }

    let mut d = Fake {
        verification: Some(Verification::Unavailable("unavailable")),
        ..Default::default()
    };
    let r = d.go(&script);
    assert_eq!(r.status, "done");
    assert_eq!(r.steps[0].status, "not_verified");
    assert_eq!(r.steps_done, 2);
    assert_eq!(d.sent.len(), 8);
}

#[test]
fn stop_at_every_checkpoint_never_replays_or_leaves_down() {
    let script = format!("{WAIT},{CLICK},{TYPE},{KEY}");
    let mut full = Fake::polling(&[0, 1]);
    assert_eq!(full.go(&script).status, "done");
    for n in 1..=full.checkpoints.get() {
        let mut d = Fake::polling(&[0, 1]);
        d.stop_at = n;
        let r = d.go(&script);
        assert_eq!(r.reason, Some(USER_KEY));
        assert!(!d.late)
    }
    let mut d = Fake {
        partial: true,
        ..Fake::default()
    };
    let r = d.go(&format!("{KEY},{TYPE}"));
    assert!(
        matches!(&d.sent[..],[a,b] if matches!((&a[..],&b[..]),([Event::Down(x)],[Event::Up(y)]) if x==y))
    );
    assert!(r.input_sent && !d.late);
    assert_eq!(r.steps[0].status, "partial");
    assert_eq!(r.steps[1].status, "not_run");
}

#[test]
fn global_limit_in_wait_search_and_typing() {
    for (script, cost) in [(WAIT, 0), (EXPECT, 100), (TYPE, 0)] {
        let mut d = Fake {
            now: LIMIT - 15,
            cost,
            ..Fake::default()
        };
        let r = d.go(script);
        assert_eq!(r.reason, Some(TIMEOUT));
        assert!(!d.late);
        assert_eq!(d.sent.len(), if script == TYPE { 2 } else { 0 });
    }
}

#[test]
fn ambiguous_windows_are_listed_without_input() {
    let mut d = Fake::polling(&[2]);
    let r = d.go(&format!("{EXPECT},{KEY}"));
    assert_eq!(r.reason, Some("ambiguous target"));
    assert!(d.sent.is_empty());
    assert_eq!(r.steps[1].status, "not_run");
    let json: serde_json::Value = serde_json::from_str(&r.render(true).unwrap()).unwrap();
    let windows = json["steps"][0]["candidates"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_ne!(windows[0]["window"]["hwnd"], windows[1]["window"]["hwnd"]);
}

#[test]
fn tier_and_menu_policy() {
    for (count, complete) in [(0, true), (0, false), (1, true), (1, false), (2, true)] {
        let mut visited = Vec::new();
        let r = tiers(|tier| {
            visited.push(tier);
            Ok(Search {
                count: if tier == 1 { count } else { 2 },
                complete,
            })
        })
        .unwrap();
        assert_eq!(visited.len(), if count == 0 && complete { 2 } else { 1 });
        assert_eq!(
            input::unique(r.count, r.complete).is_ok(),
            count == 1 && complete
        );
    }
    assert!(menu_allowed(false, true, true).is_ok());
    assert!(menu_allowed(true, true, true).is_err());
    assert!(menu_allowed(false, false, false).is_err());
}

#[test]
fn tagged_events_releases_esc_poll_and_motion() {
    let s = Signals::default();
    let p = |x| Point { x, y: 0 };
    s.reset(7, p(0));
    assert!(!s.key(7, true, true));
    assert!(s.poll(true).is_ok());
    assert!(!s.key(7, true, false));
    assert!(!s.key(0, true, false));
    assert!(!s.key(0, false, false));
    s.button(7);
    s.movement(7, p(200), 1);
    s.expect_move(p(50), 100);
    s.movement(0, p(50), 101);
    s.movement(0, p(56), 140);
    s.movement(0, p(50), 200);
    s.movement(0, p(52), 550);
    assert!(s.poll(false).is_ok());
    s.movement(0, p(45), 560);
    s.movement(0, p(51), 570);
    assert_eq!(s.poll(false), Err(USER_MOVE));
    s.reset(7, p(0));
    assert!(s.key(9, true, true));
    assert!(s.key(9, true, false));
    assert!(!s.key(0, true, false));
    assert_eq!(s.poll(false), Err(ESC));
    s.reset(7, p(0));
    assert_eq!(s.poll(true), Err(ESC));
    s.reset(7, p(0));
    assert!(!s.key(1, false, true));
    assert_eq!(s.poll(false), Err(USER_KEY));
    s.reset(7, p(0));
    s.expect_move(p(1000), 1);
    s.placed(p(1000));
    s.movement(0, p(1001), 500);
    assert!(s.poll(false).is_ok());
    s.movement(0, p(980), 600);
    assert_eq!(s.poll(false), Err(USER_MOVE));
    s.reset(7, p(0));
    s.button(0);
    assert_eq!(s.poll(false), Err(USER_BUTTON));
}

#[test]
fn direct_set_counts_as_input_even_without_events() {
    let step = r#"{"do":"type","method":"set","text":"private"}"#;
    for (result, status) in [
        (Verification::Verified, "verified"),
        (Verification::Mismatch, "mismatch"),
    ] {
        let mut d = Fake {
            verification: Some(result),
            ..Default::default()
        };
        let report = d.go(&format!("{step},{KEY}"));
        let row = &report.steps[0];
        assert!(report.input_sent && row.direct_set == Some(true));
        assert_eq!(row.method, Some("set"));
        assert_eq!(row.events_inserted, 0);
        assert_eq!(row.status, status);
        assert_eq!(row.characters_typed, 7);
        if status == "mismatch" {
            assert!(d.sent.is_empty());
            assert_eq!(report.status, "stopped");
            assert_eq!(report.steps[1].status, "not_run");
        }
        for json in [false, true] {
            let out = report.render(json).unwrap();
            assert!(!out.contains("private"));
            assert!(out.contains("method") && out.contains("direct_set"));
        }
    }
}

#[test]
fn apps_switch_every_guard_and_keep_old_output() {
    read(include_bytes!("../../examples/two-apps.json").as_slice()).unwrap();
    for fields in [
        r#""apps":[]"#,
        r#""app":"a.exe","apps":["a.exe"]"#,
        r#""apps":["a.exe","A.EXE"]"#,
        r#""apps":["a.exe","b/c.exe"]"#,
        r#""apps":["a.exe"],"app":null"#,
        r#""apps":null"#,
        r#""apps":["1.exe","2.exe","3.exe","4.exe","5.exe","6.exe","7.exe","8.exe","9.exe","10.exe","11.exe"]"#,
    ] {
        assert!(read(format!(r#"{{{fields},"steps":[{KEY}]}}"#).as_bytes()).is_err());
    }
    let p=read(format!(r#"{{"apps":["A.exe","b.exe"],"steps":[{KEY},{{"do":"open","app":"B.EXE"}},{KEY},{WAIT},{{"do":"screenshot"}},{{"do":"open","app":"a.exe"}},{KEY}]}}"#).as_bytes()).unwrap();
    let Step::Input(req, _) = &p.steps[2] else {
        panic!()
    };
    assert_eq!(req.app, "b.exe");
    let mut d = Fake::polling(&[1]);
    let r = run(&p, &mut d);
    assert_eq!(r.status, "done");
    assert_eq!(d.guards, ["A.exe", "b.exe", "b.exe", "b.exe", "A.exe"]);
    assert_eq!(r.png(5), Some(&[137, 80, 78, 71][..]));
    assert!(r.png(0).is_none());
    for json in [false, true] {
        let out = r.render(json).unwrap();
        assert!(out.contains("b.exe") && !out.contains("137,80") && !out.contains("private"));
    }
    let legacy = Fake::default().go(KEY).render(true).unwrap();
    for name in ["app", "opened", "screenshot", "exit_code"] {
        assert!(!legacy.contains(&format!("\"{name}\":")));
    }
}

#[test]
fn invalid_open_and_screenshot_steps_are_numbered() {
    for bad in [
        r#"{"do":"open","app":"elsewhere.exe"}"#,
        r#"{"do":"open","app":"demo.exe","args":"private"}"#,
        r#"{"do":"open","app":"demo.exe","timeout_ms":30001}"#,
        r#"{"do":"open","app":"demo.exe","start_name":""}"#,
        r#"{"do":"open","app":"demo.exe","url":"https://private.example"}"#,
        r#"{"do":"screenshot","file":"private.png"}"#,
        r#"{"do":"screenshot","area":"desktop"}"#,
        r#"{"do":"screenshot","monitor":1}"#,
        r#"{"do":"screenshot","max_side":199}"#,
        r#"{"do":"screenshot","allow_unchecked":null}"#,
        r#"{"do":"screenshot","max_side":4097}"#,
    ] {
        let err = parse(&format!("{KEY},{bad}")).err().unwrap();
        assert!(
            err.starts_with("step 2:") && !err.contains("private"),
            "{err}"
        );
    }
    let alone = r#"{"do":"open","app":"demo.exe","private":true}"#;
    assert_eq!(parse(alone).err().unwrap(), "step 1: private needs a url");
    let p=read_with_shots(br#"{"app":"x.exe","steps":[{"do":"screenshot","area":"screen","monitor":0,"file":"x.png","allow_unchecked":true}]}"#.as_slice(),Some("shots".as_ref())).unwrap();
    let Step::Screenshot(s) = &p.steps[0] else {
        panic!()
    };
    assert_eq!(s.path.as_deref(), Some(std::path::Path::new("shots/x.png")));
    assert!(s.allow_unchecked);
}

#[test]
fn open_once_even_on_handoff_timeout_and_stop() {
    let script = r#"{"do":"open","app":"demo.exe","timeout_ms":200}"#;
    let mut handoff = Fake {
        delay_open: 4,
        ..Default::default()
    };
    let r = handoff.go(script);
    assert_eq!(r.status, "done");
    assert_eq!(r.total_ms, 80);
    assert_eq!(handoff.launch_count, 1);
    assert_eq!(
        r.steps[0].opening.as_ref().unwrap().outcome,
        Some("launched")
    );
    for (delay_open, reason) in [
        (1, "started but another app is in front"),
        (2, "started but no window appeared"),
        (3, "exited immediately"),
    ] {
        let mut d = Fake {
            delay_open,
            ..Default::default()
        };
        let r = d.go(script);
        assert_eq!(r.reason, Some(reason));
        assert_eq!(
            r.steps[0].opening.as_ref().unwrap().exit_code,
            (delay_open == 3).then_some(13)
        );
        assert_eq!(d.launch_count, 1);
        assert_eq!(r.opened, Some(true));
        assert!(!r.input_sent);
        assert_eq!(r.total_ms, 200);
    }
    let mut d = Fake {
        delay_open: 1,
        stop_at: 7,
        ..Default::default()
    };
    let report = d.go(&format!("{script},{KEY}"));
    assert_eq!(report.reason, Some(USER_KEY));
    assert!(report.total_ms > 0 && report.total_ms < 200);
    assert_eq!(report.opened, Some(true));
    assert!(d.sent.is_empty());
    assert_eq!(d.launch_count, 1);
    let mut d = Fake {
        delay_open: 1,
        now: LIMIT - 5,
        ..Default::default()
    };
    assert_eq!(d.go(script).reason, Some(TIMEOUT));
    assert_eq!(d.launch_count, 1);
}

#[test]
fn stage_four_cli() {
    let parse = |s: &str| command(&s.split_whitespace().map(String::from).collect::<Vec<_>>());
    for s in [
        "open --app demo.exe --start-name Demo --timeout 0 --json",
        "screenshot --app demo.exe --out x.png --delay 1 --max-side 4096",
        "screenshot --app demo.exe --area screen --monitor 1 --out x.png",
    ] {
        assert!(parse(s).is_ok());
    }
    for s in [
        "open --app x.exe --timeout 30001",
        "open --app x.exe --arg y",
        "screenshot --app demo.exe",
        "screenshot --app demo.exe --out x.png --monitor 0",
        "open --app x.exe --app y.exe",
        "screenshot --out x.jpg --app x.exe",
    ] {
        assert!(parse(s).is_err());
    }
}

#[test]
fn a_risky_button_found_midway_asks_then_starts_that_step_again() {
    let mut d = Fake {
        hits: [Ok(()), Err(risk::NEEDED)].into(),
        answers: [Ok(())].into(),
        ..Fake::default()
    };
    let r = d.go(&format!("{KEY},{CLICK},{KEY}"));
    assert_eq!((r.status, d.asked, d.sent.len()), ("done", 1, 3));

    let mut d = Fake {
        hits: [Err(risk::NEEDED)].into(),
        ..Fake::default()
    };
    let r = d.go(&format!("{KEY},{CLICK},{KEY}"));
    assert_eq!((r.status, r.reason), ("stopped", Some(risk::DENIED)));
    assert_eq!((d.asked, d.sent.len()), (1, 1));

    // Something that keeps changing cannot ask forever.
    let mut d = Fake {
        hits: [Err(risk::NEEDED); 9].into(),
        answers: [Ok(()); 9].into(),
        ..Fake::default()
    };
    let r = d.go(CLICK);
    assert_eq!((r.reason, d.asked), (Some(risk::NEEDED), 3));
    assert!(d.sent.is_empty());
}

#[test]
fn only_esc_stops_while_the_card_asks() {
    let s = Signals::default();
    s.reset(7, Point { x: 0, y: 0 });
    s.ask(true);
    s.button(0);
    s.key(0, false, true);
    for i in 1..40 {
        s.movement(0, Point { x: i * 20, y: 0 }, i as u32 * 5);
    }
    assert_eq!(s.poll(false), Ok(()));
    s.ask(false);
    assert_eq!(s.poll(false), Ok(()));
    s.button(0);
    assert_eq!(s.poll(false), Err(USER_BUTTON));
    s.reset(7, Point { x: 0, y: 0 });
    s.ask(true);
    s.key(0, true, true);
    assert_eq!(s.poll(false), Err(ESC));
}

#[test]
fn control_click_asks_before_dispatch_and_never_replays_an_uncertain_call() {
    for result in [Ok(()), Err(side::UNKNOWN), Err(risk::NEEDED), Err(ESC)] {
        let mut d = Fake {
            control: Some(result),
            hits: [Err(risk::NEEDED), Ok(())].into(),
            answers: [Ok(())].into(),
            ..Default::default()
        };
        let r = d.go(CLICK);
        assert_eq!((d.asked, d.calls), (1, 1));
        assert!(!d.moved && d.sent.is_empty() && r.input_sent);
        assert!(r.compact().unwrap().contains("method=control"));
        if result.is_ok() {
            assert_eq!(r.steps[0].status, "not_verified")
        } else {
            assert_eq!(r.steps[0].status, "partial");
            assert_eq!(r.steps[0].reason, Some(side::UNKNOWN))
        }
    }
}
#[test]
fn background_signals_are_independent_of_approval_and_esc_always_wins() {
    for background in [true, false] {
        for asking in [true, false] {
            let s = Signals::default();
            s.reset(5, Point { x: 0, y: 0 });
            s.background(background);
            s.ask(asking);
            s.key(0, false, true);
            s.button(0);
            s.movement(0, Point { x: 100, y: 0 }, 10);
            assert_eq!(s.poll(false).is_ok(), background || asking);
            s.key(0, true, true);
            assert_eq!(s.poll(false), Err(ESC));
        }
    }
    let s = Signals::default();
    s.reset(5, Point { x: 0, y: 0 });
    s.background(true);
    s.ask(true);
    s.ask(false);
    s.button(0);
    assert!(s.poll(false).is_ok());
    s.background(false);
    s.key(0, false, true);
    assert_eq!(s.poll(false), Err(USER_KEY))
}
#[test]
fn routes_depend_on_provider_and_action() {
    use side::{Route::*, classify};
    for (raw, absent, present) in [
        (WAIT, Read, Read),
        (EXPECT, Read, Read),
        (KEY, Front, Front),
        (r#"{"do":"drag","path":[[1,2],[3,4]]}"#, Front, Front),
        (
            r#"{"do":"set","target":{"name":"Size"},"value":"24"}"#,
            Front,
            Front,
        ),
        (CLICK, Front, Control),
        (
            r#"{"do":"click","count":2,"target":{"id":"b"}}"#,
            Front,
            Front,
        ),
        (
            r#"{"do":"click","button":"right","target":{"id":"b"}}"#,
            Front,
            Front,
        ),
        (
            r#"{"do":"click","button":"middle","target":{"id":"b"}}"#,
            Front,
            Front,
        ),
        (
            r#"{"do":"click","method":"mouse","target":{"id":"b"}}"#,
            Front,
            Front,
        ),
        (r#"{"do":"open","app":"demo.exe"}"#, Front, AlreadyFront),
        (r#"{"do":"screenshot"}"#, Read, Read),
        (r#"{"do":"screenshot","area":"screen"}"#, Front, Front),
        (r#"{"do":"type","method":"set","text":"test"}"#, Front, Set),
        (TYPE, Front, Front),
        (
            &format!(r#"{{"do":"type","text":"{}"}}"#, "x".repeat(100)),
            Front,
            Set,
        ),
    ] {
        let p = parse(raw).unwrap();
        assert_eq!(classify(&p.steps[0], false), Ok(absent));
        assert_eq!(classify(&p.steps[0], true), Ok(present));
        assert!(present.front(true));
    }
    let p = parse(r#"{"do":"click","method":"control","target":{"name":"Send"}}"#).unwrap();
    assert!(classify(&p.steps[0], false).is_err());
    assert_eq!(classify(&p.steps[0], true), Ok(Control));
    assert_eq!(p.risks(), [(1, risk::Risk::press("send"))]);
    assert!(parse(r#"{"do":"click","method":"other","target":{"id":"b"}}"#).is_err())
}

#[test]
fn foreground_runs_join_and_only_restore_unchanged_windows() {
    use side::{Transition::*, restore, transition};
    assert_eq!(transition(false, true), Borrow);
    assert_eq!(transition(true, true), Join);
    assert_eq!(transition(true, false), Return);
    assert_eq!(transition(false, false), Background);
    assert!(restore(true, true, false));
    assert!(!restore(true, true, true));
    assert!(!restore(false, true, false));
    assert!(!restore(true, false, false));
    assert!(side::again(true, 2) && !side::again(true, 3));
    assert!(side::again(false, 0) && !side::again(false, 1));
}

#[test]
fn hook_event_racing_idle_cannot_pass_the_arm_check() {
    let s = Signals::default();
    s.reset(55, Point { x: 0, y: 0 });
    s.background(true);
    let before = s.activity();
    s.key(0, false, true);
    assert!(s.arm(before).is_err());
    s.button(0);
    assert_eq!(s.poll(false), Err(USER_BUTTON));
}
#[test]
fn user_waits_and_independent_deadlines() {
    assert!(side::wait(true, true, false, false));
    assert!(side::wait(false, true, true, false));
    assert!(!side::wait(false, true, false, false));
    assert!(!side::wait(false, false, true, false));
    assert!(!side::wait(false, true, true, true));
    assert!(!side::expired(59_999, side::WALL - 1));
    assert!(side::expired(60_000, 60_000));
    assert!(side::expired(1, side::WALL));
}

#[test]
fn after_only_touches_new_windows_on_success() {
    use After::*;
    assert_eq!(parse(KEY).unwrap().after, Back);
    assert!(!side::new_window(true, true, true, true));
    assert!(!side::new_window(false, false, true, true));
    assert!(!side::new_window(true, false, false, false));
    assert!(side::new_window(true, false, true, false));
    assert!(side::new_window(true, false, false, true));
    for name in ["close", "minimize", "unknown"] {
        let raw = format!(r#"{{"app":"demo.exe","after":"{name}","steps":[{KEY}]}}"#);
        assert!(read(raw.as_bytes()).is_err())
    }
    for action in [Close, Minimize] {
        assert_eq!(side::ending(action, true, false), Back);
        assert_eq!(side::ending(action, false, true), Back);
        assert_eq!(side::ending(action, true, true), action)
    }
    assert_eq!(side::ending(Stay, false, true), Back);
    assert_eq!(side::ending(Stay, true, false), Stay);
    assert!(side::close_result(false).contains("left alone"));
    assert_eq!(side::close_result(true), "closed");
    assert!(side::unfinished(side::BUSY).is_some());
    assert!(side::unfinished(side::RACED).is_some());
    assert_eq!(side::unfinished(ESC), None);
}

/// Paint: the font list (3) belongs to the text toolbar (2), and that to the
/// main window (1). A second document (4) shares the process but no owner.
#[test]
fn popups_lead_to_the_window_that_owns_them() {
    let owner = |h: u32| {
        [
            None,
            None,
            Some(1),
            Some(2),
            None,
            Some(6),
            Some(1),
            Some(9),
        ][h as usize]
    };
    let main = |start, stands: fn(u32) -> Option<bool>| side::main_of(start, owner, stands);
    for (start, want) in [(1, 1), (2, 1), (3, 1), (4, 4)] {
        assert_eq!(main(start, |_| Some(true)), Some(want));
    }
    // Some programs own every window through an empty helper. Look past it.
    assert_eq!(main(5, |h| Some(h != 6)), Some(1));
    assert_eq!(main(2, |_| Some(false)), Some(2));
    // An owner from another program is never the plan's app.
    assert_eq!(main(7, |_| None), Some(7));
    // A loop between stale handles ends without an answer.
    assert_eq!(side::main_of(1, |h| Some(3 - h), |_| Some(true)), None);
}
