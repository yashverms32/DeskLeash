use super::typing::{FakeLayout, accepts_text};
use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_RETURN, VK_TAB};

fn request(line: &str) -> Check<Request> {
    parse(
        &line
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>(),
    )
}
fn typing(text: &str) -> Check<Request> {
    parse(&[
        "type".into(),
        text.into(),
        "--app".into(),
        "demo.exe".into(),
    ])
}

#[test]
fn valid_commands_and_usage_errors() {
    for line in [
        "move --at -123,-456",
        "move --name Save --role Button --id 1",
        "click --id 10 --count 2 --button middle",
        "click --at 1,0 --button right",
        "type café",
        "key ctrl+shift+t",
        "key f5",
        "key enter",
        "scroll --amount -50",
        "scroll --name View --amount 50",
    ] {
        let req = request(&format!("{line} --app Demo.EXE --delay 60 --json")).unwrap();
        assert!(req.json);
        assert_eq!(req.delay, 60);
        assert!(request(line).is_err());
    }
    for line in [
        "move",
        "move --role Button",
        "move --at 1,2 --id x",
        "move --at 1,",
        "click --at 0,0 --role Button",
        "click --id a --count 3",
        "click --id a --button side",
        "scroll --amount 0",
        "scroll --amount -51",
        "scroll --amount 51",
        "scroll",
        "type x --method invalid",
        "type x --method keys --method set",
        "key x --method keys",
        "type a b",
        "type a --delay 61",
        "type a --json --json",
        "type a --name y",
        "key",
        "key ctrl",
        "key a+b",
        "key ctrl+ctrl+s",
        "key ctrl++",
        "key f25",
        "key alt+bad",
    ] {
        assert!(
            request(&format!("{line} --app demo.exe")).is_err(),
            "{line}"
        );
    }
    assert!(request("key f5 --app dir/demo.exe").is_err());
    for invalid in ["", "a\u{7}", "\u{85}", &"x".repeat(10001)] {
        assert!(typing(invalid).is_err());
    }
    assert!(typing(&"é".repeat(10000)).is_ok());
}

#[test]
fn scalar_boundaries_and_navigation() {
    let Action::Type(s, _) = typing("1234567😺é\r\n\r\n\t\rZ\n").unwrap().action else {
        panic!()
    };
    assert_eq!(s, "1234567😺é\n\n\t\nZ\n");
    let mut fake = Fake::default();
    let r = fake.run(&typing(&s).unwrap());
    assert_eq!(r.characters_typed, s.chars().count());
    assert_eq!(fake.sent.len(), 10);
    assert_eq!(fake.sent[0].len(), 8);
    let pair: Vec<_> = "\u{1f63a}"
        .encode_utf16()
        .flat_map(|u| balanced(&[Press::Unicode(u)]))
        .collect();
    assert_eq!(fake.sent[2], pair);
    assert_eq!(fake.sent[3], balanced(&[Press::Unicode(0xe9)]));
    for i in [4, 5, 6, 7, 9] {
        assert_eq!(
            fake.sent[i],
            balanced(&[Press::Key(if i == 6 { VK_TAB } else { VK_RETURN })])
        );
    }
    assert_eq!(fake.pauses, [Kind::Navigation; 5]);
}

#[derive(Default)]
struct Fake {
    sent: Vec<Vec<Event>>,
    now: u64,
    text: String,
    reads: std::collections::VecDeque<Option<String>>,
    baselines: usize,
    no_baseline: bool,
    submitted: bool,
    changed: bool,
    stop_at: Option<u64>,
    direct_error: Option<&'static str>,
    failed_set: Option<Option<&'static str>>,
    attempts: usize,
    document: bool,
    no_selection: bool,
    stop_before_set: bool,
    selected_end: bool,
    trims: Vec<Trim>,
    // Send number and how many of its characters the app keeps.
    losses: Vec<(usize, usize)>,

    pauses: Vec<Kind>,
    layouts: Vec<FakeLayout>,
    blocked_target: Option<(usize, bool)>,
    verification: Option<Verification>,
    held: Vec<Press>,
    limit: Option<usize>,
    block_first_release: bool,
    search: Option<(usize, bool)>,
    stolen: Option<usize>,
    busy_at: Option<usize>,
    password: Option<(usize, Option<bool>)>,
    miss: i32,
    hits: usize,
    covered: Option<usize>,
    moved: bool,
    wrong_route: bool,
    drag_point: Option<Point>,
    drag_moves: usize,
    drag_error_at: Option<usize>,
    drag_panics: bool,
}

