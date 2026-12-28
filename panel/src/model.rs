use deskleash::panel::{Label, Outcome, Update};
use serde::Serialize;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const TABS: usize = 5;
const BAD: &str = "invalid panel transition";

#[derive(Serialize, Clone)]
pub struct Ask {
    pub seq: u64,
    pub question: String,
    pub steps: Vec<usize>,
    pub sign_in: bool,
    #[serde(skip)]
    pub since: Instant,
}
#[derive(Default, Serialize, Clone)]
pub struct Card {
    pub seq: u64,
    pub steps: Vec<String>,
    pub after: String,
    pub current: usize,
    pub completed: usize,
    pub waiting: bool,
    pub ask: Option<Ask>,
    pub result: Option<Outcome>,
    pub reason: String,
    pub time: String,
}
#[derive(Default)]
pub struct Model {
    /// Newest first. Only the first one can still be running.
    pub tabs: VecDeque<Card>,
    pub selected: u64,
    pub history: VecDeque<Card>,
    pub label: Option<Label>,
    pub left: bool,
    pub above: bool,
    pub hide_pointer: Option<Instant>,
    pub notice: Option<&'static str>,
    started: Option<Instant>,
    ended: Option<Instant>,
    told: bool,
    background: bool,
    keyboard: bool,
}
impl Model {
    /// Fixed wording, so a plan can never put its own message on the screen.
    /// Short plans stay silent: only what the user should do or know shows.
    pub fn announce(&mut self, now: Instant, paused: impl Fn() -> bool) -> Option<&'static str> {
        let since = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t));
        let c = self.tabs.front();
        let text = match c {
            Some(c) if c.result.is_none() => {
                if let Some(ask) = &c.ask {
                    // This text sits where a browser shows the address, which
                    // the user has to check. The card keeps the full message.
                    if !ask.sign_in {
                        Some("Claude needs your OK on the card")
                    } else if since(Some(ask.since)).is_some_and(|t| t.as_millis() < 4000) {
                        Some("Please sign in. The card says where")
                    } else {
                        None
                    }
                } else if self.background {
                    None
                } else if c.waiting {
                    Some(if self.keyboard {
                        "Pause for a moment. Claude needs the keyboard"
                    } else {
                        "Pause for a moment. Claude needs the mouse"
                    })
                } else if since(self.started).is_some_and(|t| t.as_millis() >= 1500) {
                    Some("Claude is working. Hands off, please")
                } else {
                    // Keep what was said last instead of blinking.
                    self.notice.filter(|_| self.told)
                }
            }
            _ if since(self.ended).is_none_or(|t| t.as_millis() >= 4000) => None,
            Some(c) if c.result != Some(Outcome::Done) => Some(if paused() {
                "Paused. Resume from the tray icon when you're ready"
            } else {
                "Claude stopped. The card says why"
            }),
            _ => self.told.then_some("Done. You can use your laptop"),
        };
        self.told |= text.is_some();
        self.notice = text;
        text
    }
    pub fn working(&self) -> bool {
        self.tabs.front().is_some_and(|c| c.result.is_none())
    }
    pub fn card(&self) -> Option<&Card> {
        self.tabs.iter().find(|c| c.seq == self.selected)
    }
    pub fn latest(&self) -> u64 {
        self.tabs.front().map_or(0, |c| c.seq)
    }
    fn running(&mut self) -> Result<&mut Card, &'static str> {
        self.tabs
            .front_mut()
            .filter(|c| c.result.is_none())
            .ok_or(BAD)
    }
    pub fn select(&mut self, seq: u64) {
        // An open question is never hidden behind another tab.
        let asking = self.tabs.front().is_some_and(|c| c.ask.is_some());
        if !asking && self.tabs.iter().any(|c| c.seq == seq) {
            self.selected = seq
        }
    }
    /// A running plan has no close button, and cannot be closed.
    pub fn close(&mut self, seq: u64) {
        let Some(i) = self
            .tabs
            .iter()
            .position(|c| c.seq == seq && c.result.is_some())
        else {
            return;
        };
        self.tabs.remove(i);
        if self.selected == seq {
            let next = self.tabs.get(i).or(self.tabs.back());
            self.selected = next.map_or(0, |c| c.seq)
        }
    }
    pub fn close_all(&mut self) {
        self.tabs.retain(|c| c.result.is_none());
        self.selected = self.latest()
    }
    pub fn answer(&mut self, seq: u64, allow: bool) -> bool {
        let Ok(c) = self.running() else { return false };
        if c.ask.as_ref().is_none_or(|a| a.seq != seq) {
            return false;
        }
        c.ask = None;
        c.waiting = allow;
        true
    }
    pub fn update(&mut self, msg: Update, time: String, now: Instant) -> Result<(), &'static str> {
        match msg {
            Update::Show {
                seq,
                steps,
                after,
                waiting,
            } if seq > self.latest() && !self.working() && (1..=50).contains(&steps.len()) => {
                self.tabs.push_front(Card {
                    seq,
                    steps,
                    after,
                    waiting,
                    time,
                    ..Default::default()
                });
                self.background = false;
                self.keyboard = false;
                self.selected = seq;
                self.hide_pointer = None;
                (self.started, self.ended, self.told, self.notice) = (None, None, false, None);
                self.label = Some(if waiting {
                    Label::Waiting
                } else {
                    Label::Looking
                });
            }
            Update::Ask {
                seq,
                question,
                steps,
                sign_in,
            } => {
                let c = self.running()?;
                if steps.is_empty() || steps.iter().any(|n| !(1..=c.steps.len()).contains(n)) {
                    return Err(BAD);
                }
                c.ask = Some(Ask {
                    seq,
                    question,
                    steps,
                    sign_in,
                    since: now,
                });
                self.selected = self.latest();
                self.label = Some(Label::Waiting);
            }
            Update::Activity {
                foreground,
                waiting,
                keyboard,
            } => {
                self.running()?.waiting = waiting;
                self.background = !foreground;
                self.keyboard = keyboard;
                if !foreground || waiting {
                    self.started = None;
                } else {
                    self.started.get_or_insert(now);
                }
                self.notice = None;
            }
            Update::Resumed {} => {
                let c = self.running()?;
                c.ask = None;
                c.waiting = false;
            }
            Update::Started { number } => {
                let c = self.running()?;
                if number != c.completed + 1 || number > c.steps.len() {
                    return Err(BAD);
                }
                c.waiting = false;
                c.current = number;
                self.started.get_or_insert(now);
            }
            Update::Completed { number } => {
                let c = self.running()?;
                if number != c.current || number <= c.completed {
                    return Err(BAD);
                }
                c.completed = number
            }
            Update::Pointer { label } | Update::Aim { label, .. } | Update::Glide { label, .. } => {
                self.running()?;
                self.label = Some(label)
            }
            Update::Finished { outcome, sentence } => {
                let c = self.running()?;
                c.result = Some(outcome);
                c.reason = sentence;
                c.waiting = false;
                c.ask = None;
                let done = c.clone();
                self.history.push_front(done);
                self.history.truncate(20);
                self.tabs.truncate(TABS);
                if self.card().is_none() {
                    self.selected = self.latest()
                }
                self.hide_pointer = Some(now + Duration::from_millis(1500));
                self.ended = Some(now);
            }
            _ => return Err(BAD),
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn send(m: &mut Model, msg: Update) -> Result<(), &'static str> {
        m.update(msg, "12:34:56".into(), Instant::now())
    }
    fn show(m: &mut Model, seq: u64) {
        let steps = vec!["One".into(), "Two".into()];
        send(
            m,
            Update::Show {
                seq,
                steps,
                waiting: true,
                after: String::new(),
            },
        )
        .unwrap()
    }
    fn finish(m: &mut Model) {
        send(
            m,
            Update::Finished {
                outcome: Outcome::Done,
                sentence: "Finished".into(),
            },
        )
        .unwrap()
    }
    fn order(m: &Model) -> Vec<u64> {
        m.tabs.iter().map(|c| c.seq).collect()
    }
    #[test]
    fn newest_tab_is_left_selected_and_five_finished_ones_stay() {
        let mut m = Model::default();
        assert!(send(&mut m, Update::Started { number: 1 }).is_err());
        for seq in 1..=22 {
            show(&mut m, seq);
            assert!(m.working() && m.selected == seq && m.hide_pointer.is_none());
            send(&mut m, Update::Started { number: 1 }).unwrap();
            assert!(!m.card().unwrap().waiting);
            send(&mut m, Update::Completed { number: 1 }).unwrap();
            finish(&mut m);
            assert!(!m.working() && m.hide_pointer.is_some());
        }
        assert_eq!(order(&m), [22, 21, 20, 19, 18]);
        assert_eq!(m.history.len(), 20);
        // A running plan sits beside the last five.
        show(&mut m, 23);
        assert_eq!(order(&m), [23, 22, 21, 20, 19, 18]);
        m.select(18);
        finish(&mut m);
        assert_eq!(order(&m), [23, 22, 21, 20, 19]);
        assert_eq!(m.selected, 23);
    }
    #[test]
    fn tabs_stay_until_closed_and_a_running_plan_cannot_be() {
        let mut m = Model::default();
        for seq in 1..=3 {
            show(&mut m, seq);
            finish(&mut m);
        }
        m.select(2);
        m.select(99);
        assert_eq!(m.selected, 2);
        m.close(2);
        assert_eq!((order(&m), m.selected), (vec![3, 1], 1));
        m.close(1);
        assert_eq!(m.selected, 3);
        show(&mut m, 4);
        m.close(4);
        assert_eq!(order(&m), [4, 3]);
        m.close_all();
        assert_eq!((order(&m), m.selected), (vec![4], 4));
        finish(&mut m);
        m.close(4);
        assert!(m.card().is_none());
        assert_eq!(m.history.len(), 4);
    }
    #[test]
    fn a_question_comes_to_the_front_and_takes_one_answer() {
        let mut m = Model::default();
        show(&mut m, 1);
        finish(&mut m);
        show(&mut m, 2);
        m.select(1);
        let ask = |steps| Update::Ask {
            seq: 9,
            question: "Allow?".into(),
            steps,
            sign_in: false,
        };
        assert!(send(&mut m, ask(vec![3])).is_err());
        assert!(send(&mut m, ask(vec![])).is_err());
        send(&mut m, ask(vec![2])).unwrap();
        m.select(1);
        assert_eq!(m.selected, 2);
        assert!(!m.answer(8, true));
        assert!(m.answer(9, true));
        assert!(m.card().unwrap().waiting);
        assert!(!m.answer(9, true));
        send(&mut m, Update::Resumed {}).unwrap();
        assert!(!m.card().unwrap().waiting);
        send(&mut m, ask(vec![1])).unwrap();
        finish(&mut m);
        assert!(m.card().unwrap().ask.is_none() && !m.answer(9, true));
        assert!(send(&mut m, ask(vec![1])).is_err());
    }
    #[test]
    fn background_and_transition_notices() {
        let mut m = Model::default();
        show(&mut m, 1);
        let mut activity = |foreground, waiting, keyboard| {
            send(
                &mut m,
                Update::Activity {
                    foreground,
                    waiting,
                    keyboard,
                },
            )
            .unwrap();
            assert_eq!(m.card().unwrap().waiting, waiting);
            m.announce(Instant::now() + Duration::from_secs(4), || false)
        };
        assert_eq!(activity(false, false, false), None);
        assert_eq!(activity(false, true, false), None);
        assert_eq!(
            activity(true, true, true),
            Some("Pause for a moment. Claude needs the keyboard")
        );
        assert_eq!(
            activity(true, false, false),
            Some("Claude is working. Hands off, please")
        );
        assert_eq!(activity(false, false, false), None);
    }
    #[test]
    fn the_screen_text_only_says_what_the_user_needs() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut m = Model::default();
        let go = |m: &mut Model, msg, ms| m.update(msg, String::new(), at(ms)).unwrap();
        let show = |seq, waiting| Update::Show {
            seq,
            steps: vec!["One".into()],
            after: String::new(),
            waiting,
        };
        let finish = |outcome| Update::Finished {
            outcome,
            sentence: "x".into(),
        };
        assert_eq!(m.announce(at(0), || false), None);
        // A short plan says nothing at all.
        go(&mut m, show(1, false), 0);
        go(&mut m, Update::Started { number: 1 }, 10);
        assert_eq!(m.announce(at(900), || false), None);
        go(&mut m, finish(Outcome::Done), 950);
        assert_eq!(m.announce(at(960), || false), None);
        // A longer one asks for hands off, then says when that is over.
        go(&mut m, show(2, false), 1000);
        go(&mut m, Update::Started { number: 1 }, 1000);
        assert!(
            m.announce(at(2500), || false)
                .unwrap()
                .contains("Hands off")
        );
        go(&mut m, finish(Outcome::Done), 3000);
        assert!(m.announce(at(3010), || false).unwrap().starts_with("Done"));
        assert_eq!(m.announce(at(7000), || false), None);
        // Questions and stops always show.
        go(&mut m, show(3, true), 8000);
        assert!(
            m.announce(at(8000), || false)
                .unwrap()
                .contains("Claude needs the mouse")
        );
        let ask = Update::Ask {
            seq: 5,
            question: "Allow?".into(),
            steps: vec![1],
            sign_in: false,
        };
        go(&mut m, ask, 8100);
        assert!(m.announce(at(8100), || false).unwrap().contains("your OK"));
        // The address bar has to stay readable while the user signs in.
        let sign_in = Update::Ask {
            seq: 6,
            question: "Sign in".into(),
            steps: vec![1],
            sign_in: true,
        };
        go(&mut m, sign_in, 8200);
        assert!(m.announce(at(8200), || false).unwrap().contains("sign in"));
        assert_eq!(m.announce(at(12200), || false), None);
        go(&mut m, finish(Outcome::Stopped), 9000);
        assert!(
            m.announce(at(9010), || false)
                .unwrap()
                .contains("card says why")
        );
        assert!(m.announce(at(9020), || true).unwrap().starts_with("Paused"));
    }
}
