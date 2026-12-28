//! One connection per panel lifetime. Pipe threads never own the job handle:
//! dropping the connection must also release a writer blocked in WriteFile.
use super::{Check, Control, Data, Plan};
use crate::{
    input::Point,
    panel::{self, Label, Outcome, Reply, Update, VERSION},
    plan::risk::{self, Risk},
};
use std::{
    io::BufReader,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::HANDLE,
    System::{JobObjects::*, Threading::CREATE_NO_WINDOW},
};

pub(crate) const CLOSED: &str = "panel closed by the user";
pub(crate) const LOST: &str = "panel disconnected during the plan";
const START: &str = "cannot start deskleash-panel.exe beside the server";
const SHOW: &str = "panel did not confirm showing the plan";
pub(crate) const AIM: &str = "panel did not confirm the target";
/// The pointer's normal travel time in milliseconds.
pub(crate) const FAST: u32 = 120;

#[derive(Default)]
struct Signals {
    quit: Arc<AtomicBool>,
    dead: AtomicBool,
    ready: AtomicBool,
    shown: AtomicU64,
    aimed: AtomicU64,
    followed: Mutex<Option<Point>>,
    question: Mutex<Question>,
}
#[derive(Default, PartialEq, Eq)]
enum Question {
    #[default]
    None,
    Open(u64),
    Answered(bool),
}
impl Signals {
    fn receive(&self, msg: Reply) -> Check<()> {
        match msg {
            Reply::Quit {} => self.quit.store(true, SeqCst),
            Reply::Ready { version: VERSION } if !self.ready.swap(true, SeqCst) => {}
            // A late reply to a cancelled request must never complete the
            // next one. Pending tokens are stored inverted until acknowledged.
            Reply::Shown { seq } if self.ready.load(SeqCst) => {
                let _ = self.shown.compare_exchange(!seq, seq, SeqCst, SeqCst);
            }
            Reply::Aimed { seq } if self.ready.load(SeqCst) => {
                let _ = self.aimed.compare_exchange(!seq, seq, SeqCst, SeqCst);
            }
            Reply::Answer { seq, allow } if self.ready.load(SeqCst) => {
                let mut question = super::lock(&self.question);
                if *question == Question::Open(seq) {
                    *question = Question::Answered(allow)
                }
            }
            _ => return Err("invalid panel handshake"),
        }
        Ok(())
    }
}
pub(crate) struct Link {
    state: Arc<Signals>,
    tx: SyncSender<Update>,
    next: AtomicU64,
    /// How long the pointer takes to a target.
    travel: AtomicU32,
}
impl Link {
    pub(crate) fn travel(&self, ms: u32) {
        self.travel.store(ms, SeqCst)
    }
    pub(crate) fn slow(&self) -> bool {
        self.travel.load(SeqCst) > FAST
    }
    fn channel(quit: Arc<AtomicBool>) -> (Arc<Self>, mpsc::Receiver<Update>) {
        let (tx, rx) = mpsc::sync_channel(64);
        let state = Arc::new(Signals {
            quit,
            ..Default::default()
        });
        (
            Arc::new(Self {
                state,
                tx,
                next: AtomicU64::new(1),
                travel: AtomicU32::new(FAST),
            }),
            rx,
        )
    }
    pub(super) fn check(&self) -> Check<()> {
        if self.state.quit.load(SeqCst) {
            Err(CLOSED)
        } else if self.state.dead.load(SeqCst) {
            Err(LOST)
        } else {
            Ok(())
        }
    }
    pub(crate) fn send(&self, msg: Update) {
        if self.tx.try_send(msg).is_err() {
            self.state.dead.store(true, SeqCst)
        }
    }
    fn wait(
        &self,
        end: Instant,
        why: &'static str,
        ack: impl Fn() -> bool,
        check: impl Fn() -> Check<()>,
    ) -> Check<()> {
        loop {
            check()?;
            self.check()?;
            let remaining = end.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.state.dead.store(true, SeqCst);
                return Err(why);
            }
            if ack() {
                return Ok(());
            }
            thread::sleep(remaining.min(Duration::from_millis(5)))
        }
    }
    fn show(
        &self,
        plan: &Plan,
        waiting: bool,
        limit: Duration,
        check: impl Fn() -> Check<()>,
    ) -> Check<()> {
        let end = Instant::now() + limit;
        // Nothing of this plan is on screen yet, so an early failure must not
        // send a finish for the previous one.
        self.state.shown.store(0, SeqCst);
        *super::lock(&self.state.followed) = None;
        self.wait(end, START, || self.state.ready.load(SeqCst), &check)?;
        let seq = self.next.fetch_add(1, SeqCst);
        let risks = plan.risks();
        let steps = plan
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| s.sentence(risks.iter().any(|(n, _)| *n == i + 1)))
            .collect();
        self.state.shown.store(!seq, SeqCst);
        self.send(Update::Show {
            after: plan.after.sentence().into(),
            seq,
            steps,
            waiting,
        });
        self.wait(end, SHOW, || self.state.shown.load(SeqCst) == seq, check)
    }
    /// Waits for the user's answer on the card. Silence is a no, and the
    /// panel stays usable afterwards.
    pub(crate) fn ask(&self, risks: &[(usize, Risk)], check: impl Fn() -> Check<()>) -> Check<()> {
        self.ask_within(risks, Duration::from_secs(60), check)
    }
    /// Continue only says the user is finished. The plan's next step checks it.
    pub(crate) fn sign_in(
        &self,
        step: usize,
        site: &str,
        check: impl Fn() -> Check<()>,
    ) -> Check<()> {
        self.sign_in_within(step, site, Duration::from_secs(120), check)
    }
    fn sign_in_within(
        &self,
        step: usize,
        site: &str,
        limit: Duration,
        check: impl Fn() -> Check<()>,
    ) -> Check<()> {
        match self.put(risk::sign_in(site), vec![step], true, limit, check)? {
            Some(true) => Ok(()),
            Some(false) => Err(risk::DECLINED),
            None => Err(risk::UNSIGNED),
        }
    }
    fn ask_within(
        &self,
        risks: &[(usize, Risk)],
        limit: Duration,
        check: impl Fn() -> Check<()>,
    ) -> Check<()> {
        let mut steps: Vec<usize> = risks.iter().map(|(n, _)| *n).collect();
        steps.dedup();
        match self.put(risk::question(risks), steps, false, limit, check)? {
            Some(true) => Ok(()),
            Some(false) => Err(risk::DENIED),
            None => Err(risk::SILENT),
        }
    }
    /// None when nobody answered in time.
    fn put(
        &self,
        question: String,
        steps: Vec<usize>,
        sign_in: bool,
        limit: Duration,
        check: impl Fn() -> Check<()>,
    ) -> Check<Option<bool>> {
        let end = Instant::now() + limit;
        let seq = self.next.fetch_add(1, SeqCst);
        *super::lock(&self.state.question) = Question::Open(seq);
        self.send(Update::Ask {
            seq,
            question,
            steps,
            sign_in,
        });
        let result = loop {
            if let Err(why) = check().and_then(|_| self.check()) {
                break Err(why);
            }
            if let Question::Answered(allow) = *super::lock(&self.state.question) {
                break Ok(Some(allow));
            }
            if Instant::now() >= end {
                break Ok(None);
            }
            thread::sleep(Duration::from_millis(15));
        };
        // A late click must not answer the next question.
        *super::lock(&self.state.question) = Question::None;
        result
    }
    /// Typing never needs the card out of the way, so only the pointer moves
    /// and a slow panel cannot hold up or stop the keys.
    pub(crate) fn glide(&self, p: Point) {
        *super::lock(&self.state.followed) = None;
        self.send(Update::Glide {
            x: p.x,
            y: p.y,
            ms: self.travel.load(SeqCst),
            label: Label::Clicking,
        });
    }
    pub(crate) fn follow(&self, p: Point) {
        if super::lock(&self.state.followed).replace(p) == Some(p) {
            return;
        }
        self.send(Update::Aim {
            seq: self.next.fetch_add(1, SeqCst),
            x: p.x,
            y: p.y,
            ms: self.travel.load(SeqCst),
            label: Label::Typing,
        });
    }
    pub(crate) fn aim(&self, p: Point, label: Label, check: impl Fn() -> Check<()>) -> Check<()> {
        let end = Instant::now() + Duration::from_millis(200);
        *super::lock(&self.state.followed) = None;
        let seq = self.next.fetch_add(1, SeqCst);
        self.state.aimed.store(!seq, SeqCst);
        self.send(Update::Aim {
            seq,
            x: p.x,
            y: p.y,
            ms: self.travel.load(SeqCst),
            label,
        });
        self.wait(end, AIM, || self.state.aimed.load(SeqCst) == seq, check)
    }
}