impl Injector for Fake {
    fn send(&mut self, events: &[Event]) -> usize {
        if self.block_first_release && matches!(events, [Event::Up(_)]) {
            self.block_first_release = false;
            return 0;
        }
        let n = self.limit.take().unwrap_or(events.len());
        let caps = self
            .layouts
            .get(self.sent.len())
            .is_some_and(|layout| layout.caps);
        let added = typing::delivered(&events[..n], caps);
        let kept = self
            .losses
            .iter()
            .find(|(batch, _)| *batch == self.sent.len())
            .map_or(usize::MAX, |(_, kept)| *kept);
        let added: String = added.chars().take(kept).collect();
        if added == "\n" && self.submitted {
            self.text.clear()
        } else {
            self.text.push_str(&added)
        }
        self.sent.push(events[..n].to_vec());
        for event in &events[..n] {
            match event {
                Event::Down(p) => self.held.push(*p),
                Event::Up(p) => assert_eq!(self.held.pop(), Some(*p)),
                Event::Wheel(_) => {}
            }
        }
        n
    }
}

impl Backend for Fake {
    fn busy(&self, _: &[Event]) -> bool {
        self.busy_at == Some(self.sent.len())
    }
    fn check(&self) -> Check<()> {
        Ok(())
    }
    fn focus(&mut self, renew: bool, _: bool) -> Check<Option<bool>> {
        if !renew && self.stolen == Some(self.sent.len()) {
            return Err("stolen");
        }
        if let Some((n, state)) = self.password
            && n == self.sent.len()
        {
            return Ok(state);
        }
        Ok(Some(false))
    }
    fn describe_focus(&self) -> Description {
        Description::default()
    }
    fn checked_text_role(&self) -> Check<String> {
        if let Some((batch, read_only)) = self.blocked_target
            && batch == self.sent.len()
        {
            accepts_text(read_only, read_only.then_some(true), false)?;
        }
        Ok(if self.document { "Document" } else { "Edit" }.into())
    }
    fn layout(&self) -> Check<impl Layout> {
        Ok(self
            .layouts
            .get(self.sent.len())
            .copied()
            .unwrap_or_default())
    }
    fn settle(&mut self, kind: Kind) -> Check<()> {
        self.pauses.push(kind);
        Ok(())
    }
    fn baseline(&mut self) -> Option<Edit> {
        self.baselines += 1;
        (!self.no_baseline).then(|| Edit::new(Source::Document, &self.text, "", ""))
    }
    fn changed_focus(&self) -> bool {
        self.changed
    }
    fn now_ms(&self) -> u64 {
        self.now
    }
    fn wait_ms(&mut self, ms: u64) -> Check<()> {
        self.now += ms;
        if self.stop_at.is_some_and(|stop| self.now >= stop) {
            return Err("cancelled");
        }
        Ok(())
    }
    fn read_piece(&mut self, _: Source, trim: Trim) -> Option<String> {
        self.trims.push(trim);
        self.reads.pop_front().unwrap_or_else(|| {
            Some(
                self.text
                    .chars()
                    .skip(trim.left as usize)
                    .take(self.text.chars().count() - trim.left as usize - trim.right as usize)
                    .collect(),
            )
        })
    }
    fn empty_value(&self) -> Check<bool> {
        if let Some(reason) = self.direct_error {
            return Err(reason);
        }
        Ok(self.text.is_empty())
    }
    fn set_value(&mut self, text: &str) -> Check<bool> {
        if self.stop_before_set {
            return Err("cancelled");
        }
        self.attempts += 1;
        if let Some(change) = self.failed_set {
            if let Some(s) = change {
                self.text = s.into()
            }
            return Ok(false);
        }
        self.text = text.into();
        Ok(true)
    }
    fn selection_collapsed(&self) -> bool {
        self.now >= 20
    }
    fn select_end(&mut self) -> bool {
        self.selected_end = !self.no_selection;
        self.selected_end
    }
    fn caret_at_end(&self) -> bool {
        self.selected_end
    }
    fn verify(&mut self, _: Source, wanted: &str, _: bool) -> Check<Verification> {
        assert_eq!(confirm::lines(&self.text), wanted);
        Ok(self.verification.unwrap_or(Verification::Verified))
    }
    fn resolve(&mut self, _: &Target, _: &mut Report) -> Check<Point> {
        if let Some((count, complete)) = self.search {
            unique(count, complete)?;
        }
        Ok(Point { x: 0, y: 0 })
    }
    fn hit(&mut self, _: Point, _: &mut Report) -> Check<()> {
        self.hits += 1;
        if self.covered == Some(self.hits) {
            return Err("foreign hit");
        }
        Ok(())
    }
    fn move_to(&mut self, _: Point) -> Check<()> {
        self.moved = true;
        Ok(())
    }
    fn position(&self) -> Check<Point> {
        Ok(self.drag_point.unwrap_or(Point { x: self.miss, y: 0 }))
    }
    fn drag_preflight(&mut self, _: &[Point]) -> Check<()> {
        assert!(self.sent.is_empty());
        Ok(())
    }
    fn drag_move(&mut self, previous: Point, next: Point) -> Check<()> {
        assert_eq!(self.held, [Press::Mouse(Button::Left)]);
        assert!(!self.drag_panics, "mock move panicked");
        assert_eq!(self.position()?, previous);
        self.drag_moves += 1;
        if self.drag_error_at == Some(self.drag_moves) {
            return Err("drag move failed");
        }
        self.drag_point = Some(next);
        Ok(())
    }
    fn routing(&mut self) -> Check<()> {
        if self.wrong_route {
            Err("wheel misrouted")
        } else {
            Ok(())
        }
    }
}

impl Fake {
    fn run(&mut self, req: &Request) -> Report {
        let mut report = Report::new(req);
        if let Err(e) = execute(self, req, &mut report) {
            report.fail(e);
        }
        report
    }
}

#[test]
fn drag_samples_keep_corners_within_six_pixels() {
    let corners = [
        Point { x: -9, y: 7 },
        Point { x: 12, y: -20 },
        Point { x: 13, y: -20 },
    ];
    let path = samples(&corners);
    assert_eq!(path[0], corners[0]);
    assert_eq!(path[path.len() - 2..], corners[1..]);
    for pair in path.windows(2) {
        assert_ne!(pair[0], pair[1]);
        assert!(pair[0].distance(pair[1]) <= 6.0);
    }
}

#[test]
fn drag_releases_after_success_stop_move_failure_and_release_failure() {
    let end = Point { x: 60, y: 0 };
    let req = Request {
        click: ClickMethod::Auto,
        json: false,
        delay: 0,
        app: "test.exe".into(),
        action: Action::Drag(vec![Point { x: 0, y: 0 }, end]),
    };
    for (stop_at, drag_error_at, block_first_release, reason) in [
        (None, None, false, None),
        (Some(57), None, false, Some("cancelled")),
        (None, Some(3), false, Some("drag move failed")),
        (None, Some(3), true, Some(RELEASE_FAILED)),
    ] {
        let mut b = Fake {
            stop_at,
            drag_error_at,
            block_first_release,
            ..Default::default()
        };
        let report = b.run(&req);
        let left = Press::Mouse(Button::Left);
        assert_eq!(b.sent, [vec![Event::Down(left)], vec![Event::Up(left)]]);
        assert!(b.held.is_empty());
        assert_eq!(report.action, "drag");
        assert_eq!(report.reason, reason);
        if reason.is_some() {
            assert_eq!(report.status, "partial");
            assert_ne!(report.pointer, Some(end));
        } else {
            assert_eq!(report.pointer, Some(end));
        }
    }
    let mut b = Fake {
        drag_panics: true,
        ..Default::default()
    };
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| b.run(&req))).is_err());
    let left = Press::Mouse(Button::Left);
    assert_eq!(b.sent, [vec![Event::Down(left)], vec![Event::Up(left)]]);
    assert!(b.held.is_empty());
}

#[test]
fn layout_is_proved_again_for_each_batch() {
    let letter = Press::Scan(VIRTUAL_KEY(65), 65);
    let bang = Press::Scan(VIRTUAL_KEY(49), 49);
    for caps in [false, true] {
        for (text, key, shifted) in [("A", letter, !caps), ("a", letter, caps), ("!", bang, true)] {
            let mut b = Fake {
                layouts: vec![FakeLayout { caps, ime: false }],
                ..Default::default()
            };
            assert!(b.run(&typing(text).unwrap()).success());
            let expected = if shifted {
                balanced(&[Press::Unicode(text.as_bytes()[0] as u16)])
            } else {
                balanced(&[key])
            };
            assert_eq!(b.sent, [expected]);
        }
    }
    let mut b = Fake {
        layouts: vec![
            FakeLayout::default(),
            FakeLayout {
                caps: true,
                ime: false,
            },
            FakeLayout {
                caps: false,
                ime: true,
            },
        ],
        ..Default::default()
    };
    let r = b.run(&typing(&"a".repeat(7)).unwrap());
    assert_eq!(r.characters_typed, 7);
    assert_eq!(b.sent.len(), 4);
    assert_eq!(b.sent[0], balanced(&[letter]).repeat(4));
    assert_eq!(b.sent[1], balanced(&[Press::Unicode(97)]));
    assert_eq!(b.sent[2], balanced(&[Press::Unicode(97)]));
    assert_eq!(b.sent[3], balanced(&[letter]));
}