fn job() -> Check<OwnedHandle> {
    // SAFETY: Unnamed non-inheritable handle with one owner. The limit
    // structure contains no borrowed pointers and is copied synchronously.
    unsafe {
        let raw = CreateJobObjectW(None, None).map_err(|_| START)?;
        let owner = OwnedHandle::from_raw_handle(raw.0);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // Breakaway lets the settings editor outlive this server.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        )
        .map_err(|_| START)?;
        Ok(owner)
    }
}
struct Connection {
    link: Arc<Link>,
    _job: Option<OwnedHandle>,
    first: bool,
}
impl Connection {
    fn start(quit: Arc<AtomicBool>) -> Check<Self> {
        let exe = std::env::current_exe()
            .map_err(|_| START)?
            .with_file_name("deskleash-panel.exe");
        if !exe.is_absolute() || !exe.is_file() {
            return Err("deskleash-panel.exe missing beside the server");
        }
        let owner = job()?;
        let mut child = Command::new(exe)
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| START)?;
        // SAFETY: Both handles are borrowed for this call. The child waits for
        // Hello before initializing Tauri or starting any WebView processes.
        if unsafe {
            AssignProcessToJobObject(HANDLE(owner.as_raw_handle()), HANDLE(child.as_raw_handle()))
        }
        .is_err()
        {
            let _ = child.kill();
            return Err(START);
        }
        let mut output = child.stdin.take().ok_or(START)?;
        let mut input = BufReader::new(child.stdout.take().ok_or(START)?);
        let (link, rx) = Link::channel(quit);
        let state = link.state.clone();
        thread::Builder::new()
            .spawn(move || {
                while let Ok(msg) = panel::read(&mut input) {
                    if state.receive(msg).is_err() || state.quit.load(SeqCst) {
                        break;
                    }
                }
                state.dead.store(true, SeqCst)
            })
            .map_err(|_| START)?;
        let state = link.state.clone();
        thread::Builder::new()
            .spawn(move || {
                for msg in rx {
                    if panel::write(&mut output, &msg).is_err() {
                        state.dead.store(true, SeqCst);
                        break;
                    }
                }
            })
            .map_err(|_| START)?;
        link.send(Update::Hello { version: VERSION });
        Ok(Self {
            link,
            _job: Some(owner),
            first: true,
        })
    }
}