#[test]
fn unsafe_and_unmapped_keys_are_isolated() {
    let mut b = Fake::default();
    // AltGr, Ctrl, Alt, dead, missing scan, wrong translation, absent, non-BMP.
    let fallbacks = "@#$^~?é😺";
    let r = b.run(&typing(&format!("ab{fallbacks}cd")).unwrap());
    assert_eq!(r.characters_typed, 12);
    // "ab", eight fallbacks, then "c" alone because the emoji ended a word.
    assert_eq!(b.sent.len(), 11);
    for (i, c) in fallbacks.chars().enumerate() {
        let expected: Vec<_> = c
            .encode_utf16(&mut [0; 2])
            .iter()
            .flat_map(|u| balanced(&[Press::Unicode(*u)]))
            .collect();
        assert_eq!(b.sent[i + 1], expected);
    }
    assert!(b.pauses.is_empty());
}

#[test]
fn character_counts_and_cleanup_at_every_split() {
    for (text, downs) in [
        ("A", &[1][..]),
        ("abcd", &[1, 3, 5, 7]),
        ("é", &[1]),
        ("😺", &[3]),
    ] {
        let req = typing(text).unwrap();
        let mut full = Fake::default();
        assert!(full.run(&req).success());
        let size = full.sent[0].len();
        assert!(size <= 32);
        for n in 0..=size {
            let mut b = Fake {
                limit: Some(n),
                ..Default::default()
            };
            let r = b.run(&req);
            assert_eq!(r.success(), n == size);
            assert_eq!(
                r.characters_typed,
                downs.iter().filter(|&&pos| pos <= n).count()
            );
            assert_eq!(b.sent[0], full.sent[0][..n]);
            assert!(
                b.sent
                    .iter()
                    .skip(1)
                    .flatten()
                    .all(|e| matches!(e, Event::Up(_)))
            );
            assert!(b.held.is_empty());
        }
    }
}

#[test]
fn text_capability_required_on_initial_and_renewed_focus() {
    assert!(accepts_text(false, None, true).is_ok()); // Terminal
    assert!(accepts_text(false, Some(false), false).is_ok());
    assert!(accepts_text(true, None, false).is_ok());
    assert!(accepts_text(true, Some(true), true).is_err());
    for read_only in [true, false] {
        for (text, n) in [("a", 0), ("a\tb", 2), ("a\nb", 2)] {
            let mut b = Fake {
                blocked_target: Some((n, read_only)),
                ..Default::default()
            };
            let r = b.run(&typing(text).unwrap());
            assert!(!r.success());
            assert_eq!(
                r.reason,
                Some(if read_only {
                    "focused text control is read-only"
                } else {
                    "focused control does not accept text"
                })
            );
            assert_eq!(b.sent.len(), n);
        }
    }
}

#[test]
fn wrong_text_fails_except_when_navigation_makes_it_uncertain() {
    for (text, status) in [
        ("secret", "mismatch"),
        ("secret\n", "not_verified"),
        ("secret\t", "not_verified"),
    ] {
        let mut b = Fake {
            verification: Some(Verification::Mismatch),
            ..Default::default()
        };
        let r = b.run(&typing(text).unwrap());
        assert_eq!(r.status, status);
        assert_eq!(r.success(), status != "mismatch");
        if !r.success() {
            assert_eq!(r.reason, Some("typed text does not match"))
        }
        for json in [true, false] {
            assert!(!r.render(json).unwrap().contains("secret"))
        }
    }
}