pub(crate) struct Supervisor {
    current: Option<Connection>,
    quit: Arc<AtomicBool>,
    launch: fn(Arc<AtomicBool>) -> Check<Connection>,
}
impl Supervisor {
    pub(crate) fn new(data: &Data) -> Option<Self> {
        #[cfg(debug_assertions)]
        if data.fixture.is_some() && std::env::var("DESKLEASH_TEST_NO_PANEL").as_deref() == Ok("1")
        {
            return None;
        }
        let _ = data;
        let quit = Arc::default();
        let current = Connection::start(Arc::clone(&quit)).ok();
        Some(Self {
            current,
            quit,
            launch: Connection::start,
        })
    }
    pub(super) fn reap_failed(&mut self) {
        if self
            .current
            .as_ref()
            .is_some_and(|conn| conn.link.check().is_err())
        {
            // Close the job even if the panel is stuck and there is no next plan.
            self.current = None;
        }
    }
    pub(super) fn closed(&self) -> bool {
        self.quit.load(SeqCst)
    }
    pub(super) fn open(
        &mut self,
        c: &Control,
        plan: &Plan,
        data: &Data,
        waiting: bool,
    ) -> Check<()> {
        if self.quit.load(SeqCst) {
            return Err(CLOSED);
        }
        if self
            .current
            .as_ref()
            .is_none_or(|conn| conn.link.check().is_err())
        {
            self.current = None;
            self.current = Some((self.launch)(self.quit.clone())?);
        }
        let conn = self.current.as_mut().ok_or(START)?;
        let limit = Duration::from_secs(if std::mem::take(&mut conn.first) {
            10
        } else {
            2
        });
        c.panel.set(conn.link.clone()).map_err(|_| START)?;
        conn.link
            .show(plan, waiting, limit, || {
                c.check()?;
                data.ready()
            })
            .map_err(|why| {
                if why == LOST {
                    "panel exited before showing the plan"
                } else {
                    why
                }
            })
    }
}

// Also close the card on early returns, cancellation, and caught unwinds.
pub(super) struct Display<'a> {
    control: &'a Control,
    pub outcome: Outcome,
    pub reason: &'static str,
}
impl<'a> Display<'a> {
    pub fn new(control: &'a Control) -> Self {
        Self {
            control,
            outcome: Outcome::Refused,
            reason: "Could not run this plan",
        }
    }
    pub fn fail(&mut self, why: &'static str) {
        self.reason = why;
        if crate::plan::events::is_stop(why) {
            self.outcome = Outcome::Stopped
        }
    }
}
impl Drop for Display<'_> {
    fn drop(&mut self) {
        if let Some(link) = self.control.panel.get()
            && link.state.shown.load(SeqCst) != 0
        {
            let mut sentence = self.reason.trim_end_matches('.').to_owned();
            if let Some(first) = sentence.get_mut(..1) {
                first.make_ascii_uppercase()
            }
            sentence.push('.');
            link.send(Update::Finished {
                outcome: self.outcome,
                sentence,
            })
        }
    }
}

#[cfg(test)]
impl Link {
    /// A panel whose user clicks Continue after a moment.
    pub(crate) fn agreeing() -> Arc<Self> {
        let (link, rx) = Self::channel(Arc::default());
        let state = link.state.clone();
        state.ready.store(true, SeqCst);
        thread::spawn(move || {
            for msg in rx {
                let reply = match msg {
                    Update::Ask { seq, .. } => {
                        thread::sleep(Duration::from_millis(300));
                        Reply::Answer { seq, allow: true }
                    }
                    Update::Aim { seq, .. } => Reply::Aimed { seq },
                    _ => continue,
                };
                let _ = state.receive(reply);
            }
        });
        link
    }
}
#[cfg(test)]
impl Supervisor {
    pub(super) fn missing() -> Self {
        Self {
            current: None,
            quit: Arc::default(),
            launch: |_| Err(START),
        }
    }
}
#[cfg(test)]
mod tests;