#[test]
fn chord_guards() {
    for chord in [
        "win+x",
        "ctrl+alt+del",
        "ctrl+alt+delete",
        "alt+tab",
        "ctrl+esc",
        "alt+shift+tab",
        "alt+esc",
    ] {
        let mut b = Fake::default();
        let r = b.run(&request(&format!("key {chord} --app demo.exe")).unwrap());
        assert!(!r.success() && b.sent.is_empty());
    }
    for (key, allowed) in [
        ("ctrl+s", true),
        ("alt+f", true),
        ("shift+t", false),
        ("tab", false),
        ("ctrl+v", false),
        ("ctrl+shift+v", false),
        ("shift+insert", false),
        ("ctrl+alt+e", false),
        ("ctrl+shift+l", true),
    ] {
        let mut b = Fake {
            password: Some((0, None)),
            ..Fake::default()
        };
        assert_eq!(
            b.run(&request(&format!("key {key} --app demo.exe")).unwrap())
                .success(),
            allowed
        );
    }
}

#[test]
fn failed_explicit_release_is_retried_by_drop() {
    let mut b = Fake {
        limit: Some(2),
        block_first_release: true,
        ..Default::default()
    };
    let r = b.run(&request("key ctrl+shift+t --app demo.exe").unwrap());
    assert_eq!(r.status, "partial");
    assert_eq!(r.events_inserted, 2);
    assert!(b.held.is_empty());
    assert_eq!(b.sent.len(), 3);
}

#[test]
fn bad_search_never_moves_or_clicks() {
    let click = request("click --name Save --app demo.exe").unwrap();
    for result in [(0, true), (12, true), (1, false)] {
        let mut b = Fake {
            search: Some(result),
            ..Default::default()
        };
        assert_eq!(b.run(&click).status, "refused");
        assert!(!b.moved && b.sent.is_empty());
    }
}

#[test]
fn stolen_focus_or_user_input_stops_future_batches() {
    for n in 0..3 {
        for mut b in [
            Fake {
                stolen: Some(n),
                ..Default::default()
            },
            Fake {
                busy_at: Some(n),
                ..Default::default()
            },
        ] {
            let r = b.run(&typing("abcdefghijklmnopq").unwrap());
            assert_eq!(r.characters_typed, n * 4);
            assert_eq!(b.sent.len(), n);
            assert_eq!(r.status, if n == 0 { "refused" } else { "partial" });
        }
    }
}

#[test]
fn passwords_stop_before_start_and_after_tab() {
    for state in [Some(true), None] {
        for n in [0, 2] {
            let mut b = Fake {
                password: Some((n, state)),
                ..Default::default()
            };
            let r = b.run(&typing("a\tsecret").unwrap());
            assert!(!r.success());
            assert_eq!(b.sent.len(), n);
            assert_eq!(r.characters_typed, n);
        }
    }
    let mut b = Fake {
        stolen: Some(2),
        ..Default::default()
    };
    assert_eq!(b.run(&typing("a\t").unwrap()).status, "not_verified");
}

#[test]
fn every_partial_count_releases_only_outstanding_presses_in_reverse() {
    for req in [
        typing("é😺").unwrap(),
        request("key ctrl+alt+shift+f5 --app demo.exe").unwrap(),
        request("click --count 2 --at 0,0 --app demo.exe").unwrap(),
        request("scroll --amount 1 --app demo.exe").unwrap(),
    ] {
        let mut complete = Fake::default();
        assert!(complete.run(&req).success());
        let original = &complete.sent[0];
        for n in 0..original.len() {
            let mut b = Fake {
                limit: Some(n),
                ..Default::default()
            };
            let report = b.run(&req);
            assert!(!report.success());
            assert!(b.held.is_empty());
            assert_eq!(b.sent[0], original[..n]);
            assert!(
                b.sent
                    .iter()
                    .skip(1)
                    .flatten()
                    .all(|e| matches!(e, Event::Up(_)))
            );
        }
    }
}

#[test]
fn ownership_before_and_after_movement_and_wheel_routing() {
    let click = request("click --at 0,0 --app demo.exe").unwrap();
    for hit in [1, 2] {
        let mut b = Fake {
            covered: Some(hit),
            ..Default::default()
        };
        assert!(!b.run(&click).success());
        assert_eq!(b.moved, hit == 2);
        assert!(b.sent.is_empty());
    }
    for miss in [-2, -1, 0, 1, 2] {
        let mut b = Fake {
            miss,
            ..Default::default()
        };
        assert_eq!(b.run(&click).success(), miss.abs() <= 1);
    }
    let mut b = Fake {
        wrong_route: true,
        ..Default::default()
    };
    assert!(
        !b.run(&request("scroll --amount 3 --app demo.exe").unwrap())
            .success()
    );
    assert!(b.sent.is_empty());
}

#[test]
fn exact_matches_and_private_output() {
    let name = "n".repeat(250);
    let filter = Filter {
        name: Some(name.clone()),
        role: Some("button".into()),
        id: Some("42".into()),
    };
    assert!(filter.matches("Button", &name, "42"));
    assert!(!filter.matches("Button", &name[..200], "42"));
    assert!(!filter.matches("Edit", &name, "42"));
    assert!(!filter.matches("Button", &name, "41"));
    assert!(unique(1, true).is_ok());
    for (n, complete) in [(0, true), (2, true), (1, false)] {
        assert!(unique(n, complete).is_err());
    }
    let d = Description::new("Button".into(), "a\n\u{202e}", "\t", Some([0; 4]));
    assert_eq!(d.name, "a��");
    assert_eq!(d.id, "�");
    for n in [Some(1), None] {
        let mut b = Fake {
            stolen: n,
            ..Default::default()
        };
        let report = b.run(&typing("never-echo-anything").unwrap());
        for json in [true, false] {
            assert!(!report.render(json).unwrap().contains("never-echo"));
        }
    }
}

fn with_method(text: &str, method: &str) -> Request {
    parse(&[
        "type".into(),
        text.into(),
        "--app".into(),
        "demo.exe".into(),
        "--method".into(),
        method.into(),
    ])
    .unwrap()
}

#[test]
fn waits_for_progress_and_never_relies_on_shift() {
    let mut b = Fake::default();
    b.reads
        .extend(["", "a", "ab", "ab", "abc", "abcd"].map(|s| Some(s.to_owned())));
    let r = b.run(&typing("abcdPress Esc!").unwrap());
    assert_eq!(r.status, "verified");
    assert_eq!(b.text, "abcdPress Esc!");
    assert_eq!(b.sent[1], balanced(&[Press::Unicode(80)]));
    assert!(b.now >= 85);
    let mut fast = Fake::default();
    let r = fast.run(&typing("Press Esc!").unwrap());
    assert_eq!(r.status, "verified");
    assert!(fast.now <= 20, "{}ms of intentional delays", fast.now);
}

#[test]
fn stable_drop_autocorrect_and_stalled_prefix_stop_before_the_next_piece() {
    for (wrong, stalled) in [("acd", false), ("ABCD", false), ("abc", true), ("", true)] {
        let mut b = Fake::default();
        b.reads
            .extend(std::iter::repeat_n(Some(wrong.to_owned()), 100));
        let r = b.run(&typing("abcdefgh").unwrap());
        // A stalled prefix gets its missing letters twice more, then stops.
        assert_eq!(b.sent.len(), if stalled { 3 } else { 1 });
        assert_eq!(r.characters_typed, 4);
        assert_eq!(r.status, "mismatch");
        assert_eq!(r.reason, Some(MISMATCH));
        assert!(if stalled {
            (2100..2300).contains(&b.now)
        } else {
            b.now == 9
        });
    }
    let mut b = Fake::default();
    b.reads
        .extend(["teh ", "the ", "the "].map(|s| Some(s.to_owned())));
    let r = b.run(&typing("teh next word").unwrap());
    assert_eq!(r.status, "mismatch");
    assert_eq!(b.sent.len(), 2);
}

#[test]
fn only_letters_the_app_lost_are_sent_again() {
    // Pieces: "pres", "s ", "t", "o ", "s", "top".
    let text = "press to stop";
    let whole = {
        let mut b = Fake::default();
        assert_eq!(b.run(&typing(text).unwrap()).status, "verified");
        b.sent.len()
    };
    for lost in 0..whole {
        let mut b = Fake {
            losses: vec![(lost, 0)],
            ..Default::default()
        };
        let r = b.run(&typing(text).unwrap());
        assert_eq!((r.status, b.text.as_str()), ("verified", text), "{lost}");
        assert_eq!(r.characters_typed, 13);
        assert!((1..=4).contains(&r.resent));
        assert_eq!(b.sent.len(), whole + 1);
    }
    // Part of a piece arrived: send only the rest.
    let mut b = Fake {
        losses: vec![(0, 3)],
        ..Default::default()
    };
    let r = b.run(&typing("abcdefgh").unwrap());
    assert_eq!((r.status, r.resent), ("verified", 1));
    assert_eq!(b.text, "abcdefgh");
    assert!(r.render(false).unwrap().contains("resent=1"));
    // An Enter that shows no effect is never pressed twice.
    let mut b = Fake {
        losses: vec![(1, 0)],
        ..Default::default()
    };
    let r = b.run(&typing("a\nb").unwrap());
    assert_eq!((r.status, r.resent), ("not_verified", 0));
    assert_eq!(b.sent.len(), 3);
}

#[test]
fn a_letter_that_was_only_late_is_caught_as_a_double() {
    let mut b = Fake::default();
    b.reads
        .extend(std::iter::repeat_n(Some("abc".to_string()), 24));
    let r = b.run(&typing("abcdefgh").unwrap());
    assert_eq!(b.text, "abcdd");
    assert_eq!(r.status, "mismatch");
}

#[test]
fn cancellation_and_lost_feedback_prevent_further_input() {
    let mut b = Fake {
        stop_at: Some(8),
        ..Default::default()
    };
    b.reads.push_back(Some(String::new()));
    let r = b.run(&typing("abcdefgh").unwrap());
    assert_eq!(r.reason, Some("cancelled"));
    assert_eq!(b.sent.len(), 1);
    let mut b = Fake::default();
    b.reads.extend(std::iter::repeat_n(None, 40));
    assert_eq!(b.run(&typing("abcdefgh").unwrap()).status, "partial");
    assert_eq!(b.sent.len(), 1);
    let mut b = Fake {
        stop_before_set: true,
        ..Default::default()
    };
    let r = b.run(&typing(&"x".repeat(100)).unwrap());
    assert_eq!(r.reason, Some("cancelled"));
    assert!(r.direct_set == Some(false) && b.sent.is_empty() && b.attempts == 0);
}

#[test]
fn navigation_rebuilds_only_when_needed() {
    for (text, submitted, changed, status, count) in [
        ("a\r\nb", false, false, "verified", 1),
        ("a\nb", true, false, "not_verified", 2),
        ("a\nb", false, true, "not_verified", 2),
        ("a\tb", false, false, "not_verified", 2),
    ] {
        let mut b = Fake {
            submitted,
            changed,
            ..Default::default()
        };
        let r = b.run(&typing(text).unwrap());
        assert_eq!(r.status, status);
        assert_eq!(b.baselines, count);
        assert!(b.text.ends_with('b'));
        assert!(b.trims.len() >= 2);
    }
    let mut b = Fake {
        no_baseline: true,
        ..Default::default()
    };
    let r = b.run(&typing("abcdE").unwrap());
    assert_eq!(r.status, "not_verified");
    assert_eq!(b.pauses, [Kind::Keys, Kind::Keys, Kind::Packet]);
    assert!(b.trims.is_empty());
}

#[test]
fn large_document_reads_a_bounded_tail_and_verifies_the_full_result() {
    let mut b = Fake {
        text: "é".repeat(60000),
        ..Default::default()
    };
    let r = b.run(&typing("abcdefgh").unwrap());
    assert_eq!(r.status, "verified");
    assert_eq!(b.trims.len(), 2);
    assert_eq!(b.trims[0].left, 60000 - 128);
    assert_eq!(b.trims[1].left, 60004 - 128);
}

#[test]
fn direct_set_policy_and_private_reports() {
    let long = "😺".repeat(100);
    for (method, text, document, expected) in [
        ("auto", "small", false, "keys"),
        ("auto", &"😺".repeat(99), false, "keys"),
        ("auto", &long, false, "set"),
        ("keys", &long, false, "keys"),
        ("set", "private", false, "set"),
        ("auto", &format!("{long}\t"), true, "keys"),
        ("auto", &format!("{long}\n"), false, "keys"),
        ("auto", &format!("{long}\n"), true, "set"),
        ("set", "private\nline", true, "set"),
    ] {
        let mut b = Fake {
            document,
            ..Default::default()
        };
        let r = b.run(&with_method(text, method));
        assert!(r.success());
        assert_eq!(r.method, Some(expected));
        assert_eq!(r.direct_set, Some(expected == "set"));
        assert_eq!(r.characters_typed, text.chars().count());
        assert_eq!(Some(b.selected_end), r.direct_set);
        if r.direct_set == Some(true) {
            assert!(b.sent.is_empty())
        }
        for json in [true, false] {
            let out = r.render(json).unwrap();
            assert!(out.contains(expected) && out.contains("direct_set"));
            assert!(!out.contains("private") && !out.contains("😺"));
        }
    }
}

#[test]
fn set_refuses_unsafe_controls_without_input() {
    for (text, mut b, reason) in [
        ("a\tb", Fake::default(), "Tab"),
        ("a\nb", Fake::default(), "Document"),
        (
            "a",
            Fake {
                text: "occupied".into(),
                ..Default::default()
            },
            "empty",
        ),
        (
            "a",
            Fake {
                direct_error: Some("ValuePattern unavailable"),
                ..Default::default()
            },
            "ValuePattern",
        ),
        (
            "a",
            Fake {
                direct_error: Some("cannot prove control empty"),
                ..Default::default()
            },
            "prove",
        ),
        (
            "a",
            Fake {
                password: Some((0, None)),
                ..Default::default()
            },
            "password",
        ),
        (
            "a",
            Fake {
                password: Some((0, Some(true))),
                ..Default::default()
            },
            "password",
        ),
        (
            "a",
            Fake {
                blocked_target: Some((0, true)),
                ..Default::default()
            },
            "read-only",
        ),
        (
            "a",
            Fake {
                blocked_target: Some((0, false)),
                ..Default::default()
            },
            "accept text",
        ),
    ] {
        let r = b.run(&with_method(text, "set"));
        assert_eq!(r.status, "refused");
        assert!(r.reason.unwrap().contains(reason));
        assert!(b.sent.is_empty() && b.attempts == 0 && r.direct_set == Some(false));
    }
    for mut b in [
        Fake {
            text: "occupied".into(),
            ..Default::default()
        },
        Fake {
            direct_error: Some("unavailable"),
            ..Default::default()
        },
    ] {
        let r = b.run(&typing(&"x".repeat(100)).unwrap());
        assert_eq!(r.method, Some("keys"));
        assert_eq!(b.attempts, 0)
    }
}

#[test]
fn set_failure_falls_back_only_after_proven_empty() {
    for (method, change, status) in [
        ("auto", None, "verified"),
        ("set", None, "refused"),
        ("auto", Some("private"), "partial"),
        ("set", Some("private"), "partial"),
    ] {
        let mut b = Fake {
            failed_set: Some(change),
            ..Default::default()
        };
        let r = b.run(&with_method(&"x".repeat(100), method));
        assert_eq!(r.status, status);
        assert_eq!(b.attempts, 1);
        assert_eq!(r.direct_set, Some(change.is_some()));
        assert_eq!(b.sent.is_empty(), !r.success());
        assert_eq!(r.characters_typed, if r.success() { 100 } else { 0 });
        assert!(!r.render(true).unwrap().contains("private"));
    }
}

#[test]
fn set_verification_and_guarded_caret_fallback() {
    let req = with_method("private", "set");
    let mut b = Fake {
        no_selection: true,
        ..Default::default()
    };
    let r = b.run(&req);
    assert_eq!(r.status, "verified");
    assert_eq!(r.characters_typed, 7);
    assert_eq!(r.events_inserted, 4);
    assert!(r.reason.unwrap().contains("caret"));
    assert!(b.held.is_empty());
    for (verification, status) in [
        (Verification::Mismatch, "mismatch"),
        (Verification::Unavailable("unknown"), "not_verified"),
    ] {
        let mut b = Fake {
            verification: Some(verification),
            ..Default::default()
        };
        let r = b.run(&req);
        assert_eq!(r.status, status);
        assert_eq!(b.attempts, 1);
        assert!(b.sent.is_empty() && r.direct_set == Some(true));
    }
}

#[test]
fn replacing_identical_text_waits_for_selection_to_collapse() {
    let mut state = Edit::new(Source::Document, "start ", "test", " end");
    let mut b = Fake {
        text: "start test end".into(),
        ..Default::default()
    };
    assert_eq!(
        state.confirm(&mut b, "test").unwrap(),
        confirm::Outcome::Arrived
    );
    assert!(b.now >= 20);
}
#[test]
fn a_slow_piece_gets_time_only_while_it_advances() {
    let mut b = Fake::default();
    for prefix in ["a", "ab", "abc"] {
        b.reads
            .extend(std::iter::repeat_n(Some(prefix.to_string()), 15));
    }
    let r = b.run(&typing("abcd").unwrap());
    assert_eq!(r.status, "verified");
    assert!(b.now > 1000);
    assert_eq!(b.sent.len(), 1);
}
#[test]
fn other_actions_keep_their_json_shape() {
    let mut b = Fake::default();
    let r = b.run(&request("key ctrl+n --app demo.exe").unwrap());
    let json = r.render(true).unwrap();
    assert!(!json.contains("method") && !json.contains("direct_set"));
}
